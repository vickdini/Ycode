//! `printf`-style formatting with Foundation's `%@`, for `+[NSString
//! stringWithFormat:]`, `NSLog`, and friends. On ARM64 Darwin every variadic
//! argument takes one 8-byte stack slot, doubles included, so arguments are
//! read by slot index.

/// The guest-facing parts of a format call.
pub trait FormatArgs {
    /// The raw 8 bytes of variadic slot `index`.
    fn slot(&mut self, index: usize) -> u64;
    /// `-description` of an object, for `%@`.
    fn object(&mut self, object: u64) -> Vec<u8>;
    /// A NUL-terminated C string.
    fn c_string(&mut self, address: u64) -> Option<Vec<u8>>;
}

#[derive(Default)]
struct Spec {
    left: bool,
    zero: bool,
    plus: bool,
    space: bool,
    alternate: bool,
    width: usize,
    precision: Option<usize>,
    /// Bytes of the integer argument: 1 (hh), 2 (h), 4 (none), or 8.
    size: usize,
}

/// Formats `format` with arguments from `args`, starting at slot `first`.
pub fn format(format: &[u8], first: usize, args: &mut dyn FormatArgs) -> Vec<u8> {
    let mut out = Vec::new();
    let mut next = first;
    let mut i = 0;
    while i < format.len() {
        if format[i] != b'%' {
            out.push(format[i]);
            i += 1;
            continue;
        }
        i += 1;
        if format.get(i) == Some(&b'%') {
            out.push(b'%');
            i += 1;
            continue;
        }
        // A positional argument, `%2$@`.
        let mut position = None;
        let digits = format[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && format.get(i + digits) == Some(&b'$') {
            position = std::str::from_utf8(&format[i..i + digits]).ok().and_then(|n| n.parse::<usize>().ok());
            i += digits + 1;
        }
        let mut take = |args: &mut dyn FormatArgs| {
            let slot = match position {
                Some(n) if n > 0 => first + n - 1,
                _ => {
                    next += 1;
                    next - 1
                }
            };
            args.slot(slot)
        };
        let mut spec = Spec { size: 4, ..Spec::default() };
        while let Some(&flag) = format.get(i) {
            match flag {
                b'-' => spec.left = true,
                b'0' => spec.zero = true,
                b'+' => spec.plus = true,
                b' ' => spec.space = true,
                b'#' => spec.alternate = true,
                b'\'' => {}
                _ => break,
            }
            i += 1;
        }
        if format.get(i) == Some(&b'*') {
            let width = take(args) as i32;
            spec.left |= width < 0;
            spec.width = width.unsigned_abs() as usize;
            i += 1;
        } else {
            while let Some(digit) = format.get(i).filter(|b| b.is_ascii_digit()) {
                spec.width = spec.width * 10 + usize::from(digit - b'0');
                i += 1;
            }
        }
        if format.get(i) == Some(&b'.') {
            i += 1;
            if format.get(i) == Some(&b'*') {
                let precision = take(args) as i32;
                spec.precision = (precision >= 0).then_some(precision as usize);
                i += 1;
            } else {
                let mut precision = 0;
                while let Some(digit) = format.get(i).filter(|b| b.is_ascii_digit()) {
                    precision = precision * 10 + usize::from(digit - b'0');
                    i += 1;
                }
                spec.precision = Some(precision);
            }
        }
        while let Some(&length) = format.get(i) {
            match length {
                b'h' => spec.size = if spec.size == 2 { 1 } else { 2 },
                b'l' | b'q' | b'z' | b't' | b'j' | b'L' => spec.size = 8,
                _ => break,
            }
            i += 1;
        }
        let Some(&conversion) = format.get(i) else {
            break;
        };
        i += 1;
        let body: Vec<u8> = match conversion {
            b'@' => {
                let object = take(args);
                let text = if object == 0 { b"(null)".to_vec() } else { args.object(object) };
                truncate(text, spec.precision)
            }
            b's' => {
                let address = take(args);
                let text = if address == 0 {
                    b"(null)".to_vec()
                } else {
                    args.c_string(address).unwrap_or_default()
                };
                truncate(text, spec.precision)
            }
            b'c' => vec![take(args) as u8],
            b'C' => char::from_u32(take(args) as u32).unwrap_or('\u{fffd}').to_string().into_bytes(),
            b'd' | b'i' => {
                let value = sign_extend(take(args), spec.size);
                let sign = if value < 0 {
                    "-"
                } else if spec.plus {
                    "+"
                } else if spec.space {
                    " "
                } else {
                    ""
                };
                integer(sign, value.unsigned_abs().to_string(), &mut spec)
            }
            b'u' | b'o' | b'x' | b'X' | b'p' => {
                let raw = take(args);
                let value = if conversion == b'p' { raw } else { zero_extend(raw, spec.size) };
                let digits = match conversion {
                    b'u' => value.to_string(),
                    b'o' => format!("{value:o}"),
                    b'X' => format!("{value:X}"),
                    _ => format!("{value:x}"),
                };
                let prefix = match conversion {
                    b'p' => "0x",
                    b'x' if spec.alternate && value != 0 => "0x",
                    b'X' if spec.alternate && value != 0 => "0X",
                    b'o' if spec.alternate && !digits.starts_with('0') => "0",
                    _ => "",
                };
                integer(prefix, digits, &mut spec)
            }
            b'f' | b'F' | b'e' | b'E' | b'g' | b'G' | b'a' | b'A' => {
                let value = f64::from_bits(take(args));
                let sign = if value.is_sign_negative() && !(value == 0.0 && !value.is_sign_negative()) {
                    "-"
                } else if spec.plus {
                    "+"
                } else if spec.space {
                    " "
                } else {
                    ""
                };
                let text = float(value.abs(), conversion, spec.precision, spec.alternate);
                if !value.is_finite() {
                    spec.zero = false;
                }
                let mut body = sign.as_bytes().to_vec();
                if spec.zero && !spec.left {
                    let pad = spec.width.saturating_sub(sign.len() + text.len());
                    body.extend(std::iter::repeat_n(b'0', pad));
                }
                body.extend_from_slice(text.as_bytes());
                body
            }
            _ => Vec::new(),
        };
        pad(&mut out, body, &spec);
    }
    out
}

fn truncate(mut text: Vec<u8>, precision: Option<usize>) -> Vec<u8> {
    if let Some(precision) = precision {
        text.truncate(precision);
    }
    text
}

fn sign_extend(value: u64, size: usize) -> i64 {
    match size {
        1 => value as i8 as i64,
        2 => value as i16 as i64,
        4 => value as i32 as i64,
        _ => value as i64,
    }
}

fn zero_extend(value: u64, size: usize) -> u64 {
    match size {
        1 => value & 0xff,
        2 => value & 0xffff,
        4 => value & 0xffff_ffff,
        _ => value,
    }
}

/// An integer with its sign or prefix, minimum digits, and zero padding.
fn integer(prefix: &str, mut digits: String, spec: &mut Spec) -> Vec<u8> {
    if let Some(precision) = spec.precision {
        if precision == 0 && digits == "0" {
            digits.clear();
        }
        if digits.len() < precision {
            digits = "0".repeat(precision - digits.len()) + &digits;
        }
        // A precision turns off zero padding for integers.
        spec.zero = false;
    }
    let mut body = prefix.as_bytes().to_vec();
    if spec.zero && !spec.left {
        body.extend(std::iter::repeat_n(b'0', spec.width.saturating_sub(prefix.len() + digits.len())));
    }
    body.extend_from_slice(digits.as_bytes());
    body
}

fn pad(out: &mut Vec<u8>, body: Vec<u8>, spec: &Spec) {
    // Width counts characters for text, as Foundation does.
    let length = String::from_utf8(body.clone()).map_or(body.len(), |text| text.chars().count());
    let fill = spec.width.saturating_sub(length);
    if !spec.left {
        out.extend(std::iter::repeat_n(b' ', fill));
    }
    out.extend_from_slice(&body);
    if spec.left {
        out.extend(std::iter::repeat_n(b' ', fill));
    }
}

/// A non-negative double in C's `%f`, `%e`, `%g`, or `%a` notation.
fn float(value: f64, conversion: u8, precision: Option<usize>, alternate: bool) -> String {
    let upper = conversion.is_ascii_uppercase();
    let text = if value.is_nan() {
        "nan".to_owned()
    } else if value.is_infinite() {
        "inf".to_owned()
    } else {
        match conversion.to_ascii_lowercase() {
            b'f' => {
                let text = format!("{value:.*}", precision.unwrap_or(6));
                if alternate && !text.contains('.') { text + "." } else { text }
            }
            b'e' => exponent(value, precision.unwrap_or(6), alternate),
            b'a' => hex_float(value),
            _ => {
                let precision = precision.unwrap_or(6).max(1);
                let rounded = exponent(value, precision - 1, false);
                let power: i32 = rounded.rsplit('e').next().and_then(|e| e.parse().ok()).unwrap_or(0);
                let text = if power < -4 || power >= precision as i32 {
                    exponent(value, precision - 1, alternate)
                } else {
                    format!("{value:.*}", (precision as i32 - 1 - power) as usize)
                };
                if alternate { text } else { strip_zeros(&text) }
            }
        }
    };
    if upper { text.to_ascii_uppercase() } else { text }
}

/// `%e`: one digit, the fraction, and a signed exponent of at least two digits.
fn exponent(value: f64, precision: usize, alternate: bool) -> String {
    let text = format!("{value:.precision$e}");
    let (mantissa, power) = text.split_once('e').unwrap_or((&text, "0"));
    let power: i32 = power.parse().unwrap_or(0);
    let point = if alternate && precision == 0 { "." } else { "" };
    format!("{mantissa}{point}e{}{:02}", if power < 0 { '-' } else { '+' }, power.unsigned_abs())
}

fn strip_zeros(text: &str) -> String {
    let (mantissa, power) = match text.split_once('e') {
        Some((mantissa, power)) => (mantissa, format!("e{power}")),
        None => (text, String::new()),
    };
    let mantissa = if mantissa.contains('.') {
        mantissa.trim_end_matches('0').trim_end_matches('.')
    } else {
        mantissa
    };
    format!("{mantissa}{power}")
}

fn hex_float(value: f64) -> String {
    if value == 0.0 {
        return "0x0p+0".to_owned();
    }
    let bits = value.to_bits();
    let raw_exponent = ((bits >> 52) & 0x7ff) as i32;
    let mut mantissa = bits & ((1 << 52) - 1);
    let (lead, power) = if raw_exponent == 0 { (0, -1022) } else { (1, raw_exponent - 1023) };
    let mut digits = String::new();
    while mantissa != 0 {
        digits.push(char::from_digit(((mantissa >> 48) & 0xf) as u32, 16).unwrap());
        mantissa = (mantissa << 4) & ((1 << 52) - 1);
    }
    let point = if digits.is_empty() { "" } else { "." };
    format!("0x{lead}{point}{digits}p{}{}", if power < 0 { '-' } else { '+' }, power.unsigned_abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Args(Vec<u64>);

    impl FormatArgs for Args {
        fn slot(&mut self, index: usize) -> u64 {
            self.0.get(index).copied().unwrap_or(0)
        }
        fn object(&mut self, object: u64) -> Vec<u8> {
            format!("<obj {object}>").into_bytes()
        }
        fn c_string(&mut self, address: u64) -> Option<Vec<u8>> {
            (address == 1).then(|| b"text".to_vec())
        }
    }

    fn run(format_text: &str, args: &[u64]) -> String {
        String::from_utf8(format(format_text.as_bytes(), 0, &mut Args(args.to_vec()))).unwrap()
    }

    #[test]
    fn formats_like_foundation() {
        assert_eq!(run("Unknown error (%d: %s) rs", &[19, 1]), "Unknown error (19: text) rs");
        assert_eq!(run("%@ and %@", &[5, 0]), "<obj 5> and (null)");
        assert_eq!(run("[%5d|%-5d|%05d|%+d]", &[42, 42, 42, 7]), "[   42|42   |00042|+7]");
        assert_eq!(run("%d %u %ld", &[u64::MAX, 0xffff_ffff, u64::MAX]), "-1 4294967295 -1");
        assert_eq!(run("%x %X %#x %08lx %p", &[255, 255, 255, 0xbeef, 0x10]), "ff FF 0xff 0000beef 0x10");
        assert_eq!(run("%hhd %hu", &[0x1ff, 0x1_0001]), "-1 1");
        assert_eq!(run("%.3d|%.0d|%c", &[7, 0, 65]), "007||A");
        assert_eq!(run("%2$@ %1$@", &[1, 2]), "<obj 2> <obj 1>");
        assert_eq!(run("%*d|%.*s", &[4, 9, 2, 1]), "   9|te");
        assert_eq!(run("%%%s", &[0]), "%(null)");
    }

    #[test]
    fn formats_doubles_like_c() {
        let f = |value: f64| value.to_bits();
        assert_eq!(run("%f %.2f %8.3f %-8.1f|", &[f(1.5), f(2.345), f(-4.56789), f(2.0)]), "1.500000 2.35   -4.568 2.0     |");
        assert_eq!(run("%e %.2E", &[f(12345.678), f(0.000123)]), "1.234568e+04 1.23E-04");
        assert_eq!(run("%g %g %g %g", &[f(100000.0), f(1000000.0), f(0.0001), f(0.5)]), "100000 1e+06 0.0001 0.5");
        assert_eq!(run("%g %.3g %G", &[f(7.0), f(4.56789), f(1e-10)]), "7 4.57 1E-10");
        assert_eq!(run("%f %f %010.2f", &[f(f64::INFINITY), f(f64::NAN), f(-1.5)]), "inf nan -000001.50");
        assert_eq!(run("%a %a", &[f(1.0), f(0.5)]), "0x1p+0 0x1p-1");
    }
}
