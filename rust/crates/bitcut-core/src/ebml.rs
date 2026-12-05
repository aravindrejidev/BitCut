//! EBML (Matroska) primitives: variable-length ints, element reading and writing.

use crate::error::{corrupt, Error, Result};
use crate::reader::Reader;
use std::io::{Read, Seek};

pub const ID_EBML: u32 = 0x1A45DFA3;
pub const ID_DOCTYPE: u32 = 0x4282;
pub const ID_SEGMENT: u32 = 0x18538067;
pub const ID_SEEKHEAD: u32 = 0x114D9B74;
pub const ID_SEEK: u32 = 0x4DBB;
pub const ID_SEEKID: u32 = 0x53AB;
pub const ID_SEEKPOS: u32 = 0x53AC;
pub const ID_INFO: u32 = 0x1549A966;
pub const ID_TIMESCALE: u32 = 0x2AD7B1;
pub const ID_DURATION: u32 = 0x4489;
pub const ID_MUXINGAPP: u32 = 0x4D80;
pub const ID_WRITINGAPP: u32 = 0x5741;
pub const ID_TRACKS: u32 = 0x1654AE6B;
pub const ID_TRACKENTRY: u32 = 0xAE;
pub const ID_TRACKNUMBER: u32 = 0xD7;
pub const ID_TRACKTYPE: u32 = 0x83;
pub const ID_CODECID: u32 = 0x86;
pub const ID_CODECPRIVATE: u32 = 0x63A2;
pub const ID_LANGUAGE: u32 = 0x22B59C;
pub const ID_DEFAULTDURATION: u32 = 0x23E383;
pub const ID_VIDEO: u32 = 0xE0;
pub const ID_PIXELWIDTH: u32 = 0xB0;
pub const ID_PIXELHEIGHT: u32 = 0xBA;
pub const ID_COLOUR: u32 = 0x55B0;
pub const ID_BITSPERCHANNEL: u32 = 0x55B2;
pub const ID_TRANSFER: u32 = 0x55BA;
pub const ID_AUDIO: u32 = 0xE1;
pub const ID_SAMPLINGFREQ: u32 = 0xB5;
pub const ID_CHANNELS: u32 = 0x9F;
pub const ID_BITDEPTH: u32 = 0x6264;
pub const ID_CLUSTER: u32 = 0x1F43B675;
pub const ID_TIMECODE: u32 = 0xE7;
pub const ID_SIMPLEBLOCK: u32 = 0xA3;
pub const ID_BLOCKGROUP: u32 = 0xA0;
pub const ID_BLOCK: u32 = 0xA1;
pub const ID_BLOCKDURATION: u32 = 0x9B;
pub const ID_REFBLOCK: u32 = 0xFB;
pub const ID_CUES: u32 = 0x1C53BB6B;
pub const ID_CUEPOINT: u32 = 0xBB;
pub const ID_CUETIME: u32 = 0xB3;
pub const ID_CUETRACKPOS: u32 = 0xB7;
pub const ID_CUETRACK: u32 = 0xF7;
pub const ID_CUECLUSTERPOS: u32 = 0xF1;
pub const ID_VOID: u32 = 0xEC;

// ---------------------------------------------------------------- reading

#[inline]
pub fn id_len(b0: u8) -> Option<usize> {
    if b0 == 0 {
        return None;
    }
    let l = b0.leading_zeros() as usize + 1;
    if l > 4 {
        None
    } else {
        Some(l)
    }
}

#[inline]
pub fn size_len(b0: u8) -> Option<usize> {
    if b0 == 0 {
        None
    } else {
        Some(b0.leading_zeros() as usize + 1)
    }
}

impl<R: Read + Seek> Reader<R> {
    pub fn read_id(&mut self) -> Result<u32> {
        let b0 = self.read_u8()?;
        let l = id_len(b0).ok_or_else(|| Error::Corrupt("invalid EBML element id".into()))?;
        let mut v = b0 as u32;
        for _ in 1..l {
            v = (v << 8) | self.read_u8()? as u32;
        }
        Ok(v)
    }

    /// `None` means "unknown size".
    pub fn read_size(&mut self) -> Result<Option<u64>> {
        let b0 = self.read_u8()?;
        let l = size_len(b0).ok_or_else(|| Error::Corrupt("invalid EBML size".into()))?;
        let mask = (1u64 << (8 - l)) - 1;
        let mut v = (b0 as u64) & mask;
        let mut all_ones = v == mask;
        for _ in 1..l {
            let b = self.read_u8()?;
            if b != 0xFF {
                all_ones = false;
            }
            v = (v << 8) | b as u64;
        }
        Ok(if all_ones { None } else { Some(v) })
    }
}

pub fn parse_id(buf: &[u8], p: &mut usize) -> Option<u32> {
    let b0 = *buf.get(*p)?;
    let l = id_len(b0)?;
    if *p + l > buf.len() {
        return None;
    }
    let mut v = 0u32;
    for i in 0..l {
        v = (v << 8) | buf[*p + i] as u32;
    }
    *p += l;
    Some(v)
}

