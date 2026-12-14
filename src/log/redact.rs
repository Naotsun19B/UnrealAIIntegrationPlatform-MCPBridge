//! Masking of secrets in log text.
//!
//! Nothing secret may reach a log. `redact` masks URL query strings, Authorization and
//! bearer values, and every value registered through `register_secret` (matched whatever the
//! letter case; a value too short to mask in place replaces its whole line). It cannot mask a
//! value that is different on every request (an HMAC), so such values must simply never be
//! put into a log message.
//!
//! The matching rules reproduce the regular expressions of the Python bridge by hand (the
//! crate carries no regex engine), so that both bridges mask the same text.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Scheme word of a bearer token, in lower case.
const BEARER_SCHEME: &str = "bearer";

/// Scheme word of HTTP basic credentials, in lower case.
const BASIC_SCHEME: &str = "basic";

/// Scheme word of a plain token credential, in lower case.
const TOKEN_SCHEME: &str = "token";

/// Key that introduces an Authorization header or field, in lower case.
const AUTHORIZATION_KEY: &str = "authorization";

/// Scheme prefix of a URL, in lower case; an `s` may follow.
const HTTP_SCHEME_PREFIX: &str = "http";

/// Text that replaces a masked value.
const REDACTED: &str = "<redacted>";

/// Shortest registered secret that is masked in place, in characters. A shorter value would
/// mask unrelated text, so a line that contains one is replaced as a whole instead.
const MIN_SECRET_LENGTH: usize = 8;

/// Text that replaces a whole line that contains a secret too short to be masked in place.
const REDACTED_LINE: &str = "<redacted: line contains a secret too short to mask in place>";

/// Values that must never appear in a log, longest first so a value that contains another
/// is masked whole. Values shorter than the minimum length are kept too; they are handled
/// per line.
static REGISTERED_SECRETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Lock the registered secrets, ignoring poisoning because a panicked holder leaves the list
/// usable.
fn lock_secrets() -> MutexGuard<'static, Vec<String>> {
    REGISTERED_SECRETS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Whether Python's `str.isspace()` is true for the character.
///
/// This differs from `char::is_whitespace` for U+001C to U+001F, which Python treats as
/// whitespace and Rust does not. Everything that must agree with the Python bridge about
/// what separates words uses this function.
pub(crate) fn is_python_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

/// Register a value that must be masked wherever it appears in a log line, whatever its
/// letter case.
///
/// A value shorter than the minimum length would mask ordinary text if it were replaced in
/// place, so every line that contains it is replaced as a whole. An empty value is ignored.
pub(crate) fn register_secret(value: &str) {
    if value.is_empty() {
        return;
    }
    let mut secrets = lock_secrets();
    if secrets.iter().any(|known| known == value) {
        return;
    }
    secrets.push(value.to_owned());
    // Stable, so equal lengths keep their registration order.
    secrets.sort_by_key(|known| std::cmp::Reverse(known.chars().count()));
}

/// Forget every registered secret (used by tests to restore state).
#[cfg(test)]
pub(crate) fn clear_registered_secrets() {
    lock_secrets().clear();
}

/// Return the text with registered secrets, URL queries and Authorization / bearer values
/// masked.
pub(crate) fn redact(text: &str) -> String {
    let known_secrets = lock_secrets().clone();
    let (long_secrets, short_secrets): (Vec<String>, Vec<String>) = known_secrets
        .into_iter()
        .partition(|secret| secret.chars().count() >= MIN_SECRET_LENGTH);
    let mut redacted = replace_lines_with_short_secrets(text, &short_secrets);
    for secret in &long_secrets {
        redacted = replace_ignoring_case(&redacted, secret);
    }
    let redacted = replace_matches(&redacted, match_url_query);
    let redacted = replace_matches(&redacted, match_authorization);
    replace_matches(&redacted, match_bearer)
}

/// Whether two characters are equal once their letter case is ignored.
fn is_same_ignoring_case(left: char, right: char) -> bool {
    left == right || left.to_lowercase().eq(right.to_lowercase())
}

/// The index at which `needle` occurs in `characters` at or after `from`, ignoring letter
/// case.
fn find_ignoring_case(characters: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || characters.len() < needle.len() {
        return None;
    }
    (from..=characters.len() - needle.len()).find(|&start| {
        needle
            .iter()
            .zip(&characters[start..])
            .all(|(&expected, &actual)| is_same_ignoring_case(expected, actual))
    })
}

/// Replace every occurrence of `secret` in `text`, ignoring letter case, with the mask.
fn replace_ignoring_case(text: &str, secret: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let needle: Vec<char> = secret.chars().collect();
    let mut result = String::with_capacity(text.len());
    let mut position = 0;
    while let Some(start) = find_ignoring_case(&characters, &needle, position) {
        result.extend(&characters[position..start]);
        result.push_str(REDACTED);
        position = start + needle.len();
    }
    result.extend(&characters[position..]);
    result
}

