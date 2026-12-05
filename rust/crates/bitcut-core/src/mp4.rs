//! MP4 / MOV (ISO-BMFF, non-fragmented): sample-table based lossless cutting.
//!
//! The `moov` box is parsed into a small box tree plus compact per-track sample arrays
//! (decode time, composition offset, size, file offset, sync flag). A cut then:
//!  * picks the sync sample to start from, and a clean decode-order end point,
//!  * selects matching samples of the other tracks by time,
//!  * rebuilds only the sample tables (stts/ctts/stss/stsc/stsz/stco) + durations + edit list,
//!  * writes `ftyp`, `moov` (fast-start, so the clip plays instantly) and `mdat`,
//!    copying sample bytes untouched.

use crate::error::*;
use crate::media::*;
use crate::reader::Reader;
use crate::session::{cover_end, Control, CutParams, CutReport, Snap};
use std::io::{Read, Seek, SeekFrom, Write};

// ---------------------------------------------------------------- box tree

#[derive(Clone)]
pub struct BoxNode {
    typ: [u8; 4],
    data: Vec<u8>,
    kids: Vec<BoxNode>,
    container: bool,
}

impl BoxNode {
    fn leaf(typ: &[u8; 4], data: Vec<u8>) -> Self {
        BoxNode { typ: *typ, data, kids: Vec::new(), container: false }
    }
    fn cont(typ: &[u8; 4], kids: Vec<BoxNode>) -> Self {
        BoxNode { typ: *typ, data: Vec::new(), kids, container: true }
    }
    fn ser(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&self.typ);
        if self.container {
            for k in &self.kids {
                k.ser(out);
            }
        } else {
            out.extend_from_slice(&self.data);
        }
        let sz = (out.len() - start) as u32;
        out[start..start + 4].copy_from_slice(&sz.to_be_bytes());
    }
    fn find(&self, t: &[u8; 4]) -> Option<&BoxNode> {
        self.kids.iter().find(|k| &k.typ == t)
    }
    fn find_mut(&mut self, t: &[u8; 4]) -> Option<&mut BoxNode> {
        self.kids.iter_mut().find(|k| &k.typ == t)
    }
}

const CONTAINERS: [&[u8; 4]; 5] = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];
/// Sample-table boxes that are rebuilt (or intentionally dropped, because they would be wrong after a cut).
const REBUILT: [&[u8; 4]; 18] = [
    b"stts", b"ctts", b"stss", b"stsc", b"stsz", b"stz2", b"stco", b"co64", b"sdtp", b"sbgp", b"sgpd", b"subs",
    b"saiz", b"saio", b"stps", b"padb", b"cslg", b"stsh",
];

