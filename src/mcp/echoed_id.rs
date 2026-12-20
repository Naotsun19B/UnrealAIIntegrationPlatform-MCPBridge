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

    // The row names below are those of the editor's EchoedValuePolicyTests.cpp, so the two tables
    // can be compared. Its "Not a number" row has no JSON spelling and exists only there.

    #[test]
    fn the_parser_refuses_an_exponent_beyond_the_double_range() {
        // serde_json reports NumberOutOfRange for a literal that rounds to infinity.
        for (name, text) in [
            ("1e999 overflows to infinity", "1e999"),
            ("Negative infinity", "-1e999"),
        ] {
            assert!(parse(text).is_err(), "{name}");
        }
    }

    #[test]
    fn the_parser_refuses_a_lone_surrogate_escape() {
        for (name, text) in [
            ("Lone high surrogate", r#""\ud800""#),
            ("Lone low surrogate", r#""\udc00""#),
            ("High surrogate followed by a letter", r#""\ud83dx""#),
            ("Low surrogate then high surrogate", r#""\ude00\ud83d""#),
        ] {
            assert!(parse(text).is_err(), "{name}");
        }
        assert!(parse(r#""\ud83d\ude00""#).is_ok());
    }

    #[test]
    fn the_length_boundary_of_a_string_matches_the_editor() {
        let pair = "\u{1F600}";
        assert_eq!(pair.encode_utf16().count(), 2, "The pair is two code units");

        for (name, text, expected) in [
            ("Empty string passes", String::new(), true),
            ("Ordinary id passes", "req-001".to_owned(), true),
            ("Quotes and backslashes pass", r#"a"b\c"#.to_owned(), true),
            (
                "Visible non-ASCII text passes",
                "\u{65E5}\u{672C}\u{8A9E}".to_owned(),
                true,
            ),
            ("A space passes", " ".to_owned(), true),
            ("128 characters pass", "a".repeat(128), true),
            ("129 characters are refused", "a".repeat(129), false),
            (
                "64 pairs are 128 code units and pass",
                pair.repeat(64),
                true,
            ),
            ("A 65th pair is refused", pair.repeat(65), false),
            (
                "One more character after 64 pairs is refused",
                pair.repeat(64) + "a",
                false,
            ),
            // Three UTF-8 bytes but one unit.
            (
                "128 three-byte characters pass",
                "\u{3042}".repeat(128),
                true,
            ),
        ] {
            assert_eq!(is_echoable_string(&text), expected, "{name}");
        }
    }

    #[test]
    fn invisible_characters_are_refused() {
        for (name, code) in [
            ("U+0000", 0x0000),
            ("U+0001", 0x0001),
            ("Tab", 0x0009),
            ("Line feed", 0x000A),
            ("Carriage return", 0x000D),
            ("U+001F", 0x001F),
            ("DEL U+007F", 0x007F),
            ("U+0080", 0x0080),
            ("U+009F", 0x009F),
            ("Arabic letter mark U+061C", 0x061C),
            ("Zero width space U+200B", 0x200B),
            ("Zero width non-joiner U+200C", 0x200C),
            ("Zero width joiner U+200D", 0x200D),
            ("Left-to-right mark U+200E", 0x200E),
            ("Right-to-left mark U+200F", 0x200F),
            ("Line separator U+2028", 0x2028),
            ("Paragraph separator U+2029", 0x2029),
            ("U+202A", 0x202A),
            ("U+202B", 0x202B),
            ("U+202C", 0x202C),
            ("U+202D", 0x202D),
            ("U+202E", 0x202E),
            ("U+2066", 0x2066),
            ("U+2067", 0x2067),
            ("U+2068", 0x2068),
            ("U+2069", 0x2069),
            ("Byte order mark U+FEFF", 0xFEFF),
        ] {
            let character = char::from_u32(code).unwrap();
            assert!(!is_echoable_string(&character.to_string()), "{name}");
        }
    }

    #[test]
    fn neighbors_of_the_invisible_characters_are_echoable() {
        for (name, code) in [
            ("Space U+0020", 0x0020),
            ("Tilde U+007E", 0x007E),
            ("No-break space U+00A0", 0x00A0),
            ("U+061B", 0x061B),
            ("U+061D", 0x061D),
            ("Hair space U+200A", 0x200A),
            ("Hyphen U+2010", 0x2010),
            ("U+2027", 0x2027),
            ("U+202F", 0x202F),
            ("U+2065", 0x2065),
            ("U+206A", 0x206A),
            ("U+FEFE", 0xFEFE),
            ("U+FF00", 0xFF00),
            ("U+FFFF", 0xFFFF),
        ] {
            let character = char::from_u32(code).unwrap();
            assert!(is_echoable_string(&character.to_string()), "{name}");
        }
    }

    #[test]
    fn an_invisible_character_is_refused_wherever_it_sits() {
        for (name, text, expected) in [
            (
                "Invisible character in the middle",
                "ab\u{200B}cd".to_owned(),
                false,
            ),
            (
                "Invisible character at the end",
                "abcd\u{202E}".to_owned(),
                false,
            ),
            (
                "Invisible character at the last allowed position",
                "a".repeat(127) + "\u{200B}",
                false,
            ),
            ("Valid surrogate pair", "a\u{1F600}b".to_owned(), true),
        ] {
            assert_eq!(is_echoable_string(&text), expected, "{name}");
        }
    }

    #[test]
    fn the_number_boundaries_match_the_editor() {
        for (name, text, expected) in [
            ("Zero", "0", true),
            ("Negative zero", "-0", true),
            ("One", "1", true),
            ("Minus one", "-1", true),
            ("1.0 written as a fraction", "1.0", true),
            ("1e3", "1e3", true),
            ("1e15", "1e15", true),
            ("2^53 - 1", "9007199254740991", true),
            ("-(2^53 - 1)", "-9007199254740991", true),
            ("2^53", "9007199254740992", false),
            ("-2^53", "-9007199254740992", false),
            ("2^53 + 1 rounds to 2^53", "9007199254740993", false),
            ("-(2^53 + 1) rounds to -2^53", "-9007199254740993", false),
            ("1e16", "1e16", false),
            ("1e300", "1e300", false),
            ("Smallest 64-bit integer", "-9223372036854775808", false),
            (
                "Largest 64-bit integer as a double",
                "9223372036854775807",
                false,
            ),
            ("0.5", "0.5", false),
            ("1.5", "1.5", false),
            ("-1.5", "-1.5", false),
            ("0.1", "0.1", false),
            ("Just above one", "1.0000000000000002", false),
            // From 2^52 up a double holds no fraction, so the largest testable one lies below it.
            ("Fraction near 2^51", "2251799813685248.5", false),
            ("Smallest positive double", "5e-324", false),
        ] {
            assert_eq!(is_echoable_id(&parse(text).unwrap()), expected, "{name}");
        }
    }

    #[test]
    fn every_number_spelling_of_the_parser_is_judged_by_value() {
        // serde_json keeps i64, u64 and double apart, which the editor's parser does not, so these
        // spellings have no row in the editor's table.
        for (text, expected) in [
            ("-2.0", true),
            ("1E2", true),
            ("9007199254740991.0", true),
            ("9007199254740992.0", false),
            ("-1e16", false),
            ("9223372036854775808", false),
            ("18446744073709551615", false),
            ("18446744073709551616", false),
        ] {
            assert_eq!(is_echoable_id(&parse(text).unwrap()), expected, "{text}");
        }
    }

    #[test]
    fn other_types_are_refused() {
        for value in [json!(null), json!(true), json!([]), json!({}), json!([1])] {
            assert!(!is_echoable_id(&value), "{value}");
        }
    }
}
