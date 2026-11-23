//! JavaScript semantics the Electron build relied on implicitly (`\s`, `trim()`, `toFixed`,
//! `Math.round`, UTF-16 lengths). Keys derived from text are join keys across devices, so they
//! must come out byte-identical to the TypeScript (and the Android port in `android/core`).

/// JS `\s` and the set `String.prototype.trim` strips (WhiteSpace + LineTerminator).
pub fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `String.prototype.trim`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `s.replace(/\s+/g, ' ')`.
pub fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_run = false;
    for c in s.chars() {
        if is_space(c) {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

/// Length in UTF-16 code units (JS `string.length`).
pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// `Math.round`: nearest integer, ties toward +Infinity.
pub fn round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    (x + 0.5).floor()
}

/// `Math.round(x)` as an integer (NaN and infinities become 0).
pub fn round_i64(x: f64) -> i64 {
    let r = round(x);
    if r.is_finite() { r as i64 } else { 0 }
}

/// `Number.prototype.toFixed(digits)`. JS rounds the exact binary value half-up, which Rust's
/// formatter (round-half-even on the exact value) matches except on exact ties; ties are
/// re-rounded away from zero here so "+1.005" style edge cases agree.
pub fn to_fixed(x: f64, digits: usize) -> String {
    let s = format!("{x:.digits$}");
    // Detect an exact decimal tie (only possible when the binary value is exactly representable).
    let scale = 10f64.powi(digits as i32);
    let scaled = x * scale;
    if scaled.is_finite() && (scaled - scaled.trunc()).abs() == 0.5 && scaled.abs() < 1e15 {
        let up = (scaled.abs().trunc() + 1.0) * scaled.signum() / scale;
        return format!("{up:.digits$}");
    }
    if s == "-0" || s.starts_with("-0.") && s[1..].chars().all(|c| c == '0' || c == '.') {
        // JS prints (-0.0001).toFixed(2) as "-0.00" too; keep Rust's sign handling identical.
        return s;
    }
    s
}

/// `Number.prototype.toString()` (and `JSON.stringify` for numbers): shortest round-trip digits
/// laid out with JavaScript's rules (plain decimals up to 1e21, `1e+21` / `1e-7` beyond).
pub fn number_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if x == 0.0 {
        return "0".into();
    }
    if x < 0.0 {
        return format!("-{}", number_to_string(-x));
    }
    // `{:e}` gives the shortest round-trip digits: "1.2345e20".
    let sci = format!("{x:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let k = digits.len() as i32;
    let n = exp.parse::<i32>().unwrap_or(0) + 1;
    if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let sign = if e >= 0 { "+" } else { "-" };
        if k == 1 { format!("{digits}e{sign}{}", e.abs()) } else { format!("{}.{}e{sign}{}", &digits[..1], &digits[1..], e.abs()) }
    }
}

/// A serde_json formatter that prints floats the way `JSON.stringify` does, so JSON files written
/// here match the Electron build and the phone byte for byte.
pub struct JsFormatter<F> {
    inner: F,
}

impl<F> JsFormatter<F> {
    pub fn new(inner: F) -> Self {
        Self { inner }
    }
}

macro_rules! delegate_fmt {
    ($($name:ident($($arg:ident: $ty:ty),*);)*) => {
        $(fn $name<W: ?Sized + std::io::Write>(&mut self, w: &mut W $(, $arg: $ty)*) -> std::io::Result<()> {
            self.inner.$name(w $(, $arg)*)
        })*
    };
}

impl<F: serde_json::ser::Formatter> serde_json::ser::Formatter for JsFormatter<F> {
    fn write_f64<W: ?Sized + std::io::Write>(&mut self, w: &mut W, value: f64) -> std::io::Result<()> {
        // JSON.stringify writes non-finite numbers as null.
        let s = if value.is_finite() { number_to_string(value) } else { "null".into() };
        w.write_all(s.as_bytes())
    }