/// Whether the line contains any of the secrets, ignoring letter case.
fn contains_any_ignoring_case(line: &str, secrets: &[String]) -> bool {
    let characters: Vec<char> = line.chars().collect();
    secrets.iter().any(|secret| {
        let needle: Vec<char> = secret.chars().collect();
        find_ignoring_case(&characters, &needle, 0).is_some()
    })
}

/// Replace every line that contains one of the short secrets with a fixed text, keeping the
/// line terminators.
fn replace_lines_with_short_secrets(text: &str, short_secrets: &[String]) -> String {
    if short_secrets.is_empty() {
        return text.to_owned();
    }
    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\r', '\n']);
        if contains_any_ignoring_case(content, short_secrets) {
            result.push_str(REDACTED_LINE);
            result.push_str(&line[content.len()..]);
        } else {
            result.push_str(line);
        }
    }
    result
}

/// Lower-case a character the way the Python pattern's case-insensitive match compares it.
fn fold(character: char) -> char {
    match character {
        '\u{17f}' => 's',
        '\u{131}' | '\u{130}' => 'i',
        '\u{212a}' => 'k',
        other => other.to_ascii_lowercase(),
    }
}

/// Match an ASCII lower-case word case-insensitively at `start`. Returns the end index.
fn match_word(characters: &[char], start: usize, word: &str) -> Option<usize> {
    let mut position = start;
    for expected in word.chars() {
        let actual = *characters.get(position)?;
        if fold(actual) != expected {
            return None;
        }
        position += 1;
    }
    Some(position)
}

/// The first index at or after `position` that does not hold whitespace.
fn skip_spaces(characters: &[char], mut position: usize) -> usize {
    while position < characters.len() && is_python_space(characters[position]) {
        position += 1;
    }
    position
}

/// Whether the character is a single or double quote.
fn is_quote(character: char) -> bool {
    character == '\'' || character == '"'
}

/// A character that ends a masked token value: whitespace, a quote, a comma, a semicolon
/// or a closing brace.
fn is_token_end(character: char) -> bool {
    is_python_space(character) || is_quote(character) || matches!(character, ',' | ';' | '}')
}

/// Python's `\w` for a string: alphanumeric or an underscore.
fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Finds a match starting at an index: the end of the kept part and the end of the match.
type Matcher = fn(&[char], usize) -> Option<(usize, usize)>;

/// Replace every match, scanning left to right without overlap. A matcher returns the index
/// up to which the original text is kept and the index at which the match ends; the text
/// between the two is replaced by the mask.
fn replace_matches(text: &str, matcher: Matcher) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut result = String::with_capacity(text.len());
    let mut position = 0;
    while position < characters.len() {
        match matcher(&characters, position) {
            Some((keep_end, match_end)) => {
                result.extend(&characters[position..keep_end]);
                result.push_str(REDACTED);
                position = match_end;
            }
            None => {
                result.push(characters[position]);
                position += 1;
            }
        }
    }
    result
}

/// A URL's query string: from the "?" up to whitespace, a quote or ">". A "?" in prose is
/// left alone. The kept part includes the "?".
fn match_url_query(characters: &[char], start: usize) -> Option<(usize, usize)> {
    let mut position = match_word(characters, start, HTTP_SCHEME_PREFIX)?;
    if characters.get(position).copied().map(fold) == Some('s') {
        position += 1;
    }

    for expected in [':', '/', '/'] {
        if characters.get(position) != Some(&expected) {
            return None;
        }
        position += 1;
    }

    while let Some(&character) = characters.get(position) {
        if is_python_space(character) || is_quote(character) || matches!(character, '<' | '>' | '?')
        {
            break;
        }
        position += 1;
    }

    if characters.get(position) != Some(&'?') {
        return None;
    }

    let keep_end = position + 1;
    let mut match_end = keep_end;
    while let Some(&character) = characters.get(match_end) {
        if is_python_space(character) || is_quote(character) || matches!(character, '<' | '>') {
            break;
        }
        match_end += 1;
    }

    Some((keep_end, match_end))
}

/// The end of a run of token characters starting at `start`, or `None` when it is empty.
fn match_token_value(characters: &[char], start: usize) -> Option<usize> {
    let mut position = start;
    while let Some(&character) = characters.get(position) {
        if is_token_end(character) {
            break;
        }
        position += 1;
    }
    (position > start).then_some(position)
}

/// An Authorization header or key, with its scheme word when there is one.
fn match_authorization(characters: &[char], start: usize) -> Option<(usize, usize)> {
    let mut position = match_word(characters, start, AUTHORIZATION_KEY)?;
    if characters
        .get(position)
        .is_some_and(|&character| is_quote(character))
    {
        position += 1;
    }
    position = skip_spaces(characters, position);

    if !matches!(characters.get(position), Some(':' | '=')) {
        return None;
    }
    position = skip_spaces(characters, position + 1);

    if characters
        .get(position)
        .is_some_and(|&character| is_quote(character))
    {
        position += 1;
    }

    let keep_end = position;

    for scheme in [BEARER_SCHEME, BASIC_SCHEME, TOKEN_SCHEME] {
        if let Some(after_scheme) = match_word(characters, keep_end, scheme) {
            let value_start = skip_spaces(characters, after_scheme);
            if value_start > after_scheme {
                if let Some(value_end) = match_token_value(characters, value_start) {
                    return Some((keep_end, value_end));
                }
            }
        }
    }

    match_token_value(characters, keep_end).map(|value_end| (keep_end, value_end))
}

