//! Splitting of the editor extra-arguments setting into individual arguments.
//!
//! The rules are chosen so that a value written the way a Windows command line is written
//! produces the arguments its author meant:
//!
//! - Runs of whitespace separate arguments. Leading and trailing whitespace is ignored, so
//!   an empty or whitespace-only value yields no arguments.
//! - A double quote toggles quoting and is removed. Inside quotes, whitespace is part of the
//!   argument, and quoting may start mid-argument: `-abslog="C:\My Logs\Editor.log"` becomes
//!   the single argument `-abslog=C:\My Logs\Editor.log`, and `""` on its own is an empty
//!   argument.
//! - Backslashes are always literal, so Windows paths need no escaping. A literal double
//!   quote cannot be expressed; an argument that needs one has to be passed as an array.
//! - Single quotes have no special meaning.
//!
//! What counts as whitespace is Python's `str.isspace()`, so the Python bridge and this one
//! split the same value the same way.

use std::fmt;

use crate::log::redact::is_python_space;

/// The character that toggles quoting and is removed from the argument.
const QUOTE_CHARACTER: char = '"';

/// Why a value could not be split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExtraArgumentsSplitError {
    /// A double quote is left unclosed.
    UnclosedQuote,
}

impl fmt::Display for ExtraArgumentsSplitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExtraArgumentsSplitError::UnclosedQuote => {
                write!(formatter, "a double quote is not closed")
            }
        }
    }
}

impl std::error::Error for ExtraArgumentsSplitError {}

/// Split the extra-arguments value into individual editor arguments.
pub(crate) fn split_editor_extra_arguments(
    raw_value: &str,
) -> Result<Vec<String>, ExtraArgumentsSplitError> {
    let mut arguments: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut is_inside_quotes = false;
    // Tracked separately from `current` so that "" still produces an (empty) argument.
    let mut has_current_argument = false;

    for character in raw_value.chars() {
        if character == QUOTE_CHARACTER {
            is_inside_quotes = !is_inside_quotes;
            has_current_argument = true;
            continue;
        }

        if is_python_space(character) && !is_inside_quotes {
            if has_current_argument {
                arguments.push(std::mem::take(&mut current));
                has_current_argument = false;
            }
            continue;
        }

        current.push(character);
        has_current_argument = true;
    }

    if is_inside_quotes {
        return Err(ExtraArgumentsSplitError::UnclosedQuote);
    }

    if has_current_argument {
        arguments.push(current);
    }
    Ok(arguments)
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// Number of cases the shared contract holds.
    const EXPECTED_CASE_COUNT: usize = 24;

    /// The name of the error a case of the shared contract expects for an unclosed quote.
    const UNCLOSED_QUOTE_ERROR_NAME: &str = "UnclosedQuote";

    /// First of the control characters (U+001C) that Python treats as whitespace.
    const FIRST_PYTHON_ONLY_SPACE_CODE_POINT: u32 = 0x1c;

    /// Last of the control characters (U+001F) that Python treats as whitespace.
    const LAST_PYTHON_ONLY_SPACE_CODE_POINT: u32 = 0x1f;

    #[test]
    fn matches_every_case_of_the_shared_contract() {
        let contract: Value =
            serde_json::from_str(include_str!("../../contracts/extra_args_split_cases.json"))
                .expect("the shared contract is valid JSON");
        let cases = contract["Cases"]
            .as_array()
            .expect("the contract's Cases is an array");
        assert_eq!(cases.len(), EXPECTED_CASE_COUNT);
        for case in cases {
            let name = case["Name"].as_str().expect("every case has a Name");
            let input = case["Input"].as_str().expect("every case has an Input");
            let result = split_editor_extra_arguments(input);
            if let Some(expected_error) = case.get("ExpectedError") {
                assert_eq!(expected_error, UNCLOSED_QUOTE_ERROR_NAME, "case {name}");
                assert_eq!(
                    result,
                    Err(ExtraArgumentsSplitError::UnclosedQuote),
                    "case {name}"
                );
            } else {
                let expected: Vec<String> = case["Expected"]
                    .as_array()
                    .expect("a case without ExpectedError has an Expected array")
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .expect("every expected argument is a string")
                            .to_owned()
                    })
                    .collect();
                assert_eq!(result, Ok(expected), "case {name}");
            }
        }
    }

    #[test]
    fn separator_controls_split_like_python_isspace() {
        // U+001C to U+001F are whitespace to Python's str.isspace() but not to Rust's
        // char::is_whitespace().
        for code_point in FIRST_PYTHON_ONLY_SPACE_CODE_POINT..=LAST_PYTHON_ONLY_SPACE_CODE_POINT {
            let separator = char::from_u32(code_point).expect("the code point is a valid char");
            let input = format!("-a{separator}-b");
            assert_eq!(
                split_editor_extra_arguments(&input),
                Ok(vec!["-a".to_owned(), "-b".to_owned()]),
                "U+{code_point:04X}"
            );
        }
    }

    #[test]
    fn boundary_whitespace_characters_agree_with_python() {
        // U+0085 and U+00A0 are whitespace in both languages; U+200B is in neither.
        assert_eq!(
            split_editor_extra_arguments("-a\u{85}-b\u{a0}-c"),
            Ok(vec!["-a".to_owned(), "-b".to_owned(), "-c".to_owned()])
        );
        assert_eq!(
            split_editor_extra_arguments("-a\u{200b}-b"),
            Ok(vec!["-a\u{200b}-b".to_owned()])
        );
        // Inside quotes the controls stay part of the argument.
        assert_eq!(
            split_editor_extra_arguments("\"a\u{1c}b\""),
            Ok(vec!["a\u{1c}b".to_owned()])
        );
        // Leading and trailing controls are trimmed.
        assert_eq!(split_editor_extra_arguments("\u{1f}\u{1c}"), Ok(vec![]));
    }

    #[test]
    fn error_message_matches_the_python_text() {
        assert_eq!(
            ExtraArgumentsSplitError::UnclosedQuote.to_string(),
            "a double quote is not closed"
        );
    }
}
