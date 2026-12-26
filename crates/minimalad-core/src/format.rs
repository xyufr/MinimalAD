//! .NET style `{0:0.0}` templates, so the translations of the C# version work unchanged,
//! plus the size and speed formats every page shares.

use std::fmt::Write;

/// One value for [`crate::i18n::tf`].
#[derive(Clone, Debug)]
pub enum Arg<'a> {
    Text(std::borrow::Cow<'a, str>),
    Int(i64),
    Float(f64),
}

impl<'a> From<&'a str> for Arg<'a> {
    fn from(v: &'a str) -> Self {
        Arg::Text(v.into())
    }
}
impl<'a> From<&'a String> for Arg<'a> {
    fn from(v: &'a String) -> Self {
        Arg::Text(v.as_str().into())
    }
}
impl From<String> for Arg<'_> {
    fn from(v: String) -> Self {
        Arg::Text(v.into())
    }
}
macro_rules! int_args { ($($t:ty),*) => { $(impl From<$t> for Arg<'_> { fn from(v: $t) -> Self { Arg::Int(v as i64) } })* } }
int_args!(i32, i64, u32, u64, usize, u16);
impl From<f64> for Arg<'_> {
    fn from(v: f64) -> Self {
        Arg::Float(v)
    }
}
impl From<f32> for Arg<'_> {
    fn from(v: f32) -> Self {
        Arg::Float(f64::from(v))
    }
}

/// Separators of the current UI language.
#[derive(Clone, Copy, Debug)]
pub struct NumberStyle {
    pub group: &'static str,
    pub decimal: &'static str,
}

pub const INVARIANT: NumberStyle = NumberStyle { group: ",", decimal: "." };

/// Fills `{index}` and `{index:format}`. A broken template is returned as it is, never a panic.
pub fn fill(template: &str, args: &[Arg<'_>], style: NumberStyle) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        let Some(end) = tail.find('}').filter(|_| tail.starts_with('{')) else {
            out.push_str(&tail[..1]);
            rest = &tail[1..];
            continue;
        };
        let inner = &tail[1..end];
        let (index, spec) = inner.split_once(':').unwrap_or((inner, ""));
        match index.trim().parse::<usize>().ok().and_then(|i| args.get(i)) {
            Some(arg) => push_arg(&mut out, arg, spec, style),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

fn push_arg(out: &mut String, arg: &Arg<'_>, spec: &str, style: NumberStyle) {
    match arg {
        Arg::Text(text) => out.push_str(text),
        Arg::Int(value) if spec.is_empty() => {
            let _ = write!(out, "{value}");
        }
        Arg::Int(value) => push_number(out, *value as f64, spec, style),
        Arg::Float(value) => push_number(out, *value, spec, style),
    }
}

fn push_number(out: &mut String, value: f64, spec: &str, style: NumberStyle) {
    if spec.is_empty() {
        out.push_str(&value.to_string().replace('.', style.decimal));
        return;
    }
    if let Some(digits) = spec.strip_prefix(['N', 'n', 'F', 'f']) {
        let decimals = digits.parse().unwrap_or(2);
        push_fixed(out, value, decimals, decimals, spec.starts_with(['N', 'n']), style);
        return;
    }
    let (whole, fraction) = spec.split_once('.').unwrap_or((spec, ""));
    let required = fraction.bytes().filter(|b| *b == b'0').count();
    push_fixed(out, value, fraction.len(), required, whole.contains(','), style);
}

fn push_fixed(out: &mut String, value: f64, decimals: usize, required: usize, group: bool, style: NumberStyle) {
    // .NET rounds custom numeric formats half away from zero; Rust rounds the exact binary value.
    let scale = 10f64.powi(decimals as i32);
    let scaled = (value.abs() * scale + 1e-9).round() / scale;
    let digits = format!("{:.*}", decimals, if scaled.is_finite() { scaled } else { value.abs() });
    let (whole, fraction) = digits.split_once('.').unwrap_or((&digits, ""));
    if value < 0.0 && digits.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        out.push('-');
    }
    if group {
        for (i, digit) in whole.char_indices() {
            if i > 0 && (whole.len() - i) % 3 == 0 {
                out.push_str(style.group);
            }
            out.push(digit);
        }
    } else {
        out.push_str(whole);
    }
    let mut kept = fraction.len();
    while kept > required && fraction.as_bytes()[kept - 1] == b'0' {
        kept -= 1;
    }
    if kept > 0 {
        out.push_str(style.decimal);
        out.push_str(&fraction[..kept]);
    }
}

const KB: f64 = 1024.0;
const MB: f64 = KB * 1024.0;
const GB: f64 = MB * 1024.0;

/// `12.3MB/s`, as the C# version shows speeds in the panel.
pub fn speed(bytes_per_second: f64) -> String {
    match bytes_per_second {
        v if v < 0.0 => "N/A".into(),
        v if v >= GB => format!("{:.1}GB/s", v / GB),
        v if v >= MB => format!("{:.1}MB/s", v / MB),
        v if v >= KB => format!("{:.0}KB/s", v / KB),
        v => format!("{v:.0}B/s"),
    }
}

/// `12.3M`, the short form on the taskbar.
pub fn speed_compact(bytes_per_second: f64) -> String {
    match bytes_per_second {
        v if v < 0.0 => "N/A".into(),
        v if v >= GB => format!("{:.1}G", v / GB),
        v if v >= MB => format!("{:.1}M", v / MB),
        v if v >= KB => format!("{:.0}K", v / KB),
        v => format!("{v:.0}B"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(template: &str, args: &[Arg<'_>]) -> String {
        fill(template, args, INVARIANT)
    }

    #[test]
    fn matches_dotnet_formats() {
        assert_eq!(f("{0:0.0}|{0:0}|{0:0.00}", &[1234.567.into()]), "1234.6|1235|1234.57");
        assert_eq!(f("{0:N0} files", &[1234567i64.into()]), "1,234,567 files");
        assert_eq!(f("{0:0.#} {1:0.#}", &[11.0.into(), 11.25.into()]), "11 11.3");
        assert_eq!(f("{1} {0}", &["a".into(), "b".into()]), "b a");
        assert_eq!(f("{{x}} {5} {", &["a".into()]), "{x} {5} {");
        assert_eq!(f("{0:0}", &[(-0.2).into()]), "0");
    }

    #[test]
    fn formats_speeds() {
        assert_eq!(speed(-1.0), "N/A");
        assert_eq!(speed(512.0), "512B/s");
        assert_eq!(speed(5.0 * MB), "5.0MB/s");
        assert_eq!(speed_compact(2048.0), "2K");
    }
}