/// Outer `None` = malformed, inner `None` = unknown size.
pub fn parse_size(buf: &[u8], p: &mut usize) -> Option<Option<u64>> {
    let b0 = *buf.get(*p)?;
    let l = size_len(b0)?;
    if *p + l > buf.len() {
        return None;
    }
    let mask = (1u64 << (8 - l)) - 1;
    let mut v = (b0 as u64) & mask;
    let mut all_ones = v == mask;
    for i in 1..l {
        let b = buf[*p + i];
        if b != 0xFF {
            all_ones = false;
        }
        v = (v << 8) | b as u64;
    }
    *p += l;
    Some(if all_ones { None } else { Some(v) })
}

#[derive(Clone, Copy, Debug)]
pub struct Child {
    pub id: u32,
    /// start of the element header
    pub start: usize,
    /// start of the payload
    pub data: usize,
    pub end: usize,
}

/// Splits a master element's payload into its direct children.
pub fn children(buf: &[u8]) -> Result<Vec<Child>> {
    let mut v = Vec::new();
    let mut p = 0usize;
    while p < buf.len() {
        let start = p;
        let id = parse_id(buf, &mut p).ok_or_else(|| Error::Corrupt("bad child id".into()))?;
        let size = parse_size(buf, &mut p).ok_or_else(|| Error::Corrupt("bad child size".into()))?;
        let data = p;
        let end = match size {
            Some(s) => data.checked_add(s as usize).ok_or_else(|| Error::Corrupt("size overflow".into()))?,
            None => buf.len(),
        };
        if end > buf.len() {
            return corrupt("child element runs past its parent");
        }
        v.push(Child { id, start, data, end });
        p = end;
    }
    Ok(v)
}

pub fn be_uint(b: &[u8]) -> u64 {
    b.iter().take(8).fold(0u64, |a, &x| (a << 8) | x as u64)
}

pub fn be_float(b: &[u8]) -> f64 {
    match b.len() {
        4 => f32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64,
        8 => f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        _ => 0.0,
    }
}

// ---------------------------------------------------------------- writing

pub fn id_bytes(id: u32) -> Vec<u8> {
    let b = id.to_be_bytes();
    let skip = b.iter().take_while(|&&x| x == 0).count().min(3);
    b[skip..].to_vec()
}

/// Smallest valid size vint for `n`.
pub fn vint_size(n: u64) -> Vec<u8> {
    for k in 1..=8usize {
        if n < (1u64 << (7 * k)) - 1 {
            let x = (1u64 << (7 * k)) | n;
            return x.to_be_bytes()[8 - k..].to_vec();
        }
    }
    unreachable!("EBML size does not fit 8 bytes")
}

/// 8-byte size vint, used for fields we patch after the fact.
pub fn vint_size8(n: u64) -> [u8; 8] {
    let x = (1u64 << 56) | n;
    x.to_be_bytes()
}

pub fn el(id: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = id_bytes(id);
    v.extend(vint_size(payload.len() as u64));
    v.extend_from_slice(payload);
    v
}

pub fn el_uint(id: u32, val: u64) -> Vec<u8> {
    let b = val.to_be_bytes();
    let skip = b.iter().take_while(|&&x| x == 0).count().min(7);
    el(id, &b[skip..])
}

/// Always 8 payload bytes (patchable in place).
pub fn el_uint8(id: u32, val: u64) -> Vec<u8> {
    el(id, &val.to_be_bytes())
}

pub fn el_float64(id: u32, val: f64) -> Vec<u8> {
    el(id, &val.to_be_bytes())
}

pub fn el_str(id: u32, s: &str) -> Vec<u8> {
    el(id, s.as_bytes())
}

/// A Void element that occupies exactly `total` bytes (2..=129).
pub fn void(total: usize) -> Vec<u8> {
    assert!((2..=129).contains(&total));
    let mut v = vec![ID_VOID as u8, 0x80 | (total - 2) as u8];
    v.resize(total, 0);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn vint_roundtrip() {
        for n in [0u64, 1, 126, 127, 128, 16382, 16383, 1 << 21, 1 << 35, (1 << 56) - 2] {
            let b = vint_size(n);
            let mut p = 0;
            assert_eq!(parse_size(&b, &mut p), Some(Some(n)), "n={n}");
            assert_eq!(p, b.len());
            let mut r = Reader::new(Cursor::new(b.clone())).unwrap();
            assert_eq!(r.read_size().unwrap(), Some(n));
        }
        let b8 = vint_size8(1234);
        let mut p = 0;
        assert_eq!(parse_size(&b8, &mut p), Some(Some(1234)));
        // unknown size
        let mut p = 0;
        assert_eq!(parse_size(&[0xFF], &mut p), Some(None));
    }

    #[test]
    fn ids() {
        assert_eq!(id_bytes(ID_SEGMENT), vec![0x18, 0x53, 0x80, 0x67]);
        assert_eq!(id_bytes(ID_SIMPLEBLOCK), vec![0xA3]);
        let mut p = 0;
        assert_eq!(parse_id(&[0x1F, 0x43, 0xB6, 0x75], &mut p), Some(ID_CLUSTER));
    }

    #[test]
    fn child_split() {
        let mut payload = el_uint(ID_TIMECODE, 300);
        payload.extend(el_str(ID_CODECID, "V_TEST"));
        let ch = children(&payload).unwrap();
        assert_eq!(ch.len(), 2);
        assert_eq!(ch[0].id, ID_TIMECODE);
        assert_eq!(be_uint(&payload[ch[0].data..ch[0].end]), 300);
    }
}
