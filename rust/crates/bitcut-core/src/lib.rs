//! BitCut core engine.
//!
//! Lossless clip cutting for MKV/WebM and MP4/MOV without decoding or re-encoding:
//! video/audio packets are copied byte-for-byte, so 10-bit HEVC, HDR metadata,
//! Dolby Vision layers, AC-3/E-AC-3/DTS/TrueHD audio etc. survive untouched.

pub mod ebml;
pub mod error;
pub mod json;
pub mod media;
pub mod mkv;
pub mod mp4;
pub mod reader;
pub mod session;
pub mod time;

pub use error::{Error, Result};
pub use media::{Container, MediaInfo, TrackInfo, TrackKind};
pub use session::{Control, CutParams, CutReport, Session, Snap};
