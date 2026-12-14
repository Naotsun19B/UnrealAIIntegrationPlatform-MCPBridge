//! Rendering of values taken from an unverified peer, for log lines and messages.
//!
//! The peer may be any process holding the port, so what it sends back is neither trusted
//! nor bounded. Strings have their control characters (line breaks included) escaped so the
//! peer cannot forge additional log lines, and are cut so it cannot flood the log either.
//! The output follows the Python bridge's `repr`-based rendering.

use serde_json::Value;

/// Upper bound on how many characters of a value end up in a single log line.
const UNTRUSTED_TEXT_MAX_CHARACTERS: usize = 200;

/// Largest code point that a `\xNN` escape can stand for.
const MAX_ONE_BYTE_ESCAPE_CODE: u32 = 0xff;

/// Largest code point that a `\uNNNN` escape can stand for.
const MAX_TWO_BYTE_ESCAPE_CODE: u32 = 0xffff;

/// Smallest decimal point position that Python's `repr(float)` still writes in positional
/// notation; at or below it the exponent form is used.
const PYTHON_REPR_POSITIONAL_MIN_DECIMAL_POINT: i32 = -4;

/// Largest decimal point position that Python's `repr(float)` still writes in positional
/// notation; above it the exponent form is used.
const PYTHON_REPR_POSITIONAL_MAX_DECIMAL_POINT: i32 = 16;

/// Marker appended to a value that had to be cut short.
const UNTRUSTED_TEXT_TRUNCATION_MARKER: &str = "...<truncated>";

/// Render a JSON value taken from an unverified peer's response. `None` stands for a key
/// that was not there at all, which differs from a field that is present with a null value.
///
/// Never panics, whatever the value is.
pub(crate) fn describe_untrusted(value: Option<&Value>) -> String {
    match value {
        None => "<missing>".to_owned(),
        Some(Value::Null) => "<null>".to_owned(),
        Some(Value::Bool(flag)) => if *flag { "true" } else { "false" }.to_owned(),
        Some(Value::Number(number)) => {
            if number.is_i64() || number.is_u64() {
                limit_and_escape(&number.to_string())
            } else {
                limit_and_escape(&python_float_repr(number.as_f64().unwrap_or(f64::NAN)))
            }
        }
        Some(Value::String(text)) => describe_untrusted_text(text),
        Some(Value::Array(_)) => "<not a string: list>".to_owned(),
        Some(Value::Object(_)) => "<not a string: dict>".to_owned(),
    }
}

/// Render a string taken from an unverified peer for a log line.
pub(crate) fn describe_untrusted_text(text: &str) -> String {
    limit_and_escape(text)
}

/// Cut before escaping so an enormous value is never escaped in full, and again afterwards
/// because escaping can make the head longer than the cap.
fn limit_and_escape(text: &str) -> String {
    let head: String = text.chars().take(UNTRUSTED_TEXT_MAX_CHARACTERS).collect();
    let is_truncated = text.chars().nth(UNTRUSTED_TEXT_MAX_CHARACTERS).is_some();
    let escaped = escape_like_python_repr(&head);
    if is_truncated || escaped.chars().count() > UNTRUSTED_TEXT_MAX_CHARACTERS {
        let cut: String = escaped
            .chars()
            .take(UNTRUSTED_TEXT_MAX_CHARACTERS)
            .collect();
        return format!("{cut}{UNTRUSTED_TEXT_TRUNCATION_MARKER}");
    }
    escaped
}

/// What Python's `repr(text)[1:-1]` produces.
fn escape_like_python_repr(text: &str) -> String {
    // Python picks double quotes when the text has a single quote and no double quote.
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '\t' => escaped.push_str("\\t"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            other if other == quote => {
                escaped.push('\\');
                escaped.push(other);
            }
            other if is_printable(other) => escaped.push(other),
            other => push_hex_escape(&mut escaped, other),
        }
    }
    escaped
}

/// Append the Python `repr` escape for a character that is not printable.
fn push_hex_escape(target: &mut String, character: char) {
    let code = character as u32;
    if code <= MAX_ONE_BYTE_ESCAPE_CODE {
        target.push_str(&format!("\\x{code:02x}"));
    } else if code <= MAX_TWO_BYTE_ESCAPE_CODE {
        target.push_str(&format!("\\u{code:04x}"));
    } else {
        target.push_str(&format!("\\U{code:08x}"));
    }
}

/// Approximation of Python's `str.isprintable` for one character.
///
/// Controls, format characters, separators (other than the ASCII space), private use and
/// noncharacters are not printable. Unassigned code points are treated as printable, since
/// the standard library carries no category table; the difference only changes how such a
/// character is escaped, never whether it is escaped safely.
fn is_printable(character: char) -> bool {
    let code = character as u32;
    if character == ' ' {
        return true;
    }

    if character.is_control() || is_python_separator(character) {
        return false;
    }
    let is_format = matches!(
        code,
        0xad | 0x600..=0x605
            | 0x61c
            | 0x6dd
            | 0x70f
            | 0x890..=0x891
            | 0x8e2
            | 0x180e
            | 0x200b..=0x200f
            | 0x202a..=0x202e
            | 0x2060..=0x2064
            | 0x2066..=0x206f
            | 0xfeff
            | 0xfff9..=0xfffb
            | 0x110bd
            | 0x110cd
            | 0x13430..=0x1343f
            | 0x1bca0..=0x1bca3
            | 0x1d173..=0x1d17a
            | 0xe0001
            | 0xe0020..=0xe007f
    );
    let is_private_use = matches!(code, 0xe000..=0xf8ff | 0xf0000..=0xffffd | 0x100000..=0x10fffd);
    let is_noncharacter = matches!(code, 0xfdd0..=0xfdef) || (code & 0xfffe) == 0xfffe;
    !(is_format || is_private_use || is_noncharacter)
}