fn be16(b: &[u8], o: usize) -> Result<u16> {
    b.get(o..o + 2).map(|s| u16::from_be_bytes([s[0], s[1]])).ok_or_else(|| Error::Corrupt("short MP4 box".into()))
}
fn be32(b: &[u8], o: usize) -> Result<u32> {
    b.get(o..o + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| Error::Corrupt("short MP4 box".into()))
}
fn be64(b: &[u8], o: usize) -> Result<u64> {
    b.get(o..o + 8)
        .map(|s| u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
        .ok_or_else(|| Error::Corrupt("short MP4 box".into()))
}

fn parse_boxes(buf: &[u8]) -> Result<Vec<BoxNode>> {
    let mut v = Vec::new();
    let mut p = 0usize;
    while p + 8 <= buf.len() {
        let mut size = be32(buf, p)? as u64;
        let typ: [u8; 4] = [buf[p + 4], buf[p + 5], buf[p + 6], buf[p + 7]];
        let mut hdr = 8usize;
        if size == 1 {
            size = be64(buf, p + 8)?;
            hdr = 16;
        } else if size == 0 {
            size = (buf.len() - p) as u64;
        }
        if size < hdr as u64 || p as u64 + size > buf.len() as u64 {
            return corrupt("MP4 box size is invalid");
        }
        let payload = &buf[p + hdr..p + size as usize];
        let node = if CONTAINERS.iter().any(|c| **c == typ) {
            BoxNode { typ, data: Vec::new(), kids: parse_boxes(payload)?, container: true }
        } else {
            BoxNode::leaf(&typ, payload.to_vec())
        };
        v.push(node);
        p += size as usize;
    }
    Ok(v)
}

fn mk(typ: &[u8; 4], payload: &[u8]) -> BoxNode {
    BoxNode::leaf(typ, payload.to_vec())
}

// ---------------------------------------------------------------- index

pub struct Mp4Track {
    pub id: u32,
    pub kind: TrackKind,
    pub timescale: u32,
    pub info: TrackInfo,
    /// decode time of every sample (media timescale)
    pub dts: Vec<u64>,
    /// composition offset (pts = dts + cts)
    pub cts: Vec<i32>,
    pub size: Vec<u32>,
    pub off: Vec<u64>,
    /// sorted 0-based sync sample indices; None = every sample is a sync sample
    pub sync: Option<Vec<usize>>,
    pub last_dur: u64,
    /// media_time of the track's first edit (what the source's edit list skips); user-visible
    /// presentation time = media time - shift
    pub shift: i64,
}

pub struct Mp4Index {
    ftyp: Vec<u8>,
    moov: BoxNode,
    movie_ts: u32,
    movie_dur: u64,
    pub tracks: Vec<Mp4Track>,
}

fn friendly_codec(f: &[u8]) -> String {
    match f {
        b"avc1" | b"avc3" => "AVC",
        b"hvc1" | b"hev1" => "HEVC",
        b"dvh1" | b"dvhe" => "Dolby Vision (HEVC)",
        b"dva1" | b"dvav" => "Dolby Vision (AVC)",
        b"av01" => "AV1",
        b"vp09" => "VP9",
        b"mp4v" => "MPEG-4 Visual",
        b"mp4a" => "AAC",
        b"ac-3" => "AC-3",
        b"ec-3" => "E-AC-3",
        b"Opus" => "Opus",
        b"fLaC" => "FLAC",
        b"alac" => "ALAC",
        b"tx3g" => "Timed Text",
        b"wvtt" => "WebVTT",
        o => return String::from_utf8_lossy(o).to_string(),
    }
    .to_string()
}

fn parse_trak(trak: &mut BoxNode) -> Result<Mp4Track> {
    // ---- tkhd / mdhd / hdlr
    let tkhd = trak.find(b"tkhd").ok_or_else(|| Error::Corrupt("trak without tkhd".into()))?;
    let d = &tkhd.data;
    let v1 = d.first().copied().unwrap_or(0) == 1;
    let id = be32(d, if v1 { 20 } else { 12 })?;
    let (tw, th) = {
        let o = if v1 { 88 } else { 76 };
        (be32(d, o).unwrap_or(0) >> 16, be32(d, o + 4).unwrap_or(0) >> 16)
    };
    let mdia = trak.find(b"mdia").ok_or_else(|| Error::Corrupt("trak without mdia".into()))?;
    let mdhd = mdia.find(b"mdhd").ok_or_else(|| Error::Corrupt("mdia without mdhd".into()))?;
    let d = &mdhd.data;
    let v1 = d.first().copied().unwrap_or(0) == 1;
    let (timescale, lang) = if v1 { (be32(d, 20)?, be16(d, 32)?) } else { (be32(d, 12)?, be16(d, 20)?) };
    let lang: String = [(lang >> 10) & 31, (lang >> 5) & 31, lang & 31]
        .iter()
        .map(|&c| char::from_u32(c as u32 + 0x60).unwrap_or('?'))
        .collect();
    let hdlr = mdia.find(b"hdlr").ok_or_else(|| Error::Corrupt("mdia without hdlr".into()))?;
    let handler = hdlr.data.get(8..12).ok_or_else(|| Error::Corrupt("short hdlr".into()))?.to_vec();
    let kind = match &handler[..] {
        b"vide" => TrackKind::Video,
        b"soun" => TrackKind::Audio,
        b"subt" | b"sbtl" | b"text" => TrackKind::Subtitle,
        _ => TrackKind::Other,
    };
    let mut info = TrackInfo { id: id as u64, kind, lang, width: tw, height: th, ..Default::default() };
    let mut tr = Mp4Track {
        id,
        kind,
        timescale: timescale.max(1),
        info: TrackInfo::default(),
        dts: Vec::new(),
        cts: Vec::new(),
        size: Vec::new(),
        off: Vec::new(),
        sync: None,
        last_dur: 0,
        shift: 0,
    };
    if let Some(edts) = trak.find(b"edts") {
        if let Some(elst) = parse_boxes(&edts.data).unwrap_or_default().iter().find(|b| &b.typ == b"elst") {
            let d = &elst.data;
            let cnt = be32(d, 4).unwrap_or(0) as usize;
            let v1 = d.first() == Some(&1);
            for i in 0..cnt {
                let mt = if v1 { be64(d, 8 + 20 * i + 8).map(|x| x as i64) } else { be32(d, 8 + 12 * i + 4).map(|x| x as i32 as i64) };
                match mt {
                    Ok(m) if m >= 0 => {
                        tr.shift = m;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    if kind == TrackKind::Other {
        tr.info = info;
        return Ok(tr);
    }

    let minf = mdia.find(b"minf").ok_or_else(|| Error::Corrupt("mdia without minf".into()))?;
    let stbl = minf.find(b"stbl").ok_or_else(|| Error::Corrupt("minf without stbl".into()))?;

    // ---- sample description
    let stsd = stbl.find(b"stsd").ok_or_else(|| Error::Corrupt("stbl without stsd".into()))?;
    if let Some(e0) = stsd.data.get(8..) {
        if e0.len() >= 8 {
            let esize = (be32(e0, 0)? as usize).min(e0.len());
            let fourcc = &e0[4..8];
            let entry = &e0[8..esize.max(8)];
            info.codec = friendly_codec(fourcc);
            let mut kids: Vec<BoxNode> = Vec::new();
            match kind {
                TrackKind::Video if entry.len() >= 78 => {
                    info.width = be16(entry, 24)? as u32;
                    info.height = be16(entry, 26)? as u32;
                    kids = parse_boxes(&entry[78..]).unwrap_or_default();
                }
                TrackKind::Audio if entry.len() >= 28 => {
                    info.channels = be16(entry, 16)? as u32;
                    info.sample_rate = be32(entry, 24)? >> 16;
                    kids = parse_boxes(&entry[28..]).unwrap_or_default();
                }
                _ => {}
            }
            for k in &kids {
                match &k.typ {
                    b"avcC" => info.bit_depth = avcc_bit_depth(&k.data),
                    b"hvcC" => info.bit_depth = hvcc_bit_depth(&k.data),
                    b"av1C" => info.bit_depth = av1c_bit_depth(&k.data),
                    b"colr" if k.data.len() >= 8 && &k.data[0..4] == b"nclx" => {
                        info.hdr = hdr_from_transfer(be16(&k.data, 6)? as u32).to_string();
                    }
                    _ => {}
                }
            }
        }
    }

    // ---- stts
    let stts = stbl.find(b"stts").ok_or_else(|| Error::Corrupt("missing stts".into()))?;
    let cnt = be32(&stts.data, 4)? as usize;
    let mut dts: Vec<u64> = Vec::new();
    let (mut t, mut last_dur) = (0u64, 0u64);
    for i in 0..cnt {
        let c = be32(&stts.data, 8 + 8 * i)? as usize;
        let dl = be32(&stts.data, 12 + 8 * i)? as u64;
        if dts.len() + c > 40_000_000 {
            return unsupported("more than 40 million samples in one track");
        }
        for _ in 0..c {
            dts.push(t);
            t += dl;
        }
        last_dur = dl;
    }
    let n = dts.len();

    // ---- sizes
    let size: Vec<u32> = if let Some(b) = stbl.find(b"stsz") {
        let ss = be32(&b.data, 4)?;
        let cnt = be32(&b.data, 8)? as usize;
        if ss != 0 {
            vec![ss; cnt]
        } else {
            (0..cnt).map(|i| be32(&b.data, 12 + 4 * i)).collect::<Result<_>>()?
        }
    } else if let Some(b) = stbl.find(b"stz2") {
        let fs = *b.data.get(7).ok_or_else(|| Error::Corrupt("short stz2".into()))?;
        let cnt = be32(&b.data, 8)? as usize;
        let mut v = Vec::with_capacity(cnt);
        for i in 0..cnt {
            v.push(match fs {
                4 => {
                    let byte = *b.data.get(12 + i / 2).ok_or_else(|| Error::Corrupt("short stz2".into()))?;
                    (if i % 2 == 0 { byte >> 4 } else { byte & 15 }) as u32
                }
                8 => *b.data.get(12 + i).ok_or_else(|| Error::Corrupt("short stz2".into()))? as u32,
                16 => be16(&b.data, 12 + 2 * i)? as u32,
                _ => return corrupt("bad stz2 field size"),
            });
        }
        v
    } else {
        return corrupt("missing stsz");
    };
    if size.len() != n {
        return corrupt("sample count mismatch between stts and stsz");
    }

    // ---- ctts
    let mut cts = vec![0i32; n];
    if let Some(b) = stbl.find(b"ctts") {
        let cnt = be32(&b.data, 4)? as usize;
        let mut k = 0usize;
        for i in 0..cnt {
            let c = be32(&b.data, 8 + 8 * i)? as usize;
            let o = be32(&b.data, 12 + 8 * i)? as i32;
            for _ in 0..c {
                if k < n {
                    cts[k] = o;
                    k += 1;
                }
            }
        }
    }

    // ---- stsc + chunk offsets -> per-sample file offsets
    let stsc = stbl.find(b"stsc").ok_or_else(|| Error::Corrupt("missing stsc".into()))?;
    let sc = be32(&stsc.data, 4)? as usize;
    let mut runs: Vec<(u32, u32, u32)> = Vec::with_capacity(sc);
    for i in 0..sc {
        runs.push((be32(&stsc.data, 8 + 12 * i)?, be32(&stsc.data, 12 + 12 * i)?, be32(&stsc.data, 16 + 12 * i)?));
    }
    if runs.is_empty() {
        return corrupt("empty stsc");
    }
    let chunk_off: Vec<u64> = if let Some(b) = stbl.find(b"stco") {
        let c = be32(&b.data, 4)? as usize;
        (0..c).map(|i| be32(&b.data, 8 + 4 * i).map(|x| x as u64)).collect::<Result<_>>()?
    } else if let Some(b) = stbl.find(b"co64") {
        let c = be32(&b.data, 4)? as usize;
        (0..c).map(|i| be64(&b.data, 8 + 8 * i)).collect::<Result<_>>()?
    } else {
        return corrupt("missing chunk offsets");
    };
    let mut off = vec![0u64; n];
    let (mut s, mut e) = (0usize, 0usize);
    for (ci, &base) in chunk_off.iter().enumerate() {
        while e + 1 < runs.len() && runs[e + 1].0 as usize <= ci + 1 {
            e += 1;
        }
        let (_, spc, sdi) = runs[e];
        if sdi != 1 {
            return unsupported("tracks with several sample descriptions");
        }
        let mut o = base;
        for _ in 0..spc {
            if s >= n {
                break;
            }
            off[s] = o;
            o += size[s] as u64;
            s += 1;
        }
    }
    if s != n {
        return corrupt("chunk table does not cover all samples");
    }

    // ---- sync samples
    let sync = stbl.find(b"stss").map(|b| -> Result<Vec<usize>> {
        let c = be32(&b.data, 4)? as usize;
        let mut v = Vec::with_capacity(c);
        for i in 0..c {
            let x = be32(&b.data, 8 + 4 * i)? as usize;
            if x >= 1 && x <= n {
                v.push(x - 1);
            }
        }
        v.sort_unstable();
        Ok(v)
    });
    let sync = match sync {
        Some(r) => Some(r?),
        None => None,
    };

    if kind == TrackKind::Video && t > 0 {
        info.fps = n as f64 * timescale as f64 / t as f64;
    }

    // ---- prune the big tables out of the retained tree
    if let Some(mdia) = trak.find_mut(b"mdia") {
        if let Some(minf) = mdia.find_mut(b"minf") {
            if let Some(stbl) = minf.find_mut(b"stbl") {
                stbl.kids.retain(|k| !REBUILT.iter().any(|r| **r == k.typ));
            }
        }
    }

    tr.info = info;
    tr.dts = dts;
    tr.cts = cts;
    tr.size = size;
    tr.off = off;
    tr.sync = sync;
    tr.last_dur = last_dur;
    Ok(tr)
}

pub fn open<R: Read + Seek>(rd: &mut Reader<R>) -> Result<Mp4Index> {
    let len = rd.len();
    let mut pos = 0u64;
    let mut ftyp: Vec<u8> = Vec::new();
    let mut moov_buf: Option<Vec<u8>> = None;
    while pos + 8 <= len {
        rd.seek_to(pos)?;
        let n = (len - pos).min(16) as usize;
        let mut h = [0u8; 16];
        rd.read_exact(&mut h[..n])?;
        let mut size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let typ = [h[4], h[5], h[6], h[7]];
        let mut hdr = 8u64;
        if size == 1 {
            if n < 16 {
                return corrupt("truncated 64-bit box header");
            }
            size = u64::from_be_bytes([h[8], h[9], h[10], h[11], h[12], h[13], h[14], h[15]]);
            hdr = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < hdr || pos + size > len {
            if &typ == b"mdat" {
                size = len - pos; // truncated recording: keep what is there
            } else {
                return corrupt("truncated MP4 box");
            }
        }
        match &typ {
            b"ftyp" if size < (1 << 20) => {
                rd.seek_to(pos)?;
                ftyp = rd.read_vec(size as usize)?;
            }
            b"moov" => {
                if size > (1 << 30) {
                    return unsupported("moov box larger than 1 GB");
                }
                rd.seek_to(pos + hdr)?;
                moov_buf = Some(rd.read_vec((size - hdr) as usize)?);
            }
            b"moof" => return unsupported("fragmented MP4 (fMP4)"),
            _ => {}
        }
        pos += size;
    }
    let moov_buf = moov_buf.ok_or_else(|| Error::Corrupt("no moov box (recording was not finalised?)".into()))?;
    let mut moov = BoxNode::cont(b"moov", parse_boxes(&moov_buf)?);
    drop(moov_buf);
    if moov.find(b"mvex").is_some() {
        return unsupported("fragmented MP4 (fMP4)");
    }
    let mvhd = moov.find(b"mvhd").ok_or_else(|| Error::Corrupt("moov without mvhd".into()))?;
    let (movie_ts, movie_dur) = if mvhd.data.first() == Some(&1) {
        (be32(&mvhd.data, 20)?, be64(&mvhd.data, 24)?)
    } else {
        (be32(&mvhd.data, 12)?, be32(&mvhd.data, 16)? as u64)
    };
    let mut tracks = Vec::new();
    for k in moov.kids.iter_mut().filter(|k| &k.typ == b"trak") {
        tracks.push(parse_trak(k)?);
    }
    if !tracks.iter().any(|t| matches!(t.kind, TrackKind::Video | TrackKind::Audio) && !t.dts.is_empty()) {
        return unsupported("no usable video or audio samples found");
    }
    Ok(Mp4Index { ftyp, moov, movie_ts: movie_ts.max(1), movie_dur, tracks })
}

impl Mp4Index {
    pub fn info(&self, size_bytes: u64) -> MediaInfo {
        let mut dur = self.movie_dur * 1000 / self.movie_ts as u64;
        if dur == 0 {
            dur = self
                .tracks
                .iter()
                .filter(|t| !t.dts.is_empty())
                .map(|t| (t.dts[t.dts.len() - 1] + t.last_dur) * 1000 / t.timescale as u64)
                .max()
                .unwrap_or(0);
        }
        let ext = if self.ftyp.get(8..12) == Some(b"qt  ") { "mov" } else { "mp4" };
        MediaInfo {
            container: Container::Mp4,
            ext: ext.into(),
            duration_ms: dur,
            size_bytes,
            tracks: self.tracks.iter().filter(|t| t.kind != TrackKind::Other).map(|t| t.info.clone()).collect(),
        }
    }
    fn video(&self) -> Option<&Mp4Track> {
        self.tracks.iter().find(|t| t.kind == TrackKind::Video && !t.dts.is_empty())
    }
}

fn pts(t: &Mp4Track, i: usize) -> i64 {
    t.dts[i] as i64 + t.cts[i] as i64
}

fn syncs(t: &Mp4Track) -> Vec<usize> {
    match &t.sync {
        Some(s) => s.clone(),
        None => (0..t.dts.len()).collect(),
    }
}

fn ms_to_ts(ms: u64, ts: u32) -> i64 {
    (ms as u128 * ts as u128 / 1000) as i64
}

fn choose_key(v: &Mp4Track, target: i64, snap: Snap) -> Option<usize> {
    let (mut before, mut after): (Option<usize>, Option<usize>) = (None, None);
    for i in syncs(v) {
        let p = pts(v, i);
        if p <= target && before.map_or(true, |b| p > pts(v, b)) {
            before = Some(i);
        }
        if p >= target && after.map_or(true, |a| p < pts(v, a)) {
            after = Some(i);
        }
    }
    match snap {
        Snap::Before => before.or(after),
        Snap::After => after.or(before),
        Snap::Nearest => match (before, after) {
            (Some(b), Some(a)) => Some(if target - pts(v, b) <= pts(v, a) - target { b } else { a }),
            (b, a) => b.or(a),
        },
    }
}

pub fn key_ms(ix: &Mp4Index, target_ms: u64, snap: Snap) -> Result<u64> {
    match ix.video() {
        None => Ok(target_ms),
        Some(v) => {
            let k = choose_key(v, ms_to_ts(target_ms, v.timescale) + v.shift, snap)
                .ok_or_else(|| Error::Unsupported("no video keyframe found".into()))?;
            Ok(((pts(v, k) - v.shift).max(0) as u128 * 1000 / v.timescale as u128) as u64)
        }
    }
}

// ---------------------------------------------------------------- cut

struct OutTrack {
    src: usize,
    idx: Vec<usize>,
    ndts: Vec<u64>,
    durs: Vec<u64>,
    /// (first position in idx, number of samples)
    chunks: Vec<(usize, usize)>,
    media_dur: u64,
    /// video only: presentation starts this far into the media (composition delay of the first frame)
    edit_media_time: u64,
    /// silence before the first sample (movie timescale) - keeps audio/subtitles in sync
    delay_movie: u64,
    /// how much of the media is shown (movie timescale)
    seg_movie: u64,
    needs_edts: bool,
    /// presentation duration in movie timescale (= delay + seg)
    pres_movie: u64,
}

fn put_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_be_bytes());
}

fn rle<T: PartialEq + Copy>(it: impl Iterator<Item = T>) -> Vec<(u32, T)> {
    let mut out: Vec<(u32, T)> = Vec::new();
    for x in it {
        match out.last_mut() {
            Some((c, y)) if *y == x => *c += 1,
            _ => out.push((1, x)),
        }
    }
    out
}

fn set_dur(data: &mut [u8], v0_off: usize, v1_off: usize, value: u64) {
    if data.first() == Some(&1) {
        if let Some(s) = data.get_mut(v1_off..v1_off + 8) {
            s.copy_from_slice(&value.to_be_bytes());
        }
    } else if let Some(s) = data.get_mut(v0_off..v0_off + 4) {
        s.copy_from_slice(&(value.min(u32::MAX as u64) as u32).to_be_bytes());
    }
}

fn build_stbl_tables(ix: &Mp4Index, o: &OutTrack, chunk_offsets: &[u64], co64: bool) -> Vec<BoxNode> {
    let t = &ix.tracks[o.src];
    let n = o.idx.len();
    let mut boxes = Vec::new();

    let mut stts = vec![0, 0, 0, 0];
    let runs = rle(o.durs.iter().copied());
    put_u32(&mut stts, runs.len() as u32);
    for (c, d) in &runs {
        put_u32(&mut stts, *c);
        put_u32(&mut stts, (*d).min(u32::MAX as u64) as u32);
    }
    boxes.push(mk(b"stts", &stts));

    if o.idx.iter().any(|&i| t.cts[i] != 0) {
        let neg = o.idx.iter().any(|&i| t.cts[i] < 0);
        let runs = rle(o.idx.iter().map(|&i| t.cts[i]));
        let mut b = vec![if neg { 1 } else { 0 }, 0, 0, 0];
        put_u32(&mut b, runs.len() as u32);
        for (c, v) in runs {
            put_u32(&mut b, c);
            put_u32(&mut b, v as u32);
        }
        boxes.push(mk(b"ctts", &b));
    }

    if let Some(sync) = &t.sync {
        let is_sync = |i: usize| sync.binary_search(&i).is_ok();
        let list: Vec<u32> = o.idx.iter().enumerate().filter(|(_, &i)| is_sync(i)).map(|(q, _)| q as u32 + 1).collect();
        let mut b = vec![0, 0, 0, 0];
        put_u32(&mut b, list.len() as u32);
        for x in list {
            put_u32(&mut b, x);
        }
        boxes.push(mk(b"stss", &b));
    }

    let mut stsc = vec![0, 0, 0, 0];
    let runs = rle(o.chunks.iter().map(|c| c.1 as u32));
    put_u32(&mut stsc, runs.len() as u32);
    let mut first_chunk = 1u32;
    for (c, spc) in runs {
        put_u32(&mut stsc, first_chunk);
        put_u32(&mut stsc, spc);
        put_u32(&mut stsc, 1);
        first_chunk += c;
    }
    boxes.push(mk(b"stsc", &stsc));

    let sizes: Vec<u32> = o.idx.iter().map(|&i| t.size[i]).collect();
    let mut stsz = vec![0, 0, 0, 0];
    if n > 0 && sizes.iter().all(|&s| s == sizes[0]) {
        put_u32(&mut stsz, sizes[0]);
        put_u32(&mut stsz, n as u32);
    } else {
        put_u32(&mut stsz, 0);
        put_u32(&mut stsz, n as u32);
        for s in sizes {
            put_u32(&mut stsz, s);
        }
    }
    boxes.push(mk(b"stsz", &stsz));

    let mut co = vec![0, 0, 0, 0];
    put_u32(&mut co, chunk_offsets.len() as u32);
    for &x in chunk_offsets {
        if co64 {
            co.extend_from_slice(&x.to_be_bytes());
        } else {
            put_u32(&mut co, x as u32);
        }
    }
    boxes.push(mk(if co64 { b"co64" } else { b"stco" }, &co));
    boxes
}

fn build_moov(ix: &Mp4Index, outs: &[OutTrack], chunk_rel: &[Vec<u64>], data_off: u64, co64: bool) -> Result<Vec<u8>> {
    let mut moov = ix.moov.clone();
    let mut movie_dur = 0u64;
    for o in outs {
        movie_dur = movie_dur.max(o.pres_movie);
    }
    let mut kids = Vec::new();
    for mut kid in moov.kids.drain(..) {
        match &kid.typ {
            b"mvhd" => {
                set_dur(&mut kid.data, 16, 24, movie_dur);
                kids.push(kid);
            }
            b"trak" => {
                let tkhd = kid.find(b"tkhd").ok_or_else(|| Error::Corrupt("trak without tkhd".into()))?;
                let v1 = tkhd.data.first() == Some(&1);
                let id = be32(&tkhd.data, if v1 { 20 } else { 12 })?;
                let Some(oi) = outs.iter().position(|o| ix.tracks[o.src].id == id) else { continue };
                let o = &outs[oi];
                let t = &ix.tracks[o.src];
                if let Some(tk) = kid.find_mut(b"tkhd") {
                    set_dur(&mut tk.data, 20, 28, o.pres_movie);
                }
                kid.kids.retain(|k| &k.typ != b"edts");
                if o.needs_edts {
                    let mut el = vec![0, 0, 0, 0];
                    put_u32(&mut el, if o.delay_movie > 0 { 2 } else { 1 });
                    if o.delay_movie > 0 {
                        put_u32(&mut el, o.delay_movie.min(u32::MAX as u64) as u32);
                        put_u32(&mut el, u32::MAX); // media_time = -1: empty edit
                        el.extend_from_slice(&[0, 1, 0, 0]);
                    }
                    put_u32(&mut el, o.seg_movie.min(u32::MAX as u64) as u32);
                    put_u32(&mut el, o.edit_media_time.min(i32::MAX as u64) as u32);
                    el.extend_from_slice(&[0, 1, 0, 0]);
                    kid.kids.insert(1.min(kid.kids.len()), BoxNode::cont(b"edts", vec![BoxNode::leaf(b"elst", el)]));
                }
                let offsets: Vec<u64> = chunk_rel[oi].iter().map(|r| data_off + r).collect();
                let tables = build_stbl_tables(ix, o, &offsets, co64);
                let mdia = kid.find_mut(b"mdia").ok_or_else(|| Error::Corrupt("trak without mdia".into()))?;
                if let Some(h) = mdia.find_mut(b"mdhd") {
                    set_dur(&mut h.data, 16, 24, o.media_dur);
                }
                let minf = mdia.find_mut(b"minf").ok_or_else(|| Error::Corrupt("mdia without minf".into()))?;
                let stbl = minf.find_mut(b"stbl").ok_or_else(|| Error::Corrupt("minf without stbl".into()))?;
                stbl.kids.extend(tables);
                let _ = t;
                kids.push(kid);
            }
            _ => kids.push(kid),
        }
    }
    moov.kids = kids;
    let mut out = Vec::new();
    moov.ser(&mut out);
    Ok(out)
}

pub fn cut<R: Read + Seek, W: Write + Seek>(
    rd: &mut Reader<R>,
    ix: &Mp4Index,
    p: &CutParams,
    out: &mut W,
    ctl: &mut Control,
) -> Result<CutReport> {
    let wanted = |t: &Mp4Track| match t.kind {
        TrackKind::Video | TrackKind::Audio => !t.dts.is_empty(),
        TrackKind::Subtitle => p.include_subs && !t.dts.is_empty(),
        TrackKind::Other => false,
    };

    // ---- 1. decide the range, in a reference timescale
    let mut sels: Vec<(usize, Vec<usize>)> = Vec::new();
    // origin / tail are *presentation* times (source edit-list offset already removed), in `ref_ts` units
    let (origin, tail, ref_ts): (i128, i128, i128);
    if let Some(vi) = ix.tracks.iter().position(|t| t.kind == TrackKind::Video && !t.dts.is_empty()) {
        let v = &ix.tracks[vi];
        let n = v.dts.len();
        let start_t = ms_to_ts(p.start_ms, v.timescale) + v.shift;
        let end_t = ms_to_ts(p.end_ms, v.timescale) + v.shift;
        let k = choose_key(v, start_t, p.snap).ok_or_else(|| Error::Unsupported("no video keyframe found".into()))?;
        if pts(v, k) >= end_t {
            return Err(Error::InvalidArg(
                "No keyframe inside the chosen range. Move the end later or use another snap mode.".into(),
            ));
        }
        let all = syncs(v);
        let ke = all.iter().copied().filter(|&i| i >= k && pts(v, i) < end_t).max_by_key(|&i| pts(v, i)).unwrap_or(k);
        let nxt = all.iter().copied().filter(|&i| i > ke).min().unwrap_or(n);
        let mut list: Vec<usize> = (ke..nxt).collect();
        if ke == k {
            list.retain(|&i| i == k || pts(v, i) >= pts(v, k));
        }
        let pl: Vec<i64> = list.iter().map(|&i| pts(v, i)).collect();
        let m = cover_end(&pl, end_t);
        if m == 0 {
            return corrupt("empty GOP");
        }
        let last = list[m - 1];
        let v_end = pl[..m].iter().copied().max().unwrap_or(end_t);
        let vsel: Vec<usize> = (k..=last).filter(|&i| pts(v, i) >= pts(v, k)).collect();
        sels.push((vi, vsel));
        origin = (pts(v, k) - v.shift) as i128;
        tail = (end_t.max(v_end) - v.shift) as i128;
        ref_ts = v.timescale as i128;
    } else {
        origin = p.start_ms as i128;
        tail = p.end_ms as i128;
        ref_ts = 1000;
    }
    let start_pts_ms = (origin.max(0) * 1000 / ref_ts) as u64;
    for (ti, t) in ix.tracks.iter().enumerate() {
        if t.kind == TrackKind::Video && sels.first().map_or(false, |s| s.0 == ti) {
            continue;
        }
        if !wanted(t) || (t.kind == TrackKind::Video) {
            continue;
        }
        let tts = t.timescale as i128;
        let sh = t.shift as i128;
        let a = t.dts.partition_point(|&d| (d as i128 - sh) * ref_ts < origin * tts);
        let b = t.dts.partition_point(|&d| (d as i128 - sh) * ref_ts < tail * tts);
        if b > a {
            sels.push((ti, (a..b).collect()));
        }
    }
    if sels.is_empty() {
        return unsupported("nothing to copy in that range");
    }

    // ---- 2. per-track output timelines
    let mut outs: Vec<OutTrack> = Vec::new();
    let mut cap_movie: Option<u64> = None;
    for (ti, idx) in sels {
        let t = &ix.tracks[ti];
        let base = t.dts[idx[0]];
        let ndts: Vec<u64> = idx.iter().map(|&i| t.dts[i] - base).collect();
        let n = idx.len();
        let mut durs = Vec::with_capacity(n);
        for q in 0..n {
            durs.push(if q + 1 < n {
                ndts[q + 1].saturating_sub(ndts[q])
            } else if idx[q] + 1 < t.dts.len() {
                t.dts[idx[q] + 1] - t.dts[idx[q]]
            } else {
                t.last_dur
            });
        }
        let media_dur = ndts[n - 1] + durs[n - 1];
        let is_video = t.kind == TrackKind::Video;
        let edit = if is_video { t.cts[idx[0]].max(0) as u64 } else { 0 };
        let edit = if edit >= media_dur { 0 } else { edit };
        let movie_ts = ix.movie_ts as u128;
        let full_movie = ((media_dur - edit) as u128 * movie_ts / t.timescale as u128) as u64;
        let (delay_movie, seg_movie) = if is_video {
            (0u64, full_movie)
        } else {
            // where the first sample sits on the clip timeline, in movie units
            let first_pres = (t.dts[idx[0]] as i128 - t.shift as i128) * movie_ts as i128 / t.timescale as i128;
            let org = origin * movie_ts as i128 / ref_ts;
            let delay = (first_pres - org).max(0) as u64;
            let cap = cap_movie.unwrap_or(((tail - origin).max(0) * movie_ts as i128 / ref_ts) as u64);
            (delay, full_movie.min(cap.saturating_sub(delay)))
        };
        if is_video {
            cap_movie = Some(seg_movie);
        } else if seg_movie == 0 {
            continue;
        }
        let needs_edts = edit > 0 || delay_movie > 0 || seg_movie < full_movie;
        outs.push(OutTrack {
            src: ti,
            idx,
            ndts,
            durs,
            chunks: Vec::new(),
            media_dur,
            edit_media_time: edit,
            delay_movie,
            seg_movie,
            needs_edts,
            pres_movie: delay_movie + seg_movie,
        });
    }

    // ---- 3. interleave into ~1 s chunks
    let mut order: Vec<(usize, usize)> = Vec::new();
    let mut cur = vec![0usize; outs.len()];
    let mut w = 1u128;
    loop {
        let mut any = false;
        for (ti, o) in outs.iter_mut().enumerate() {
            let tts = ix.tracks[o.src].timescale as u128;
            let start = cur[ti];
            while cur[ti] < o.idx.len() && (o.ndts[cur[ti]] as u128) < w * tts {
                cur[ti] += 1;
            }
            if cur[ti] > start {
                o.chunks.push((start, cur[ti] - start));
                order.push((ti, o.chunks.len() - 1));
            }
            if cur[ti] < o.idx.len() {
                any = true;
            }
        }
        if !any {
            break;
        }
        // jump over silent stretches
        let next = outs
            .iter()
            .enumerate()
            .filter(|(ti, o)| cur[*ti] < o.idx.len())
            .map(|(ti, o)| o.ndts[cur[ti]] as u128 / ix.tracks[o.src].timescale as u128 + 1)
            .min()
            .unwrap_or(w + 1);
        w = next.max(w + 1);
    }

    let mut chunk_rel: Vec<Vec<u64>> = outs.iter().map(|o| vec![0u64; o.chunks.len()]).collect();
    let mut total = 0u64;
    for &(ti, ci) in &order {
        chunk_rel[ti][ci] = total;
        let (s, c) = outs[ti].chunks[ci];
        let t = &ix.tracks[outs[ti].src];
        total += outs[ti].idx[s..s + c].iter().map(|&i| t.size[i] as u64).sum::<u64>();
    }

    // ---- 4. headers
    let ftyp: Vec<u8> = if ix.ftyp.is_empty() {
        let mut f = Vec::new();
        f.extend_from_slice(&[0, 0, 0, 0x18]);
        f.extend_from_slice(b"ftypisom");
        f.extend_from_slice(&[0, 0, 2, 0]);
        f.extend_from_slice(b"isomiso2");
        f
    } else {
        ix.ftyp.clone()
    };
    let mdat_hdr: u64 = if total + 8 <= u32::MAX as u64 { 8 } else { 16 };
    let len32 = build_moov(ix, &outs, &chunk_rel, 0, false)?.len() as u64;
    let co64 = ftyp.len() as u64 + len32 + mdat_hdr + total > u32::MAX as u64;
    let moov_len = if co64 { build_moov(ix, &outs, &chunk_rel, 0, true)?.len() as u64 } else { len32 };
    let data_off = ftyp.len() as u64 + moov_len + mdat_hdr;
    let moov = build_moov(ix, &outs, &chunk_rel, data_off, co64)?;
    debug_assert_eq!(moov.len() as u64, moov_len);

    // ---- 5. write
    out.seek(SeekFrom::Start(0))?;
    out.write_all(&ftyp)?;
    out.write_all(&moov)?;
    if mdat_hdr == 8 {
        out.write_all(&((total + 8) as u32).to_be_bytes())?;
        out.write_all(b"mdat")?;
    } else {
        out.write_all(&1u32.to_be_bytes())?;
        out.write_all(b"mdat")?;
        out.write_all(&(total + 16).to_be_bytes())?;
    }
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    let total_nz = total.max(1);
    for &(ti, ci) in &order {
        ctl.check()?;
        (ctl.progress)(done, total_nz);
        let (s, c) = outs[ti].chunks[ci];
        let t = &ix.tracks[outs[ti].src];
        let mut run: Option<(u64, u64)> = None;
        for &i in &outs[ti].idx[s..s + c] {
            let (o, l) = (t.off[i], t.size[i] as u64);
            match run {
                Some((ro, rl)) if ro + rl == o => run = Some((ro, rl + l)),
                Some((ro, rl)) => {
                    rd.copy_range(ro, rl, out, &mut buf)?;
                    done += rl;
                    run = Some((o, l));
                }
                None => run = Some((o, l)),
            }
        }
        if let Some((ro, rl)) = run {
            rd.copy_range(ro, rl, out, &mut buf)?;
            done += rl;
        }
    }
    out.flush()?;
    (ctl.progress)(total_nz, total_nz);

    let dur_ms = outs.iter().map(|o| o.pres_movie).max().unwrap_or(0) * 1000 / ix.movie_ts as u64;
    Ok(CutReport {
        container: Container::Mp4,
        start_ms: start_pts_ms,
        end_ms: start_pts_ms + dur_ms,
        bytes: data_off + total,
    })
}
