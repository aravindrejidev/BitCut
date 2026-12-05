//! Matroska / WebM: index building, keyframe search and lossless (stream-copy) cutting.
//!
//! Strategy (never decodes anything):
//!  1. `open`   – hop over the Segment, remembering Info, Tracks and every Cluster's
//!                position + timecode. Cost: a few thousand tiny seeks, even for 50 GB files.
//!  2. `plan`   – find the video keyframe to start from and the clean decode-order cut point
//!                near the end (so B-frames never reference dropped pictures).
//!  3. `cut`    – stream the clusters once, copy the wanted blocks byte-for-byte (only the
//!                2-byte relative timecode is rewritten) into freshly written clusters.

use crate::ebml::*;
use crate::error::*;
use crate::media::*;
use crate::reader::Reader;
use crate::session::{cover_end, Control, CutParams, CutReport, Snap};
use std::io::{Read, Seek, SeekFrom, Write};

const MAX_GROUP: u64 = 64 << 20;
const MAX_BLOCK: u64 = 512 << 20;
const MAX_BACK_CLUSTERS: i64 = 512;

// ---------------------------------------------------------------- index

pub struct MkvTrack {
    pub number: u64,
    pub kind: TrackKind,
    pub info: TrackInfo,
    pub default_dur_ns: u64,
    /// The complete TrackEntry element (header + payload), copied verbatim into the output.
    pub raw: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
pub struct ClusterRef {
    pub pos: u64,
    pub data: u64,
    pub end: u64,
    pub tc: i64,
}

pub struct MkvIndex {
    pub doc_type: String,
    pub ebml_raw: Vec<u8>,
    pub scale_ns: u64,
    pub duration_ticks: f64,
    pub tracks: Vec<MkvTrack>,
    pub clusters: Vec<ClusterRef>,
}

pub fn ms_to_ticks(ms: u64, scale_ns: u64) -> i64 {
    (ms as u128 * 1_000_000 / scale_ns.max(1) as u128) as i64
}
pub fn ticks_to_ms(t: i64, scale_ns: u64) -> u64 {
    (t.max(0) as u128 * scale_ns as u128 / 1_000_000) as u64
}
fn ns_to_ticks(ns: u64, scale_ns: u64) -> i64 {
    (ns / scale_ns.max(1)) as i64
}

fn friendly_codec(id: &str) -> String {
    match id {
        "V_MPEGH/ISO/HEVC" => "HEVC",
        "V_MPEG4/ISO/AVC" => "AVC",
        "V_AV1" => "AV1",
        "V_VP9" => "VP9",
        "V_VP8" => "VP8",
        "V_MPEG2" => "MPEG-2",
        "A_AC3" => "AC-3",
        "A_EAC3" => "E-AC-3",
        "A_DTS" => "DTS",
        "A_TRUEHD" => "TrueHD",
        "A_FLAC" => "FLAC",
        "A_OPUS" => "Opus",
        "A_VORBIS" => "Vorbis",
        "S_TEXT/UTF8" => "SubRip",
        "S_TEXT/ASS" | "S_TEXT/SSA" => "ASS",
        "S_HDMV/PGS" => "PGS",
        "S_VOBSUB" => "VobSub",
        s if s.starts_with("A_AAC") => "AAC",
        s if s.starts_with("A_PCM") => "PCM",
        s if s.starts_with("A_MPEG/L3") => "MP3",
        s => s,
    }
    .to_string()
}

fn text(d: &[u8]) -> String {
    String::from_utf8_lossy(d).trim_end_matches('\0').to_string()
}

fn parse_track(payload: &[u8], raw: &[u8]) -> Result<MkvTrack> {
    let (mut number, mut ttype, mut defdur) = (0u64, 0u64, 0u64);
    let (mut codec, mut lang) = (String::new(), String::from("und"));
    let mut private = Vec::new();
    let (mut w, mut h, mut depth, mut transfer) = (0u32, 0u32, 0u32, 0u32);
    let (mut chans, mut srate) = (0u32, 0f64);
    for c in children(payload)? {
        let d = &payload[c.data..c.end];
        match c.id {
            ID_TRACKNUMBER => number = be_uint(d),
            ID_TRACKTYPE => ttype = be_uint(d),
            ID_CODECID => codec = text(d),
            ID_CODECPRIVATE => private = d.to_vec(),
            ID_LANGUAGE => lang = text(d),
            ID_DEFAULTDURATION => defdur = be_uint(d),
            ID_VIDEO => {
                for v in children(d).unwrap_or_default() {
                    let vd = &d[v.data..v.end];
                    match v.id {
                        ID_PIXELWIDTH => w = be_uint(vd) as u32,
                        ID_PIXELHEIGHT => h = be_uint(vd) as u32,
                        ID_COLOUR => {
                            for cc in children(vd).unwrap_or_default() {
                                let cd = &vd[cc.data..cc.end];
                                match cc.id {
                                    ID_BITSPERCHANNEL => depth = be_uint(cd) as u32,
                                    ID_TRANSFER => transfer = be_uint(cd) as u32,
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            ID_AUDIO => {
                for a in children(d).unwrap_or_default() {
                    let ad = &d[a.data..a.end];
                    match a.id {
                        ID_CHANNELS => chans = be_uint(ad) as u32,
                        ID_SAMPLINGFREQ => srate = be_float(ad),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if number == 0 {
        return corrupt("track without a number");
    }
    let kind = match ttype {
        1 => TrackKind::Video,
        2 => TrackKind::Audio,
        0x11 => TrackKind::Subtitle,
        _ => TrackKind::Other,
    };
    if kind == TrackKind::Video && depth == 0 {
        depth = match codec.as_str() {
            "V_MPEGH/ISO/HEVC" => hvcc_bit_depth(&private),
            "V_MPEG4/ISO/AVC" => avcc_bit_depth(&private),
            "V_AV1" => av1c_bit_depth(&private),
            _ => 0,
        };
    }
    let info = TrackInfo {
        id: number,
        kind,
        codec: friendly_codec(&codec),
        width: w,
        height: h,
        bit_depth: depth,
        fps: if kind == TrackKind::Video && defdur > 0 { 1e9 / defdur as f64 } else { 0.0 },
        channels: chans,
        sample_rate: srate as u32,
        lang,
        hdr: hdr_from_transfer(transfer).to_string(),
    };
    Ok(MkvTrack { number, kind, info, default_dur_ns: defdur, raw: raw.to_vec() })
}

pub fn open<R: Read + Seek>(rd: &mut Reader<R>) -> Result<MkvIndex> {
    rd.seek_to(0)?;
    if rd.read_id()? != ID_EBML {
        return corrupt("missing EBML header");
    }
    let sz = rd.read_size()?.ok_or_else(|| Error::Corrupt("EBML header has unknown size".into()))?;
    let hdr_end = rd.pos() + sz;
    if hdr_end > 4096 {
        return corrupt("EBML header too large");
    }
    rd.seek_to(0)?;
    let ebml_raw = rd.read_vec(hdr_end as usize)?;
    let mut doc_type = String::from("matroska");
    {
        let mut p = 0usize;
        parse_id(&ebml_raw, &mut p);
        parse_size(&ebml_raw, &mut p);
        for c in children(&ebml_raw[p..])? {
            if c.id == ID_DOCTYPE {
                doc_type = text(&ebml_raw[p + c.data..p + c.end]);
            }
        }
    }

    // find the Segment
    rd.seek_to(hdr_end)?;
    let (seg_data, seg_end) = loop {
        if rd.remaining() < 2 {
            return corrupt("no Segment element");
        }
        let id = rd.read_id()?;
        let size = rd.read_size()?;
        if id == ID_SEGMENT {
            let d = rd.pos();
            break (d, size.map_or(rd.len(), |s| d.saturating_add(s).min(rd.len())));
        }
        match size {
            Some(s) => {
                let to = rd.pos() + s;
                rd.seek_to(to)?
            }
            None => return corrupt("unexpected unknown-size element"),
        }
    };

    let mut scale_ns = 1_000_000u64;
    let mut duration_ticks = 0f64;
    let mut tracks: Vec<MkvTrack> = Vec::new();
    let mut clusters: Vec<ClusterRef> = Vec::new();

    let mut pos = seg_data;
    while pos + 2 <= seg_end {
        rd.seek_to(pos)?;
        let id = match rd.read_id() {
            Ok(i) => i,
            Err(_) => break,
        };
        let size = match rd.read_size() {
            Ok(s) => s,
            Err(_) => break,
        };
        let data = rd.pos();
        let end = match size {
            Some(s) => data.saturating_add(s).min(seg_end),
            None => seg_end,
        };
        match id {
            ID_INFO if size.is_some() && end - data < (1 << 20) => {
                let b = rd.read_vec((end - data) as usize)?;
                for c in children(&b).unwrap_or_default() {
                    let d = &b[c.data..c.end];
                    match c.id {
                        ID_TIMESCALE => scale_ns = be_uint(d).max(1),
                        ID_DURATION => duration_ticks = be_float(d),
                        _ => {}
                    }
                }
            }
            ID_TRACKS if size.is_some() && end - data < (64 << 20) => {
                let b = rd.read_vec((end - data) as usize)?;
                for c in children(&b)? {
                    if c.id == ID_TRACKENTRY {
                        tracks.push(parse_track(&b[c.data..c.end], &b[c.start..c.end])?);
                    }
                }
            }
            ID_CLUSTER => {
                if size.is_none() {
                    return unsupported("live-style Matroska with unknown-size clusters");
                }
                // The Timecode is (almost) always the first child; allow a few leading ones (CRC-32 etc.).
                let mut tc = None;
                for _ in 0..8 {
                    if rd.pos() + 2 > end {
                        break;
                    }
                    let cid = rd.read_id()?;
                    let csz = rd.read_size()?.ok_or_else(|| Error::Corrupt("unknown size inside cluster".into()))?;
                    if cid == ID_TIMECODE {
                        let n = csz.min(8) as usize;
                        let b = rd.read_vec(n)?;
                        tc = Some(be_uint(&b) as i64);
                        break;
                    }
                    let to = rd.pos() + csz;
                    rd.seek_to(to)?;
                }
                let tc = tc.ok_or_else(|| Error::Corrupt("cluster without timecode".into()))?;
                clusters.push(ClusterRef { pos, data, end, tc });
            }
            _ => {}
        }
        pos = end;
    }

    if tracks.is_empty() {
        return corrupt("no tracks found");
    }
    if clusters.is_empty() {
        return corrupt("no media clusters found");
    }
    if duration_ticks <= 0.0 {
        duration_ticks = clusters.last().map_or(0, |c| c.tc) as f64;
    }
    Ok(MkvIndex { doc_type, ebml_raw, scale_ns, duration_ticks, tracks, clusters })
}

impl MkvIndex {
    pub fn info(&self, size_bytes: u64) -> MediaInfo {
        let ext = if self.doc_type == "webm" { "webm" } else { "mkv" };
        MediaInfo {
            container: Container::Mkv,
            ext: ext.into(),
            duration_ms: ticks_to_ms(self.duration_ticks as i64, self.scale_ns),
            size_bytes,
            tracks: self.tracks.iter().map(|t| t.info.clone()).collect(),
        }
    }
}

// ---------------------------------------------------------------- block parsing

#[derive(Clone, Copy, Debug)]
pub struct BlockHdr {
    pub track: u64,
    pub rel: i16,
    pub flags: u8,
    /// length of the track-number vint (the 2-byte timecode follows it)
    pub tn_len: usize,
}

pub fn parse_block_hdr(b: &[u8]) -> Option<BlockHdr> {
    let first = *b.first()?;
    let l = size_len(first)?;
    if b.len() < l + 3 {
        return None;
    }
    let mut v = (first as u64) & ((1u64 << (8 - l)) - 1);
    for &x in &b[1..l] {
        v = (v << 8) | x as u64;
    }
    Some(BlockHdr { track: v, rel: i16::from_be_bytes([b[l], b[l + 1]]), flags: b[l + 2], tn_len: l })
}

#[derive(Clone, Copy, Debug)]
pub struct VBlock {
    pub ts: i64,
    pub key: bool,
    /// file offset of the element header (decode order == file order)
    pub pos: u64,
    pub cluster: usize,
}

/// Header-only scan of one cluster: collects every block of track `vt`.
fn scan_video<R: Read + Seek>(rd: &mut Reader<R>, ci: usize, c: &ClusterRef, vt: u64, out: &mut Vec<VBlock>) -> Result<()> {
    rd.seek_to(c.data)?;
    while rd.pos() + 2 <= c.end {
        let pos = rd.pos();
        let id = rd.read_id()?;
        let size = rd.read_size()?.ok_or_else(|| Error::Unsupported("unknown-size element inside a cluster".into()))?;
        let data = rd.pos();
        let end = data.saturating_add(size).min(c.end);
        let len = end.saturating_sub(data);
        if id == ID_SIMPLEBLOCK {
            let hb = rd.read_vec(len.min(16) as usize)?;
            if let Some(h) = parse_block_hdr(&hb) {
                if h.track == vt {
                    out.push(VBlock { ts: c.tc + h.rel as i64, key: h.flags & 0x80 != 0, pos, cluster: ci });
                }
            }
        } else if id == ID_BLOCKGROUP && len <= MAX_GROUP {
            let g = rd.read_vec(len as usize)?;
            if let Ok(chs) = children(&g) {
                let (mut hdr, mut has_ref) = (None, false);
                for ch in &chs {
                    match ch.id {
                        ID_BLOCK => hdr = parse_block_hdr(&g[ch.data..ch.end]),
                        ID_REFBLOCK => has_ref = true,
                        _ => {}
                    }
                }
                if let Some(h) = hdr {
                    if h.track == vt {
                        out.push(VBlock { ts: c.tc + h.rel as i64, key: !has_ref, pos, cluster: ci });
                    }
                }
            }
        }
        rd.seek_to(end)?;
    }
    Ok(())
}

/// Finds a video keyframe near `target` (in ticks).
pub fn find_key<R: Read + Seek>(rd: &mut Reader<R>, ix: &MkvIndex, vt: u64, target: i64, snap: Snap) -> Result<VBlock> {
    let n = ix.clusters.len();
    let ci = ix.clusters.partition_point(|c| c.tc <= target).saturating_sub(1);
    let mut before: Option<VBlock> = None;
    let mut after: Option<VBlock> = None;
    let mut buf = Vec::new();

    if snap != Snap::After {
        let mut i = ci as i64;
        while i >= 0 && before.is_none() && (ci as i64 - i) < MAX_BACK_CLUSTERS {
            buf.clear();
            scan_video(rd, i as usize, &ix.clusters[i as usize], vt, &mut buf)?;
            before = buf.iter().filter(|b| b.key && b.ts <= target).max_by_key(|b| b.ts).copied();
            i -= 1;
        }
    }
    if snap != Snap::Before || before.is_none() {
        let mut j = ci;
        while j < n && after.is_none() && (j as i64 - ci as i64) < MAX_BACK_CLUSTERS {
            buf.clear();
            scan_video(rd, j, &ix.clusters[j], vt, &mut buf)?;
            after = buf.iter().filter(|b| b.key && b.ts >= target).min_by_key(|b| b.ts).copied();
            j += 1;
        }
    }
    let pick = match snap {
        Snap::Before => before.or(after),
        Snap::After => after.or(before),
        Snap::Nearest => match (before, after) {
            (Some(b), Some(a)) => Some(if target - b.ts <= a.ts - target { b } else { a }),
            (b, a) => b.or(a),
        },
    };
    pick.ok_or_else(|| Error::Unsupported("no video keyframe found near that position".into()))
}

pub fn key_ms<R: Read + Seek>(rd: &mut Reader<R>, ix: &MkvIndex, target_ms: u64, snap: Snap) -> Result<u64> {
    match ix.tracks.iter().find(|t| t.kind == TrackKind::Video) {
        None => Ok(target_ms),
        Some(v) => {
            let k = find_key(rd, ix, v.number, ms_to_ticks(target_ms, ix.scale_ns), snap)?;
            Ok(ticks_to_ms(k.ts, ix.scale_ns))
        }
    }
}

// ---------------------------------------------------------------- planning

struct Plan {
    /// timestamp (ticks) of the first output frame; becomes 0 in the output
    v_start: i64,
    /// non-video tracks are copied while ts < tail
    tail: i64,
    start_cluster: usize,
    vt: Option<u64>,
    /// file offset of the last video block to copy (u64::MAX = none)
    video_end_pos: u64,
}

fn make_plan<R: Read + Seek>(rd: &mut Reader<R>, ix: &MkvIndex, vt: Option<u64>, p: &CutParams) -> Result<Plan> {
    let start_t = ms_to_ticks(p.start_ms, ix.scale_ns);
    let end_t = ms_to_ticks(p.end_ms, ix.scale_ns);
    let vt = match vt {
        None => {
            let ci = ix.clusters.partition_point(|c| c.tc <= start_t).saturating_sub(1);
            return Ok(Plan { v_start: start_t, tail: end_t, start_cluster: ci, vt: None, video_end_pos: u64::MAX });
        }
        Some(v) => v,
    };
    let k = find_key(rd, ix, vt, start_t, p.snap)?;
    if k.ts >= end_t {
        return Err(Error::InvalidArg(
            "No keyframe inside the chosen range. Move the end later or use another snap mode.".into(),
        ));
    }
    let mut ke = find_key(rd, ix, vt, end_t - 1, Snap::Before)?;
    if ke.pos < k.pos {
        ke = k;
    }
    // Collect the GOP that contains the end (decode order, up to the next keyframe).
    let mut list: Vec<VBlock> = Vec::new();
    let mut buf = Vec::new();
    let mut started = false;
    let mut done = false;
    let mut ci = ke.cluster;
    while ci < ix.clusters.len() && !done {
        buf.clear();
        scan_video(rd, ci, &ix.clusters[ci], vt, &mut buf)?;
        for b in &buf {
            if !started {
                if b.pos == ke.pos {
                    started = true;
                    list.push(*b);
                }
                continue;
            }
            if b.key {
                done = true;
                break;
            }
            list.push(*b);
        }
        ci += 1;
    }
    if ke.pos == k.pos {
        // open-GOP leading pictures (shown before the keyframe) are undecodable without the previous GOP
        list.retain(|b| b.pos == k.pos || b.ts >= k.ts);
    }
    if list.is_empty() {
        return corrupt("could not read the video structure near the end of the range");
    }
    let pts: Vec<i64> = list.iter().map(|b| b.ts).collect();
    let n = cover_end(&pts, end_t);
    let v_end_ts = pts[..n].iter().copied().max().unwrap_or(end_t);
    // Muxers interleave by *decode* time, so audio/subtitle blocks that belong at or after the
    // keyframe's presentation time can sit in clusters before the keyframe's own cluster.
    let lookback = ms_to_ticks(5000, ix.scale_ns);
    let start_cluster = ix.clusters.partition_point(|c| c.tc < k.ts - lookback).min(k.cluster);
    Ok(Plan {
        v_start: k.ts,
        tail: end_t.max(v_end_ts),
        start_cluster,
        vt: Some(vt),
        video_end_pos: list[n - 1].pos,
    })
}

struct State {
    video_started: bool,
    video_done: bool,
}

fn decide(st: &mut State, plan: &Plan, track: u64, ts: i64, key: bool, pos: u64) -> bool {
    if Some(track) == plan.vt {
        if st.video_done {
            return false;
        }
        if !st.video_started {
            if key && ts >= plan.v_start {
                st.video_started = true;
            } else {
                return false;
            }
        }
        if ts < plan.v_start {
            return false;
        }
        if pos > plan.video_end_pos {
            st.video_done = true;
            return false;
        }
        if pos == plan.video_end_pos {
            st.video_done = true;
        }
        true
    } else {
        ts >= plan.v_start && ts < plan.tail
    }
}

// ---------------------------------------------------------------- writer

pub struct OutBlock {
    pub track: u64,
    /// output timestamp in ticks (>= 0)
    pub ts: i64,
    pub key: bool,
    pub dur: i64,
    pub group: bool,
    /// SimpleBlock payload, or BlockGroup children
    pub payload: Vec<u8>,
    /// where the 2-byte relative timecode sits inside `payload`
    pub tc_off: usize,
}

pub struct MkvWriter<'a, W: Write + Seek> {
    w: &'a mut W,
    pos: u64,
    seg_size_pos: u64,
    seg_data: u64,
    info_rel: u64,
    tracks_rel: u64,
    dur_abs: u64,
    cl_tc: i64,
    cl: Vec<u8>,
    cl_keys: Vec<(i64, u64)>,
    cues: Vec<(i64, u64, u64)>,
    max_end: i64,
    cue_track: u64,
    video_cue: bool,
}

fn seekhead(info: u64, tracks: u64, cues: Option<u64>) -> Vec<u8> {
    let entry = |id: u32, pos: u64| {
        let mut p = el(ID_SEEKID, &id_bytes(id));
        p.extend(el_uint8(ID_SEEKPOS, pos));
        el(ID_SEEK, &p)
    };
    let mut payload = entry(ID_INFO, info);
    payload.extend(entry(ID_TRACKS, tracks));
    match cues {
        Some(c) => payload.extend(entry(ID_CUES, c)),
        None => {
            let l = entry(ID_CUES, 0).len();
            payload.extend(void(l));
        }
    }
    el(ID_SEEKHEAD, &payload)
}

impl<'a, W: Write + Seek> MkvWriter<'a, W> {
    fn wr(&mut self, b: &[u8]) -> Result<()> {
        self.w.write_all(b)?;
        self.pos += b.len() as u64;
        Ok(())
    }

    pub fn begin(w: &'a mut W, ebml_raw: &[u8], tracks: &[&[u8]], scale: u64, cue_track: u64, video_cue: bool) -> Result<Self> {
        w.seek(SeekFrom::Start(0))?;
        let mut s = MkvWriter {
            w,
            pos: 0,
            seg_size_pos: 0,
            seg_data: 0,
            info_rel: 0,
            tracks_rel: 0,
            dur_abs: 0,
            cl_tc: 0,
            cl: Vec::with_capacity(1 << 20),
            cl_keys: Vec::new(),
            cues: Vec::new(),
            max_end: 0,
            cue_track,
            video_cue,
        };
        s.wr(ebml_raw)?;
        s.wr(&id_bytes(ID_SEGMENT))?;
        s.seg_size_pos = s.pos;
        s.wr(&vint_size8(0))?;
        s.seg_data = s.pos;

        let sh_len = seekhead(0, 0, None).len() as u64;

        let mut info = Vec::new();
        info.extend(el_uint(ID_TIMESCALE, scale));
        info.extend(el_str(ID_MUXINGAPP, "BitCut"));
        info.extend(el_str(ID_WRITINGAPP, "BitCut"));
        info.extend(el_float64(ID_DURATION, 0.0)); // patched in finish(); always the last 8 bytes
        let mut info_el = id_bytes(ID_INFO);
        info_el.extend(vint_size(info.len() as u64));
        info_el.extend(&info);

        let mut tr_payload = Vec::new();
        for t in tracks {
            tr_payload.extend_from_slice(t);
        }
        let tracks_el = el(ID_TRACKS, &tr_payload);

        s.info_rel = sh_len;
        s.tracks_rel = sh_len + info_el.len() as u64;
        let sh = seekhead(s.info_rel, s.tracks_rel, None);
        s.wr(&sh)?;
        let info_abs = s.pos;
        s.wr(&info_el)?;
        s.dur_abs = info_abs + info_el.len() as u64 - 8;
        s.wr(&tracks_el)?;
        Ok(s)
    }

    fn flush(&mut self) -> Result<()> {
        if self.cl.is_empty() {
            return Ok(());
        }
        let rel = self.pos - self.seg_data;
        let tc = el_uint(ID_TIMECODE, self.cl_tc.max(0) as u64);
        let mut h = id_bytes(ID_CLUSTER);
        h.extend(vint_size((tc.len() + self.cl.len()) as u64));
        self.wr(&h)?;
        self.wr(&tc)?;
        let cl = std::mem::take(&mut self.cl);
        self.wr(&cl)?;
        self.cl = cl;
        self.cl.clear();
        for (ts, tr) in std::mem::take(&mut self.cl_keys) {
            self.cues.push((ts, tr, rel));
        }
        Ok(())
    }

    pub fn push(&mut self, mut b: OutBlock) -> Result<()> {
        let rel = b.ts - self.cl_tc;
        let fresh = self.cl.is_empty()
            || !(-30000..=30000).contains(&rel)
            || self.cl.len() > (4 << 20)
            || (b.key && b.track == self.cue_track && self.cl.len() > (1 << 20));
        if fresh {
            self.flush()?;
            self.cl_tc = b.ts;
        }
        let rel = (b.ts - self.cl_tc) as i16;
        b.payload[b.tc_off..b.tc_off + 2].copy_from_slice(&rel.to_be_bytes());
        if b.key && b.track == self.cue_track && (self.video_cue || self.cl_keys.is_empty()) {
            self.cl_keys.push((b.ts, b.track));
        }
        self.max_end = self.max_end.max(b.ts + b.dur);
        self.cl.extend(id_bytes(if b.group { ID_BLOCKGROUP } else { ID_SIMPLEBLOCK }));
        self.cl.extend(vint_size(b.payload.len() as u64));
        self.cl.extend_from_slice(&b.payload);
        Ok(())
    }

    /// Writes Cues, patches Segment size / SeekHead / Duration. Returns (bytes, duration in ticks).
    pub fn finish(mut self) -> Result<(u64, i64)> {
        self.flush()?;
        let mut cues_rel = None;
        if !self.cues.is_empty() {
            cues_rel = Some(self.pos - self.seg_data);
            let mut payload = Vec::new();
            for &(ts, tr, cl) in &self.cues {
                let mut tp = el_uint(ID_CUETRACK, tr);
                tp.extend(el_uint(ID_CUECLUSTERPOS, cl));
                let mut cp = el_uint(ID_CUETIME, ts.max(0) as u64);
                cp.extend(el(ID_CUETRACKPOS, &tp));
                payload.extend(el(ID_CUEPOINT, &cp));
            }
            let c = el(ID_CUES, &payload);
            self.wr(&c)?;
        }
        let end = self.pos;
        let sh = seekhead(self.info_rel, self.tracks_rel, cues_rel);
        self.w.seek(SeekFrom::Start(self.seg_data))?;
        self.w.write_all(&sh)?;
        self.w.seek(SeekFrom::Start(self.dur_abs))?;
        self.w.write_all(&(self.max_end as f64).to_be_bytes())?;
        self.w.seek(SeekFrom::Start(self.seg_size_pos))?;
        self.w.write_all(&vint_size8(end - self.seg_data))?;
        self.w.seek(SeekFrom::Start(end))?;
        self.w.flush()?;
        Ok((end, self.max_end))
    }
}

// ---------------------------------------------------------------- cut

pub fn cut<R: Read + Seek, W: Write + Seek>(
    rd: &mut Reader<R>,
    ix: &MkvIndex,
    p: &CutParams,
    out: &mut W,
    ctl: &mut Control,
) -> Result<CutReport> {
    let sel: Vec<&MkvTrack> = ix
        .tracks
        .iter()
        .filter(|t| match t.kind {
            TrackKind::Video | TrackKind::Audio => true,
            TrackKind::Subtitle => p.include_subs,
            TrackKind::Other => false,
        })
        .collect();
    if sel.is_empty() {
        return unsupported("the file has no video or audio track to copy");
    }
    let sel_ids: Vec<u64> = sel.iter().map(|t| t.number).collect();
    let vt = sel.iter().find(|t| t.kind == TrackKind::Video).map(|t| t.number);
    let plan = make_plan(rd, ix, vt, p)?;

    let start_pos = ix.clusters[plan.start_cluster].pos;
    let end_ci = ix.clusters.partition_point(|c| c.tc <= plan.tail);
    let end_pos = ix.clusters[end_ci.min(ix.clusters.len() - 1)].end;
    let total = end_pos.saturating_sub(start_pos).max(1);

    let raws: Vec<&[u8]> = sel.iter().map(|t| t.raw.as_slice()).collect();
    let cue_track = vt.unwrap_or(sel[0].number);
    let mut w = MkvWriter::begin(out, &ix.ebml_raw, &raws, ix.scale_ns, cue_track, vt.is_some())?;
    let defdur = |tn: u64| -> i64 {
        sel.iter().find(|t| t.number == tn).map_or(0, |t| ns_to_ticks(t.default_dur_ns, ix.scale_ns))
    };

    let mut st = State { video_started: vt.is_none(), video_done: false };
    let margin = ms_to_ticks(2000, ix.scale_ns).max(1);
    let mut last_report = 0u64;

    for ci in plan.start_cluster..ix.clusters.len() {
        let c = ix.clusters[ci];
        if ci > plan.start_cluster && c.tc - margin >= plan.tail {
            break;
        }
        (ctl.progress)(rd.pos().saturating_sub(start_pos).min(total), total);
        rd.seek_to(c.data)?;
        while rd.pos() + 2 <= c.end {
            ctl.check()?;
            let pos = rd.pos();
            let id = rd.read_id()?;
            let size = rd.read_size()?.ok_or_else(|| Error::Unsupported("unknown-size element inside a cluster".into()))?;
            let data = rd.pos();
            let end = data.saturating_add(size).min(c.end);
            let len = end - data;
            if len > MAX_BLOCK {
                return corrupt("implausibly large block");
            }
            match id {
                ID_SIMPLEBLOCK => {
                    let n = len.min(16) as usize;
                    let hb = rd.read_vec(n)?;
                    if let Some(h) = parse_block_hdr(&hb) {
                        let ts = c.tc + h.rel as i64;
                        let key = h.flags & 0x80 != 0;
                        if sel_ids.contains(&h.track) && decide(&mut st, &plan, h.track, ts, key, pos) {
                            let mut payload = hb;
                            rd.read_append(&mut payload, len as usize - n)?;
                            w.push(OutBlock {
                                track: h.track,
                                ts: ts - plan.v_start,
                                key,
                                dur: defdur(h.track),
                                group: false,
                                payload,
                                tc_off: h.tn_len,
                            })?;
                        }
                    }
                }
                ID_BLOCKGROUP if len <= MAX_GROUP => {
                    let g = rd.read_vec(len as usize)?;
                    if let Ok(chs) = children(&g) {
                        let (mut blk, mut has_ref, mut bdur) = (None, false, None);
                        for ch in &chs {
                            match ch.id {
                                ID_BLOCK => blk = parse_block_hdr(&g[ch.data..ch.end]).map(|h| (h, ch.data)),
                                ID_REFBLOCK => has_ref = true,
                                ID_BLOCKDURATION => bdur = Some(be_uint(&g[ch.data..ch.end]) as i64),
                                _ => {}
                            }
                        }
                        if let Some((h, data_off)) = blk {
                            let ts = c.tc + h.rel as i64;
                            let key = !has_ref;
                            if sel_ids.contains(&h.track) && decide(&mut st, &plan, h.track, ts, key, pos) {
                                w.push(OutBlock {
                                    track: h.track,
                                    ts: ts - plan.v_start,
                                    key,
                                    dur: bdur.unwrap_or_else(|| defdur(h.track)),
                                    group: true,
                                    payload: g,
                                    tc_off: data_off + h.tn_len,
                                })?;
                            }
                        }
                    }
                }
                _ => {}
            }
            rd.seek_to(end)?;
            if rd.pos().abs_diff(last_report) > (8 << 20) {
                last_report = rd.pos();
                (ctl.progress)(rd.pos().saturating_sub(start_pos).min(total), total);
            }
        }
    }
    let (bytes, dur_ticks) = w.finish()?;
    (ctl.progress)(total, total);
    let start_ms = ticks_to_ms(plan.v_start, ix.scale_ns);
    Ok(CutReport {
        container: Container::Mkv,
        start_ms,
        end_ms: start_ms + ticks_to_ms(dur_ticks, ix.scale_ns),
        bytes,
    })
}