/// Space, line and paragraph separators (Unicode Zs, Zl, Zp), except the ASCII space.
fn is_python_separator(character: char) -> bool {
    matches!(
        character as u32,
        0xa0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000
    )
}

/// What Python's `repr(float)` produces for a float.
fn python_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }

    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_owned();
    }

    let sign = if value.is_sign_negative() { "-" } else { "" };

    if value == 0.0 {
        return format!("{sign}0.0");
    }

    // The shortest digits that round-trip, as "d.ddde<exp>".
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent_text) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent_text.parse().unwrap_or(0);
    let digits: String = mantissa
        .chars()
        .filter(|character| *character != '.')
        .collect();
    let decimal_point = exponent + 1;
    let digit_count = digits.len() as i32;

    let body = if decimal_point <= PYTHON_REPR_POSITIONAL_MIN_DECIMAL_POINT
        || decimal_point > PYTHON_REPR_POSITIONAL_MAX_DECIMAL_POINT
    {
        let (first, rest) = digits.split_at(1);
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        format!("{first}{fraction}e{exponent_sign}{:02}", exponent.abs())
    } else if decimal_point <= 0 {
        format!("0.{}{digits}", "0".repeat((-decimal_point) as usize))
    } else if decimal_point >= digit_count {
        format!(
            "{digits}{}.0",
            "0".repeat((decimal_point - digit_count) as usize)
        )
    } else {
        let (whole, fraction) = digits.split_at(decimal_point as usize);
        format!("{whole}.{fraction}")
    };
    format!("{sign}{body}")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn describes_non_string_values() {
        assert_eq!(describe_untrusted(None), "<missing>");
        assert_eq!(describe_untrusted(Some(&json!(null))), "<null>");
        assert_eq!(describe_untrusted(Some(&json!(true))), "true");
        assert_eq!(describe_untrusted(Some(&json!(false))), "false");
        assert_eq!(describe_untrusted(Some(&json!(-12))), "-12");
        assert_eq!(
            describe_untrusted(Some(&json!([1]))),
            "<not a string: list>"
        );
        assert_eq!(describe_untrusted(Some(&json!({}))), "<not a string: dict>");
    }

    #[test]
    fn floats_follow_the_python_repr() {
        assert_eq!(python_float_repr(1.0), "1.0");
        assert_eq!(python_float_repr(-0.0), "-0.0");
        assert_eq!(python_float_repr(0.5), "0.5");
        assert_eq!(python_float_repr(123.456), "123.456");
        assert_eq!(python_float_repr(1e16), "1e+16");
        assert_eq!(python_float_repr(1e15), "1000000000000000.0");
        assert_eq!(python_float_repr(1.5e-5), "1.5e-05");
        assert_eq!(python_float_repr(0.0001), "0.0001");
        assert_eq!(python_float_repr(1e22), "1e+22");
        assert_eq!(python_float_repr(f64::INFINITY), "inf");
        assert_eq!(describe_untrusted(Some(&json!(2.5))), "2.5");
    }

    #[test]
    fn escapes_like_a_python_repr() {
        assert_eq!(describe_untrusted_text("plain"), "plain");
        assert_eq!(describe_untrusted_text("a\nb\r\tc\\"), "a\\nb\\r\\tc\\\\");
        assert_eq!(describe_untrusted_text("it's"), "it's");
        assert_eq!(describe_untrusted_text("it's \"x\""), "it\\'s \"x\"");
        assert_eq!(describe_untrusted_text("\"x\""), "\"x\"");
        assert_eq!(
            describe_untrusted_text("\u{1}\u{7f}\u{a0}"),
            "\\x01\\x7f\\xa0"
        );
        assert_eq!(
            describe_untrusted_text("\u{200b}\u{feff}"),
            "\\u200b\\ufeff"
        );
        assert_eq!(describe_untrusted_text("\u{e0020}"), "\\U000e0020");
        assert_eq!(describe_untrusted_text("テスト 😀"), "テスト 😀");
    }

    #[test]
    fn long_values_are_cut_with_a_marker() {
        let long = "a".repeat(300);
        let expected = format!("{}{}", "a".repeat(200), UNTRUSTED_TEXT_TRUNCATION_MARKER);
        assert_eq!(describe_untrusted_text(&long), expected);
        // Exactly at the cap: kept whole.
        assert_eq!(describe_untrusted_text(&"b".repeat(200)), "b".repeat(200));
        // Escaping makes the head longer than the cap: cut again.
        let escaped_long = "\n".repeat(150);
        let expected = format!("{}{}", "\\n".repeat(100), UNTRUSTED_TEXT_TRUNCATION_MARKER);
        assert_eq!(describe_untrusted_text(&escaped_long), expected);
    }
}
