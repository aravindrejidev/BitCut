//! Timestamp parsing / formatting and output-file naming.

/// Parses `90`, `90.5`, `1:30`, `01:02:03`, `01:02:03.456`, `1:02:03,456` into milliseconds.
pub fn parse_ms(s: &str) -> Option<u64> {
    let s = s.trim().replace(',', ".");
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let (secs_part, higher) = parts.split_last()?;
    let mut total: u64 = 0;
    for p in higher {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        total = total.checked_mul(60)?.checked_add(p.parse::<u64>().ok()?)?;
    }
    // last component: seconds with optional fraction
    let (whole, frac) = match secs_part.split_once('.') {
        Some((w, f)) => (w, f),
        None => (*secs_part, ""),
    };
    if whole.is_empty() && frac.is_empty() {
        return None;
    }
    if !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let w: u64 = if whole.is_empty() { 0 } else { whole.parse().ok()? };
    total = total.checked_mul(60)?.checked_add(w)?;
    let mut ms = total.checked_mul(1000)?;
    if !frac.is_empty() {
        let mut f: String = frac.chars().take(3).collect();
        while f.len() < 3 {
            f.push('0');
        }
        ms = ms.checked_add(f.parse::<u64>().ok()?)?;
    }
    Some(ms)
}

/// `HH:MM:SS.mmm`
pub fn format_ms(ms: u64) -> String {
    let h = ms / 3_600_000;
    let m = (ms / 60_000) % 60;
    let s = (ms / 1000) % 60;
    let r = ms % 1000;
    format!("{h:02}:{m:02}:{s:02}.{r:03}")
}

/// Safe, readable name for an exported clip: `Movie_00h12m03s250_to_00h14m10s000.mkv`
pub fn clip_name(source_name: &str, start_ms: u64, end_ms: u64, ext: &str) -> String {
    let stem = match source_name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.len() <= 5 => s,
        _ => source_name,
    };
    let mut clean: String = stem
        .chars()
        .map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    clean = clean.trim().trim_matches('.').to_string();
    if clean.is_empty() {
        clean = "clip".into();
    }
    if clean.chars().count() > 80 {
        clean = clean.chars().take(80).collect();
    }
    let t = |ms: u64| {
        format!("{:02}h{:02}m{:02}s{:03}", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, ms % 1000)
    };
    format!("{clean}_{}_to_{}.{ext}", t(start_ms), t(end_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        assert_eq!(parse_ms("90"), Some(90_000));
        assert_eq!(parse_ms("90.5"), Some(90_500));
        assert_eq!(parse_ms("1:30"), Some(90_000));
        assert_eq!(parse_ms("01:02:03"), Some(3_723_000));
        assert_eq!(parse_ms("01:02:03.456"), Some(3_723_456));
        assert_eq!(parse_ms("1:02:03,4"), Some(3_723_400));
        assert_eq!(parse_ms("0:0:0.0019"), Some(1));
        assert_eq!(parse_ms(""), None);
        assert_eq!(parse_ms("a:b"), None);
        assert_eq!(parse_ms("1:2:3:4"), None);
        assert_eq!(parse_ms("-5"), None);
    }

    #[test]
    fn formats() {
        assert_eq!(format_ms(3_723_456), "01:02:03.456");
        assert_eq!(format_ms(0), "00:00:00.000");
    }

    #[test]
    fn names() {
        assert_eq!(clip_name("My Movie.2160p.mkv", 1_000, 62_500, "mkv"), "My Movie.2160p_00h00m01s000_to_00h01m02s500.mkv");
        assert!(!clip_name("a/b:c.mkv", 0, 1, "mkv").contains('/'));
    }
}
