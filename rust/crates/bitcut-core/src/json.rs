//! Tiny JSON writer. The JNI boundary speaks JSON strings, so we avoid pulling in serde.

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

pub struct Obj {
    s: String,
    n: usize,
}

impl Default for Obj {
    fn default() -> Self {
        Self::new()
    }
}

impl Obj {
    pub fn new() -> Self {
        Obj { s: String::from("{"), n: 0 }
    }
    fn key(&mut self, k: &str) {
        if self.n > 0 {
            self.s.push(',');
        }
        self.n += 1;
        self.s.push('"');
        self.s.push_str(k);
        self.s.push_str("\":");
    }
    pub fn str(mut self, k: &str, v: &str) -> Self {
        self.key(k);
        self.s.push('"');
        self.s.push_str(&esc(v));
        self.s.push('"');
        self
    }
    pub fn int(mut self, k: &str, v: i64) -> Self {
        self.key(k);
        self.s.push_str(&v.to_string());
        self
    }
    pub fn uint(mut self, k: &str, v: u64) -> Self {
        self.key(k);
        self.s.push_str(&v.to_string());
        self
    }
    pub fn float(mut self, k: &str, v: f64) -> Self {
        self.key(k);
        if v.is_finite() {
            self.s.push_str(&format!("{v:.3}"));
        } else {
            self.s.push_str("null");
        }
        self
    }
    pub fn bool(mut self, k: &str, v: bool) -> Self {
        self.key(k);
        self.s.push_str(if v { "true" } else { "false" });
        self
    }
    /// Inserts already-serialised JSON.
    pub fn raw(mut self, k: &str, v: &str) -> Self {
        self.key(k);
        self.s.push_str(v);
        self
    }
    pub fn end(mut self) -> String {
        self.s.push('}');
        self.s
    }
}

pub fn arr(items: &[String]) -> String {
    format!("[{}]", items.join(","))
}

pub fn error(code: &str, msg: &str) -> String {
    Obj::new().bool("ok", false).str("code", code).str("error", msg).end()
}
