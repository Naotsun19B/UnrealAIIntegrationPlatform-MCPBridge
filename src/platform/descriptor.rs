//! Reading the JSON descriptors the engine writes: `.uproject` and `.uplugin`.
//!
//! The engine saves a descriptor as plain text when every character is ASCII and as UTF-16
//! with a byte order mark otherwise, and people also save them as UTF-8 with a mark. All of
//! these have to be readable, because the engine reads them all.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// The largest descriptor that is read, in bytes.
const MAX_DESCRIPTOR_BYTES: u64 = 1024 * 1024;

/// The byte order mark of UTF-8 text.
const UTF8_MARK: [u8; 3] = [0xef, 0xbb, 0xbf];

/// The byte order mark of little-endian UTF-16 text.
const UTF16_LITTLE_ENDIAN_MARK: [u8; 2] = [0xff, 0xfe];

/// The byte order mark of big-endian UTF-16 text.
const UTF16_BIG_ENDIAN_MARK: [u8; 2] = [0xfe, 0xff];

/// The text of a descriptor file, without its byte order mark.
pub(crate) fn read_descriptor_text(descriptor_path: &Path) -> io::Result<String> {
    let mut content = Vec::new();
    File::open(descriptor_path)?
        .take(MAX_DESCRIPTOR_BYTES)
        .read_to_end(&mut content)?;
    decode_descriptor(&content)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the text encoding is invalid"))
}

/// Decode descriptor text by its byte order mark. `None` when the bytes are not valid text.
fn decode_descriptor(content: &[u8]) -> Option<String> {
    if let Some(units) = content.strip_prefix(&UTF16_LITTLE_ENDIAN_MARK) {
        return decode_utf16(units, u16::from_le_bytes);
    }
    if let Some(units) = content.strip_prefix(&UTF16_BIG_ENDIAN_MARK) {
        return decode_utf16(units, u16::from_be_bytes);
    }
    let text = content.strip_prefix(&UTF8_MARK).unwrap_or(content);
    String::from_utf8(text.to_vec()).ok()
}

/// Decode UTF-16 bytes whose units are read by the given function.
fn decode_utf16(content: &[u8], read_unit: fn([u8; 2]) -> u16) -> Option<String> {
    let (pairs, remainder) = content.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let units: Vec<u16> = pairs.iter().copied().map(read_unit).collect();
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text with a character outside ASCII, as JSON would hold it.
    const SAMPLE_TEXT: &str = "{\"Description\": \"\u{3042}\"}";

    #[test]
    fn every_encoding_the_engine_reads_gives_the_same_text() {
        let little_endian: Vec<u8> = UTF16_LITTLE_ENDIAN_MARK
            .into_iter()
            .chain(SAMPLE_TEXT.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        let big_endian: Vec<u8> = UTF16_BIG_ENDIAN_MARK
            .into_iter()
            .chain(SAMPLE_TEXT.encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        let marked_utf8 = [&UTF8_MARK[..], SAMPLE_TEXT.as_bytes()].concat();

        for content in [
            SAMPLE_TEXT.as_bytes().to_vec(),
            marked_utf8,
            little_endian,
            big_endian,
        ] {
            assert_eq!(decode_descriptor(&content).as_deref(), Some(SAMPLE_TEXT));
        }
    }

    #[test]
    fn broken_text_is_refused_and_empty_text_is_not() {
        assert_eq!(decode_descriptor(&[0xff, 0xfe, 0x7b]), None);
        assert_eq!(decode_descriptor(&[0xff, 0xfe, 0x00, 0xd8]), None);
        assert_eq!(decode_descriptor(&[0x82, 0xa0]), None);
        assert_eq!(decode_descriptor(&[]).as_deref(), Some(""));
    }
}
