//! Which request ids the bridge may echo back: the set of invisible characters and the limits.
//!
//! The sets and limits mirror the editor side, so a value one side accepts the other accepts.

use serde_json::{Number, Value};

/// The longest string id, counted in UTF-16 code units.
pub(crate) const MAX_ECHOED_ID_LENGTH: usize = 128;

/// The largest integer id magnitude: 2^53 - 1, the largest integer a double holds exactly.
pub(crate) const MAX_ECHOED_INTEGER: i64 = (1_i64 << 53) - 1;

/// The same limit as a double, for ids written as `1.0` or `1e3`.
const MAX_ECHOED_INTEGER_AS_FLOAT: f64 = MAX_ECHOED_INTEGER as f64;

/// Whether the character is invisible: a control character, a bidirectional control, a line or
/// paragraph separator, a byte order mark or a zero-width character.
pub(crate) fn is_invisible_character(character: char) -> bool {
    matches!(
        u32::from(character),
        0x0000..=0x001F
            | 0x007F
            | 0x0080..=0x009F
            | 0x061C
            | 0x200B..=0x200F
            | 0x2028
            | 0x2029
            | 0x202A..=0x202E
            | 0x2066..=0x2069
            | 0xFEFF
    )
}

/// Whether the string may be echoed: at most 128 UTF-16 units and no invisible character.
///
/// A Rust string cannot hold a lone surrogate, so that case never reaches here (the parser
/// refuses it first).
pub(crate) fn is_echoable_string(text: &str) -> bool {
    text.encode_utf16().count() <= MAX_ECHOED_ID_LENGTH && !text.chars().any(is_invisible_character)
}

/// Whether the number may be echoed: an integer by value, within +-(2^53 - 1).
///
/// The magnitude is compared by range, never with `abs()`, which overflows for `i64::MIN`.
pub(crate) fn is_echoable_number(number: &Number) -> bool {
    if let Some(signed) = number.as_i64() {
        return (-MAX_ECHOED_INTEGER..=MAX_ECHOED_INTEGER).contains(&signed);
    }
    if number.is_u64() {
        // Only values above i64::MAX get here, which are out of range.
        return false;
    }
    let Some(float) = number.as_f64() else {
        return false;
    };
    float.is_finite()
        && float.fract() == 0.0
        && (-MAX_ECHOED_INTEGER_AS_FLOAT..=MAX_ECHOED_INTEGER_AS_FLOAT).contains(&float)
}

/// Whether the value may be echoed as a request id.
pub(crate) fn is_echoable_id(id: &Value) -> bool {
    match id {
        Value::String(text) => is_echoable_string(text),
        Value::Number(number) => is_echoable_number(number),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Parse a JSON text the way the bridge reads a line.
    fn parse(text: &str) -> Result<Value, serde_json::Error> {
        serde_json::from_str(text)
    }

    #[test]
    fn the_parser_refuses_an_exponent_beyond_the_double_range() {
        // serde_json reports NumberOutOfRange for a literal that rounds to infinity.
        assert!(parse("1e999").is_err());
        assert!(parse("-1e999").is_err());
    }

    #[test]
    fn the_parser_refuses_a_lone_surrogate_escape() {
        assert!(parse(r#""\ud800""#).is_err());
        assert!(parse(r#""\udc00""#).is_err());
        assert!(parse(r#""\ud800x""#).is_err());
        assert!(parse(r#""\ud83d\ude00""#).is_ok());
    }

    #[test]
    fn a_string_of_128_units_is_echoable_and_129_is_not() {
        assert!(is_echoable_string(&"a".repeat(128)));
        assert!(!is_echoable_string(&"a".repeat(129)));
    }

    #[test]
    fn the_length_is_counted_in_utf16_units() {
        // U+1F600 is two units: 64 of them fill the limit, 65 exceed it.
        assert!(is_echoable_string(&"\u{1F600}".repeat(64)));
        assert!(!is_echoable_string(&"\u{1F600}".repeat(65)));
        // Three UTF-8 bytes but one unit.
        assert!(is_echoable_string(&"\u{3042}".repeat(128)));
    }

    #[test]
    fn an_empty_string_is_echoable() {
        assert!(is_echoable_string(""));
    }

    #[test]
    fn invisible_characters_are_refused() {
        for code in [
            0x00, 0x1F, 0x7F, 0x80, 0x9F, 0x061C, 0x200B, 0x200C, 0x200D, 0x200E, 0x200F, 0x2028,
            0x2029, 0x202A, 0x202E, 0x2066, 0x2069, 0xFEFF,
        ] {
            let character = char::from_u32(code).unwrap();
            assert!(!is_echoable_string(&format!("a{character}b")), "{code:#X}");
        }
    }

    #[test]
    fn neighbours_of_the_invisible_ranges_are_echoable() {
        for code in [
            0x20, 0x7E, 0xA0, 0x061B, 0x061D, 0x200A, 0x2010, 0x2027, 0x202F, 0x2065, 0x206A,
            0xFEFE, 0xFFFF,
        ] {
            let character = char::from_u32(code).unwrap();
            assert!(is_echoable_string(&format!("a{character}b")), "{code:#X}");
        }
    }

    #[test]
    fn integers_within_two_to_the_53_minus_one_are_echoable() {
        for text in [
            "0",
            "-0",
            "1",
            "-1",
            "9007199254740991",
            "-9007199254740991",
        ] {
            assert!(is_echoable_id(&parse(text).unwrap()), "{text}");
        }
    }

    #[test]
    fn integers_at_two_to_the_53_and_beyond_are_refused() {
        for text in [
            "9007199254740992",
            "-9007199254740992",
            "-9223372036854775808",
            "9223372036854775807",
            "9223372036854775808",
            "18446744073709551615",
            "18446744073709551616",
        ] {
            assert!(!is_echoable_id(&parse(text).unwrap()), "{text}");
        }
    }

    #[test]
    fn a_fraction_is_refused() {
        // A double holds no fraction from 2^52 up: such a literal is already an integer once parsed.
        for text in ["1.5", "-0.5", "0.1", "900719925474098.5"] {
            assert!(!is_echoable_id(&parse(text).unwrap()), "{text}");
        }
    }

    #[test]
    fn a_whole_number_written_as_a_float_is_echoable() {
        for text in ["1.0", "1e3", "-2.0", "1E2", "9007199254740991.0"] {
            assert!(is_echoable_id(&parse(text).unwrap()), "{text}");
        }
    }

    #[test]
    fn a_whole_float_beyond_the_limit_is_refused() {
        for text in ["9007199254740992.0", "1e16", "-1e16", "1e308"] {
            assert!(!is_echoable_id(&parse(text).unwrap()), "{text}");
        }
    }

    #[test]
    fn other_types_are_refused() {
        for value in [json!(null), json!(true), json!([]), json!({}), json!([1])] {
            assert!(!is_echoable_id(&value), "{value}");
        }
    }
}
