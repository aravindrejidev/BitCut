use crate::json::{self, Obj};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Mkv,
    Mp4,
}

impl Container {
    pub fn name(self) -> &'static str {
        match self {
            Container::Mkv => "mkv",
            Container::Mp4 => "mp4",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TrackKind {
    Video,
    Audio,
    Subtitle,
    #[default]
    Other,
}

impl TrackKind {
    pub fn name(self) -> &'static str {
        match self {
            TrackKind::Video => "video",
            TrackKind::Audio => "audio",
            TrackKind::Subtitle => "subtitle",
            TrackKind::Other => "other",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TrackInfo {
    pub id: u64,
    pub kind: TrackKind,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// 0 = unknown
    pub bit_depth: u32,
    pub fps: f64,
    pub channels: u32,
    pub sample_rate: u32,
    pub lang: String,
    /// "", "PQ" (HDR10 / Dolby Vision base) or "HLG"
    pub hdr: String,
}

impl TrackInfo {
    /// Human readable one-liner for the UI, e.g. `HEVC · 1920×1080 · 10-bit · 23.976 fps · HDR PQ`.
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = vec![self.codec.clone()];
        match self.kind {
            TrackKind::Video => {
                if self.width > 0 {
                    parts.push(format!("{}×{}", self.width, self.height));
                }
                if self.bit_depth > 0 {
                    parts.push(format!("{}-bit", self.bit_depth));
                }
                if self.fps > 1.0 {
                    let f = format!("{:.3}", self.fps);
                    parts.push(format!("{} fps", f.trim_end_matches('0').trim_end_matches('.')));
                }
                if !self.hdr.is_empty() {
                    parts.push(format!("HDR {}", self.hdr));
                }
            }
            TrackKind::Audio => {
                parts.push(match self.channels {
                    0 => String::new(),
                    1 => "mono".into(),
                    2 => "stereo".into(),
                    6 => "5.1".into(),
                    8 => "7.1".into(),
                    n => format!("{n}ch"),
                });
                if !self.lang.is_empty() && self.lang != "und" {
                    parts.push(self.lang.clone());
                }
            }
            _ => {
                if !self.lang.is_empty() && self.lang != "und" {
                    parts.push(self.lang.clone());
                }
            }
        }
        parts.retain(|p| !p.is_empty());
        parts.join(" · ")
    }

    pub fn to_json(&self) -> String {
        Obj::new()
            .str("label", &self.label())
            .uint("id", self.id)
            .str("kind", self.kind.name())
            .str("codec", &self.codec)
            .uint("width", self.width as u64)
            .uint("height", self.height as u64)
            .uint("bit_depth", self.bit_depth as u64)
            .float("fps", self.fps)
            .uint("channels", self.channels as u64)
            .uint("sample_rate", self.sample_rate as u64)
            .str("lang", &self.lang)
            .str("hdr", &self.hdr)
            .end()
    }
}

#[derive(Clone, Debug)]
pub struct MediaInfo {
    pub container: Container,
    /// File extension to use for exported clips ("mkv", "webm", "mp4", "mov").
    pub ext: String,
    pub duration_ms: u64,
    pub size_bytes: u64,
    pub tracks: Vec<TrackInfo>,
}

impl MediaInfo {
    pub fn to_json(&self) -> String {
        let tracks: Vec<String> = self.tracks.iter().map(|t| t.to_json()).collect();
        Obj::new()
            .str("container", self.container.name())
            .str("ext", &self.ext)
            .uint("duration_ms", self.duration_ms)
            .uint("size_bytes", self.size_bytes)
            .raw("tracks", &json::arr(&tracks))
            .end()
    }
}

/// Bit depth from an `avcC` record (needs the High-profile extension for >8 bit).
pub fn avcc_bit_depth(c: &[u8]) -> u32 {
    if c.len() < 7 || c[0] != 1 {
        return 0;
    }
    let profile = c[1];
    if !matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134) {
        return 8;
    }
    let mut p = 5usize;
    let n_sps = (c[p] & 0x1f) as usize;
    p += 1;
    for _ in 0..n_sps {
        if p + 2 > c.len() {
            return 0;
        }
        p += 2 + u16::from_be_bytes([c[p], c[p + 1]]) as usize;
    }
    if p >= c.len() {
        return 0;
    }
    let n_pps = c[p] as usize;
    p += 1;
    for _ in 0..n_pps {
        if p + 2 > c.len() {
            return 0;
        }
        p += 2 + u16::from_be_bytes([c[p], c[p + 1]]) as usize;
    }
    if p + 3 <= c.len() {
        (c[p + 1] & 7) as u32 + 8
    } else {
        // High 10 profile always means 10-bit when the extension is missing.
        if profile == 110 { 10 } else { 8 }
    }
}

/// Bit depth from an `hvcC` record.
pub fn hvcc_bit_depth(c: &[u8]) -> u32 {
    if c.len() < 19 || c[0] != 1 {
        return 0;
    }
    (c[17] & 7) as u32 + 8
}

/// Bit depth from an `av1C` record.
pub fn av1c_bit_depth(c: &[u8]) -> u32 {
    if c.len() < 4 {
        return 0;
    }
    let high = c[2] & 0x40 != 0;
    let twelve = c[2] & 0x20 != 0;
    match (high, twelve) {
        (true, true) => 12,
        (true, false) => 10,
        _ => 8,
    }
}

pub fn hdr_from_transfer(t: u32) -> &'static str {
    match t {
        16 => "PQ",
        18 => "HLG",
        _ => "",
    }
}
