//! Minimal zero-dependency RFC 8259 UTF-8 JSON serializer for FFI state snapshots.

use std::fmt::Write as _;

/// Writes a JSON-escaped string (with surrounding quotes) into `out` per RFC 8259.
pub(crate) fn push_escaped_str(out: &mut String, s: &str) {
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            0x08 => "\\b",
            0x0C => "\\f",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0x00..=0x1F => {
                if start < i {
                    out.push_str(&s[start..i]);
                }
                let _ = write!(out, "\\u{b:04x}");
                start = i + 1;
                continue;
            }
            _ => continue,
        };
        if start < i {
            out.push_str(&s[start..i]);
        }
        out.push_str(esc);
        start = i + 1;
    }
    if start < bytes.len() {
        out.push_str(&s[start..]);
    }
    out.push('"');
}

/// Streaming JSON builder tracking comma state per nested object/array scope.
pub(crate) struct JsonWriter {
    buf: String,
}

impl JsonWriter {
    pub(crate) fn new() -> Self {
        Self { buf: String::with_capacity(1024) }
    }

    pub(crate) fn into_string(self) -> String {
        self.buf
    }

    pub(crate) fn obj(&mut self, f: impl FnOnce(&mut ObjWriter<'_>)) {
        self.buf.push('{');
        let mut w = ObjWriter { buf: &mut self.buf, first: true };
        f(&mut w);
        self.buf.push('}');
    }

    pub(crate) fn arr(&mut self, f: impl FnOnce(&mut ArrWriter<'_>)) {
        self.buf.push('[');
        let mut w = ArrWriter { buf: &mut self.buf, first: true };
        f(&mut w);
        self.buf.push(']');
    }
}

pub(crate) struct ObjWriter<'a> {
    buf: &'a mut String,
    first: bool,
}

impl ObjWriter<'_> {
    fn write_key(&mut self, key: &str) {
        if !self.first {
            self.buf.push(',');
        }
        self.first = false;
        push_escaped_str(self.buf, key);
        self.buf.push(':');
    }

    pub(crate) fn kv_str(&mut self, key: &str, val: &str) {
        self.write_key(key);
        push_escaped_str(self.buf, val);
    }

    pub(crate) fn kv_opt_str(&mut self, key: &str, val: Option<&str>) {
        self.write_key(key);
        match val {
            Some(s) => push_escaped_str(self.buf, s),
            None => self.buf.push_str("null"),
        }
    }

    pub(crate) fn kv_bool(&mut self, key: &str, val: bool) {
        self.write_key(key);
        self.buf.push_str(if val { "true" } else { "false" });
    }

    pub(crate) fn kv_u32(&mut self, key: &str, val: u32) {
        self.write_key(key);
        let _ = write!(self.buf, "{val}");
    }

    pub(crate) fn kv_u64(&mut self, key: &str, val: u64) {
        self.write_key(key);
        let _ = write!(self.buf, "{val}");
    }

    pub(crate) fn kv_u8(&mut self, key: &str, val: u8) {
        self.write_key(key);
        let _ = write!(self.buf, "{val}");
    }

    pub(crate) fn kv_null(&mut self, key: &str) {
        self.write_key(key);
        self.buf.push_str("null");
    }

    pub(crate) fn kv_obj(&mut self, key: &str, f: impl FnOnce(&mut ObjWriter<'_>)) {
        self.write_key(key);
        self.buf.push('{');
        let mut w = ObjWriter { buf: self.buf, first: true };
        f(&mut w);
        self.buf.push('}');
    }

    pub(crate) fn kv_arr(&mut self, key: &str, f: impl FnOnce(&mut ArrWriter<'_>)) {
        self.write_key(key);
        self.buf.push('[');
        let mut w = ArrWriter { buf: self.buf, first: true };
        f(&mut w);
        self.buf.push(']');
    }
}

pub(crate) struct ArrWriter<'a> {
    buf: &'a mut String,
    first: bool,
}

impl ArrWriter<'_> {
    fn write_sep(&mut self) {
        if !self.first {
            self.buf.push(',');
        }
        self.first = false;
    }

    pub(crate) fn elem_str(&mut self, val: &str) {
        self.write_sep();
        push_escaped_str(self.buf, val);
    }

    pub(crate) fn elem_u16(&mut self, val: u16) {
        self.write_sep();
        let _ = write!(self.buf, "{val}");
    }

    pub(crate) fn elem_obj(&mut self, f: impl FnOnce(&mut ObjWriter<'_>)) {
        self.write_sep();
        self.buf.push('{');
        let mut w = ObjWriter { buf: self.buf, first: true };
        f(&mut w);
        self.buf.push('}');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_rfc8259_control_chars_quotes_backslashes_and_utf8() {
        let mut out = String::new();
        push_escaped_str(&mut out, "a\"b\\c\x08\x0c\n\r\t\x00\x1f善解輸入法");
        assert_eq!(out, r#""a\"b\\c\b\f\n\r\t\u0000\u001f善解輸入法""#);
    }

    #[test]
    fn builds_nested_objects_and_arrays_cleanly() {
        let mut j = JsonWriter::new();
        j.obj(|o| {
            o.kv_str("name", "善解");
            o.kv_bool("ok", true);
            o.kv_u32("mask", 0x0060_99FF);
            o.kv_u64("gen", 42);
            o.kv_u8("mode", 1);
            o.kv_opt_str("missing", None);
            o.kv_opt_str("present", Some("2026-10-22"));
            o.kv_null("ver");
            o.kv_arr("nums", |a| {
                a.elem_u16(1);
                a.elem_u16(2);
                a.elem_u16(3);
            });
            o.kv_arr("objs", |a| {
                a.elem_obj(|sub| {
                    sub.kv_str("k", "v\\1");
                });
            });
            o.kv_obj("empty", |_| {});
        });
        assert_eq!(
            j.into_string(),
            r#"{"name":"善解","ok":true,"mask":6330879,"gen":42,"mode":1,"missing":null,"present":"2026-10-22","ver":null,"nums":[1,2,3],"objs":[{"k":"v\\1"}],"empty":{}}"#
        );
    }

    #[test]
    fn builds_top_level_array() {
        let mut j = JsonWriter::new();
        j.arr(|a| {
            a.elem_str("notepad.exe");
            a.elem_str("code.exe");
        });
        assert_eq!(j.into_string(), r#"["notepad.exe","code.exe"]"#);
    }
}