    fn write_f32<W: ?Sized + std::io::Write>(&mut self, w: &mut W, value: f32) -> std::io::Result<()> {
        self.write_f64(w, f64::from(value))
    }

    delegate_fmt! {
        begin_array();
        end_array();
        begin_array_value(first: bool);
        end_array_value();
        begin_object();
        end_object();
        begin_object_key(first: bool);
        end_object_key();
        begin_object_value();
        end_object_value();
    }
}

/// `JSON.parse` for text that may contain lone surrogate escapes (valid in JavaScript, not in Rust
/// strings): those become U+FFFD instead of failing the whole document.
pub fn parse_json_lenient(text: &str) -> Option<serde_json::Value> {
    match serde_json::from_str(text) {
        Ok(v) => Some(v),
        Err(_) => serde_json::from_str(&crate::sync::device_log::replace_lone_surrogates_impl(text)).ok(),
    }
}

/// `JSON.stringify(value)`.
pub fn json_stringify<T: serde::Serialize + ?Sized>(value: &T) -> String {
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, JsFormatter::new(serde_json::ser::CompactFormatter));
    if value.serialize(&mut ser).is_err() {
        return "null".into();
    }
    String::from_utf8(buf).unwrap_or_default()
}

/// `JSON.stringify(value, null, indent)`.
pub fn json_stringify_pretty<T: serde::Serialize + ?Sized>(value: &T, indent: &[u8]) -> String {
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, JsFormatter::new(serde_json::ser::PrettyFormatter::with_indent(indent)));
    if value.serialize(&mut ser).is_err() {
        return "null".into();
    }
    String::from_utf8(buf).unwrap_or_default()
}

/// `Number(s)` for the strings tags carry (decimal, optional sign/exponent, surrounding spaces).
/// Returns NaN for anything else, like JS.
pub fn to_number(s: &str) -> f64 {
    let t = trim(s);
    if t.is_empty() {
        return 0.0;
    }
    match t {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let bytes = t.as_bytes();
    if bytes.len() > 2 && bytes[0] == b'0' {
        let radix = match bytes[1] {
            b'x' | b'X' => 16,
            b'o' | b'O' => 8,
            b'b' | b'B' => 2,
            _ => 0,
        };
        if radix != 0 {
            return u64::from_str_radix(&t[2..], radix).map(|v| v as f64).unwrap_or(f64::NAN);
        }
    }
    let valid = t.chars().all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'));
    if !valid || t.contains("inf") {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// `parseFloat(s)`: the longest numeric prefix after leading whitespace, NaN if none.
pub fn parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(is_space);
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    if t[i..].starts_with("Infinity") {
        return if b.first() == Some(&b'-') { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    let digits_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    let mantissa_end = i;
    if mantissa_end == digits_start || &t[digits_start..mantissa_end] == "." {
        return f64::NAN;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let exp_digits = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_digits {
            i = j;
        }
    }
    t[..i].parse::<f64>().unwrap_or(f64::NAN)
}

/// `parseInt(s, 10)`: optional sign and leading digits after whitespace.
pub fn parse_int(s: &str) -> Option<i64> {
    let t = s.trim_start_matches(is_space);
    let (neg, rest) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let v: i64 = digits.parse().ok()?;
    Some(if neg { -v } else { v })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_and_round() {
        assert_eq!(to_fixed(-6.5, 2), "-6.50");
        assert_eq!(to_fixed(0.123456789, 6), "0.123457");
        assert_eq!(to_fixed(1.0, 6), "1.000000");
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(parse_float("-7.20 dB"), -7.2);
        assert_eq!(parse_float("+3.1 dB"), 3.1);
        assert!(parse_float("dB").is_nan());
        assert_eq!(to_number(" 12 "), 12.0);
        assert!(to_number("12a").is_nan());
        assert_eq!(parse_int("07/12"), Some(7));
    }
}
