//! Reads the mark of the web on the placed executable and the Smart App Control state, and words
//! the guidance for an operator whose executable does not start.
//!
//! The command only reads and explains. It never removes the mark itself: unblocking a download
//! is the operator's decision.

use std::fs;
use std::io;
use std::path::Path;

use crate::platform::SmartAppControlState;

/// The name of the alternate data stream that holds the mark of the web.
const ZONE_STREAM_SUFFIX: &str = ":Zone.Identifier";

/// The line key that holds the zone number.
const ZONE_ID_KEY: &str = "ZoneId=";

/// The first zone number that means the file came from outside the machine and the local network
/// (3 is the Internet zone, 4 the restricted one).
const FIRST_UNTRUSTED_ZONE: u32 = 3;

/// What the mark of the web says about a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ZoneMark {
    /// The file has no mark of the web.
    NotMarked,

    /// The file has a mark with this zone number.
    Marked {
        /// The zone the file came from.
        zone_id: u32,
    },

    /// The mark could not be read.
    Unreadable {
        /// Why it could not be read.
        detail: String,
    },
}

impl ZoneMark {
    /// Whether the mark says the file came from the Internet or a restricted zone.
    pub(crate) fn is_from_untrusted_zone(&self) -> bool {
        matches!(self, Self::Marked { zone_id } if *zone_id >= FIRST_UNTRUSTED_ZONE)
    }
}

/// Read the mark of the web of a file. A file system that has no such streams reads as unmarked.
pub(crate) fn read_zone_mark(file_path: &Path) -> ZoneMark {
    let stream_path = format!("{}{ZONE_STREAM_SUFFIX}", file_path.display());
    match fs::read_to_string(stream_path) {
        Ok(content) => parse_zone_mark(&content),
        Err(io_error) if is_absent_stream(&io_error) => ZoneMark::NotMarked,
        Err(io_error) => ZoneMark::Unreadable {
            detail: io_error.to_string(),
        },
    }
}

/// The lines to print about the executable's mark and Smart App Control. Empty when neither is
/// a reason to expect a block.
pub(crate) fn describe_block_risks(
    executable_path: &Path,
    zone_mark: &ZoneMark,
    smart_app_control: SmartAppControlState,
) -> Vec<String> {
    let mut lines = Vec::new();
    match zone_mark {
        ZoneMark::Marked { .. } if zone_mark.is_from_untrusted_zone() => {
            lines.push(format!(
                "{} carries the mark of the web (it was downloaded). Windows may refuse to start \
                 it until the mark is removed.",
                executable_path.display()
            ));
            lines.push(format!(
                "To remove the mark, run: Unblock-File -LiteralPath \"{}\" (or open the file's \
                 Properties and tick Unblock). This command never does it for you.",
                executable_path.display()
            ));
        }
        ZoneMark::Unreadable { detail } => lines.push(format!(
            "The mark of the web on {} could not be read ({detail}).",
            executable_path.display()
        )),
        ZoneMark::Marked { .. } | ZoneMark::NotMarked => {}
    }

    match smart_app_control {
        SmartAppControlState::Enforced => lines.push(
            "Smart App Control is on. It can block an executable that is not signed or not known \
             to Microsoft, and removing the mark of the web does not lift that block. If the \
             executable does not start, either turn Smart App Control off in Windows Security \
             (it cannot be turned back on without resetting Windows) or run the bridge on a \
             machine where it is off."
                .to_owned(),
        ),
        SmartAppControlState::Evaluation => lines.push(
            "Smart App Control is in evaluation mode; Windows may turn it on, and it can then \
             block an executable that is not signed."
                .to_owned(),
        ),
        SmartAppControlState::Off | SmartAppControlState::Unknown => {}
    }
    lines
}

/// Whether a read error means the file has no such stream, rather than a real failure.
fn is_absent_stream(io_error: &io::Error) -> bool {
    matches!(
        io_error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
    )
}

/// Read the zone number out of the content of a `Zone.Identifier` stream.
fn parse_zone_mark(content: &str) -> ZoneMark {
    let zone_id = content
        .lines()
        .filter_map(|line| line.trim().strip_prefix(ZONE_ID_KEY))
        .find_map(|value| value.trim().parse::<u32>().ok());
    match zone_id {
        Some(zone_id) => ZoneMark::Marked { zone_id },
        None => ZoneMark::NotMarked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guides::test_support::Scratch;

    #[test]
    fn reads_the_zone_number_from_the_stream_content() {
        let content = "[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://example.invalid/\r\n";

        let zone_mark = parse_zone_mark(content);

        assert_eq!(zone_mark, ZoneMark::Marked { zone_id: 3 });
        assert!(zone_mark.is_from_untrusted_zone());
    }

    #[test]
    fn a_local_zone_is_not_untrusted_and_text_without_a_zone_is_unmarked() {
        assert!(!parse_zone_mark("[ZoneTransfer]\nZoneId=0\n").is_from_untrusted_zone());
        assert_eq!(parse_zone_mark("[ZoneTransfer]\n"), ZoneMark::NotMarked);
        assert_eq!(parse_zone_mark("ZoneId=abc"), ZoneMark::NotMarked);
    }

    #[test]
    fn a_file_without_a_stream_is_unmarked() {
        let scratch_directory = Scratch::new();
        let plain_file = scratch_directory.write("plain.exe", "x");

        assert_eq!(read_zone_mark(&plain_file), ZoneMark::NotMarked);
    }

    #[test]
    fn guidance_names_the_unblock_command_for_a_downloaded_file() {
        let lines = describe_block_risks(
            Path::new("C:\\Deploy\\uaip-mcp-bridge.exe"),
            &ZoneMark::Marked { zone_id: 3 },
            SmartAppControlState::Off,
        );

        assert_eq!(lines.len(), 2);
        assert!(lines[1].contains("Unblock-File"));
    }

    #[test]
    fn guidance_mentions_smart_app_control_only_when_it_can_block() {
        let executable_path = Path::new("C:\\Deploy\\uaip-mcp-bridge.exe");

        let enforced = describe_block_risks(
            executable_path,
            &ZoneMark::NotMarked,
            SmartAppControlState::Enforced,
        );
        let unknown = describe_block_risks(
            executable_path,
            &ZoneMark::NotMarked,
            SmartAppControlState::Unknown,
        );

        assert_eq!(enforced.len(), 1);
        assert!(unknown.is_empty());
    }
}
