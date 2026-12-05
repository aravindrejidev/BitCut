//! Public engine API shared by both container back-ends.

use crate::error::*;
use crate::json::Obj;
use crate::media::*;
use crate::reader::Reader;
use crate::{mkv, mp4};
use std::io::{Read, Seek, Write};
use std::sync::atomic::{AtomicBool, Ordering};

/// Where a lossless cut may begin when the requested start is not on a keyframe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snap {
    /// Last keyframe at or before the start: nothing you asked for is lost, a little lead-in is added.
    Before,
    Nearest,
    /// First keyframe at or after the start: clip starts a bit later, no extra lead-in.
    After,
}

impl Snap {
    pub fn from_i32(v: i32) -> Snap {
        match v {
            1 => Snap::Nearest,
            2 => Snap::After,
            _ => Snap::Before,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CutParams {
    pub start_ms: u64,
    pub end_ms: u64,
    pub snap: Snap,
    pub include_subs: bool,
}

#[derive(Clone, Debug)]
pub struct CutReport {
    pub container: Container,
    /// Where the clip really starts in the source (after keyframe snapping).
    pub start_ms: u64,
    /// Where the clip really ends in the source.
    pub end_ms: u64,
    pub bytes: u64,
}

impl CutReport {
    pub fn to_json(&self) -> String {
        Obj::new()
            .bool("ok", true)
            .str("container", self.container.name())
            .uint("start_ms", self.start_ms)
            .uint("end_ms", self.end_ms)
            .uint("duration_ms", self.end_ms.saturating_sub(self.start_ms))
            .uint("bytes", self.bytes)
            .end()
    }
}

/// Cancellation flag + progress sink handed to a running cut.
pub struct Control<'a> {
    pub cancel: &'a AtomicBool,
    /// (bytes done, bytes total)
    pub progress: &'a mut dyn FnMut(u64, u64),
}

impl Control<'_> {
    #[inline]
    pub fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

enum Index {
    Mkv(mkv::MkvIndex),
    Mp4(mp4::Mp4Index),
}

/// An opened source file. Open it once, cut as many clips as you like.
pub struct Session<R: Read + Seek> {
    rd: Reader<R>,
    idx: Index,
    info: MediaInfo,
}

impl<R: Read + Seek> Session<R> {
    pub fn open(src: R) -> Result<Self> {
        let mut rd = Reader::new(src)?;
        if rd.len() < 16 {
            return corrupt("file is too small to be a video");
        }
        let mut head = [0u8; 12];
        rd.read_exact(&mut head)?;
        let (idx, info) = if head[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
            let ix = mkv::open(&mut rd)?;
            let info = ix.info(rd.len());
            (Index::Mkv(ix), info)
        } else if matches!(&head[4..8], b"ftyp" | b"moov" | b"mdat" | b"free" | b"wide" | b"skip") {
            let ix = mp4::open(&mut rd)?;
            let info = ix.info(rd.len());
            (Index::Mp4(ix), info)
        } else {
            return unsupported("BitCut reads MKV / WebM and MP4 / MOV files");
        };
        Ok(Session { rd, idx, info })
    }

    pub fn info(&self) -> &MediaInfo {
        &self.info
    }

    /// Keyframe lookup for the UI.
    /// `mode`: 0 = at-or-before, 1 = nearest, 2 = at-or-after, 3 = previous keyframe, 4 = next keyframe.
    pub fn keyframe(&mut self, ms: u64, mode: i32) -> Result<Option<u64>> {
        let (target, snap) = match mode {
            3 => (ms.saturating_sub(1), Snap::Before),
            4 => (ms + 1, Snap::After),
            m => (ms, Snap::from_i32(m)),
        };
        let r = match &self.idx {
            Index::Mkv(ix) => mkv::key_ms(&mut self.rd, ix, target, snap),
            Index::Mp4(ix) => mp4::key_ms(ix, target, snap),
        };
        match r {
            Ok(v) => Ok(Some(v)),
            Err(Error::Unsupported(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Rough size of the clip, used for the free-space pre-check.
    pub fn estimate_bytes(&self, start_ms: u64, end_ms: u64) -> u64 {
        let d = self.info.duration_ms.max(1) as u128;
        let span = end_ms.saturating_sub(start_ms) as u128;
        (span * self.info.size_bytes as u128 / d) as u64 + (24 << 20)
    }

    /// Lossless cut. `out` must be a fresh, empty, seekable destination.
    pub fn cut<W: Write + Seek>(&mut self, out: &mut W, p: &CutParams, ctl: &mut Control) -> Result<CutReport> {
        if p.end_ms <= p.start_ms {
            return Err(Error::InvalidArg("End time must be after the start time".into()));
        }
        if self.info.duration_ms > 0 && p.start_ms >= self.info.duration_ms {
            return Err(Error::InvalidArg("Start time is beyond the end of the video".into()));
        }
        match &self.idx {
            Index::Mkv(ix) => mkv::cut(&mut self.rd, ix, p, out, ctl),
            Index::Mp4(ix) => mp4::cut(&mut self.rd, ix, p, out, ctl),
        }
    }
}

/// Given the presentation timestamps of one GOP in *decode order* (index 0 = its keyframe),
/// returns how many frames to keep so that:
///   * every frame shown before `end` is kept, and
///   * the kept frames are a clean prefix in presentation order (no B-frame ever refers
///     to a frame that was cut away, and there is no gap at the tail).
pub(crate) fn cover_end(pts: &[i64], end: i64) -> usize {
    let n = pts.len();
    if n == 0 {
        return 0;
    }
    let need = pts.iter().rposition(|&p| p < end).unwrap_or(0);
    let mut suffix_min = vec![i64::MAX; n + 1];
    for i in (0..n).rev() {
        suffix_min[i] = suffix_min[i + 1].min(pts[i]);
    }
    let mut mx = i64::MIN;
    for j in 0..n {
        mx = mx.max(pts[j]);
        if j >= need && mx < suffix_min[j + 1] {
            return j + 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_no_bframes() {
        let pts = [0, 1, 2, 3, 4, 5];
        assert_eq!(cover_end(&pts, 3), 3); // frames 0,1,2
        assert_eq!(cover_end(&pts, 100), 6);
        assert_eq!(cover_end(&pts, 1), 1);
    }

    #[test]
    fn cover_bframes() {
        // decode order I0 P8 B4 B2 B1 B3 B6 B5 B7
        let pts = [0, 8, 4, 2, 1, 3, 6, 5, 7];
        // end=5 -> frames 0..4 needed, up to decode index 5 (B3) but P8 is in the prefix, so extend to the clean cut at the end
        assert_eq!(cover_end(&pts, 5), 9);
        assert_eq!(cover_end(&pts, 1), 1);
    }
}
