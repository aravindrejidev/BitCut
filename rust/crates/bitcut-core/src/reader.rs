use crate::error::{Error, Result};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};

/// Buffered, position-tracking random-access reader.
///
/// Movie files are huge, so we never load them: we hop from header to header with
/// `seek_to` (cheap when the target is inside the buffer) and only pull payload
/// bytes that we really copy.
pub struct Reader<R: Read + Seek> {
    inner: BufReader<R>,
    pos: u64,
    len: u64,
}

impl<R: Read + Seek> Reader<R> {
    pub fn new(mut r: R) -> io::Result<Self> {
        let len = r.seek(SeekFrom::End(0))?;
        r.seek(SeekFrom::Start(0))?;
        Ok(Self { inner: BufReader::with_capacity(256 * 1024, r), pos: 0, len })
    }

    #[inline]
    pub fn len(&self) -> u64 {
        self.len
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    #[inline]
    pub fn pos(&self) -> u64 {
        self.pos
    }
    #[inline]
    pub fn remaining(&self) -> u64 {
        self.len.saturating_sub(self.pos)
    }

    pub fn seek_to(&mut self, p: u64) -> io::Result<()> {
        if p == self.pos {
            return Ok(());
        }
        let delta = p as i128 - self.pos as i128;
        self.inner.seek_relative(delta as i64)?;
        self.pos = p;
        Ok(())
    }

    pub fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        self.inner.read_exact(buf)?;
        self.pos += buf.len() as u64;
        Ok(())
    }

    pub fn read_u8(&mut self) -> io::Result<u8> {
        let mut b = [0u8; 1];
        self.read_exact(&mut b)?;
        Ok(b[0])
    }

    /// Reads exactly `n` bytes; refuses sizes beyond the end of the file so a corrupt
    /// size field can never make us allocate gigabytes.
    pub fn read_vec(&mut self, n: usize) -> Result<Vec<u8>> {
        if n as u64 > self.remaining() {
            return Err(Error::Corrupt("element is larger than the file".into()));
        }
        let mut v = vec![0u8; n];
        self.read_exact(&mut v)?;
        Ok(v)
    }

    /// Appends `n` more bytes to `v`.
    pub fn read_append(&mut self, v: &mut Vec<u8>, n: usize) -> Result<()> {
        if n as u64 > self.remaining() {
            return Err(Error::Corrupt("element is larger than the file".into()));
        }
        let old = v.len();
        v.resize(old + n, 0);
        self.read_exact(&mut v[old..])?;
        Ok(())
    }

    /// Copies `n` bytes from `off` to `w` using `buf` as scratch space.
    pub fn copy_range<W: Write>(&mut self, off: u64, n: u64, w: &mut W, buf: &mut [u8]) -> Result<()> {
        if off.checked_add(n).map_or(true, |e| e > self.len) {
            return Err(Error::Corrupt("sample lies outside the file".into()));
        }
        self.seek_to(off)?;
        let mut left = n;
        while left > 0 {
            let take = (buf.len() as u64).min(left) as usize;
            self.read_exact(&mut buf[..take])?;
            w.write_all(&buf[..take])?;
            left -= take as u64;
        }
        Ok(())
    }
}