/// A bearer token, even outside a header.
fn match_bearer(characters: &[char], start: usize) -> Option<(usize, usize)> {
    if start > 0 && is_word_character(characters[start - 1]) {
        return None;
    }

    let after_word = match_word(characters, start, BEARER_SCHEME)?;
    let keep_end = skip_spaces(characters, after_word);

    if keep_end == after_word {
        return None;
    }
    match_token_value(characters, keep_end).map(|value_end| (keep_end, value_end))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The registered secrets are process-wide, so the tests that touch them run in one test.
    #[test]
    fn registered_secrets_are_masked_longest_first() {
        clear_registered_secrets();
        register_secret(""); // empty, ignored
        register_secret("abcdefgh");
        register_secret("abcdefghijkl");
        register_secret("abcdefgh"); // duplicate
        assert_eq!(
            redact("x abcdefghijkl y abcdefgh z short"),
            "x <redacted> y <redacted> z short"
        );
        clear_registered_secrets();
        assert_eq!(redact("abcdefgh"), "abcdefgh");

        // Matching ignores letter case.
        register_secret("AbCdEfGhIj");
        assert_eq!(
            redact("a ABCDEFGHIJ b abcdefghij c AbCdEfGhIj"),
            "a <redacted> b <redacted> c <redacted>"
        );
        clear_registered_secrets();

        // A value too short to mask in place replaces the whole line that contains it.
        register_secret("Pw1");
        assert_eq!(
            redact("keep this\r\nthe value is PW1 here\nalso keep"),
            format!("keep this\r\n{REDACTED_LINE}\nalso keep")
        );
        assert_eq!(redact("no match"), "no match");
        clear_registered_secrets();
        assert_eq!(redact("pw1"), "pw1");
    }

    #[test]
    fn masks_url_query_but_not_prose() {
        assert_eq!(
            redact("GET http://127.0.0.1:8765/x?token=abc&a=b done"),
            "GET http://127.0.0.1:8765/x?<redacted> done"
        );
        assert_eq!(
            redact("HTTPS://h/p?a=1>tail"),
            "HTTPS://h/p?<redacted>>tail"
        );
        assert_eq!(redact("is this fine?"), "is this fine?");
        assert_eq!(redact("http://h/plain"), "http://h/plain");
        assert_eq!(
            redact("url='http://h/p?q=1' x"),
            "url='http://h/p?<redacted>' x"
        );
    }

    #[test]
    fn masks_authorization_values() {
        assert_eq!(
            redact("Authorization: Bearer abc123 next"),
            "Authorization: <redacted> next"
        );
        assert_eq!(
            redact("authorization=basic dXNlcg=="),
            "authorization=<redacted>"
        );
        assert_eq!(
            redact("{'Authorization': 'Token xyz', 'a': 1}"),
            "{'Authorization': '<redacted>', 'a': 1}"
        );
        assert_eq!(redact("Authorization: abc"), "Authorization: <redacted>");
        // A scheme word with nothing after it is itself taken as the value.
        assert_eq!(
            redact("Authorization: Bearer "),
            "Authorization: <redacted> "
        );
        assert_eq!(
            redact("Authorization: Bearerx abc"),
            "Authorization: <redacted> abc"
        );
        assert_eq!(redact("Authorization header"), "Authorization header");
    }

    #[test]
    fn masks_bearer_tokens_with_a_word_boundary() {
        assert_eq!(
            redact("got bearer abc.def;rest"),
            "got bearer <redacted>;rest"
        );
        assert_eq!(redact("xbearer abc"), "xbearer abc");
        assert_eq!(redact("_bearer abc"), "_bearer abc");
        assert_eq!(redact("BEARER   abc"), "BEARER   <redacted>");
        assert_eq!(redact("bearer"), "bearer");
    }

    #[test]
    fn python_space_includes_the_separator_controls() {
        for code in 0x1c..=0x1f_u32 {
            let character = char::from_u32(code).expect("U+001C to U+001F are valid characters");
            assert!(is_python_space(character));
            assert!(!character.is_whitespace());
        }
        for character in ['\u{85}', '\u{a0}', '\u{3000}', ' ', '\t', '\n'] {
            assert!(is_python_space(character));
        }
        assert!(!is_python_space('a'));
        assert!(!is_python_space('\u{200b}'));
        // A control separator ends a token like any other whitespace.
        assert_eq!(
            redact("bearer abc\u{1c}tail"),
            "bearer <redacted>\u{1c}tail"
        );
    }
}
