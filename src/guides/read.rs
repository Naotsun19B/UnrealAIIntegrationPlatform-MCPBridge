//! Reading the guide files of the installed UAIP plugin.
//!
//! A guide is read as an instruction by the agent, so only files that really live in the
//! plugin's `Guides` directory are served. The name is checked by shape before any path is
//! built, and the file is checked by its final path after it has been opened, so a link that
//! is swapped in between the check and the read has no effect.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config::compat::{embedded_manifest, parse_version};
use crate::guides::discover::{build_layers, discover_plugin, FoundPlugin, PLUGIN_DESCRIPTOR_FILE};
use crate::platform;
use crate::platform::descriptor::read_descriptor_text;

/// Directory of the plugin that holds the guides.
pub(crate) const GUIDES_DIRECTORY: &str = "Guides";

/// The ending of every guide file name. The guide name is the file name without it.
pub(crate) const GUIDE_FILE_SUFFIX: &str = ".md";

/// The largest guide that is served, in bytes.
pub(crate) const MAX_GUIDE_BYTES: u64 = 256 * 1024;

/// The longest guide name, in characters.
const MAX_GUIDE_NAME_LENGTH: usize = 64;

/// Key of the plugin version in the plugin descriptor.
const VERSION_NAME_KEY: &str = "VersionName";

/// Name of the version in the messages of the version parser.
const PLUGIN_VERSION_SUBJECT: &str = "plugin";

/// The first major plugin version whose releases ship the guides. An older plugin without a
/// `Guides` directory is complete; a newer one is damaged.
const FIRST_MAJOR_VERSION_WITH_GUIDES: u64 = 2;

/// The byte order mark some editors put in front of UTF-8 text.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// Prefix of a final path of a local file.
const EXTENDED_LENGTH_PREFIX: &str = r"\\?\";

/// Prefix of a final path of a network file.
const EXTENDED_LENGTH_UNC_PREFIX: &str = r"\\?\UNC\";

/// Why a guide could not be served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GuideError {
    /// The name is not a lowercase word of letters, digits and hyphens.
    InvalidName,

    /// No guide of that name exists in the plugin.
    UnknownName,

    /// The plugin was not found in any searched place.
    PluginNotFound {
        /// The places that were searched, and the layers that could not be built.
        searched: Vec<String>,
    },

    /// The plugin is of a version that does not ship guides, and it has none.
    NotShipped,

    /// The guide is larger than the limit.
    TooLarge {
        /// The size of the guide, in bytes.
        size_bytes: u64,
    },

    /// The file's final path is not below the plugin's `Guides` directory.
    OutsideGuidesDirectory,

    /// The file is not valid UTF-8.
    NotUtf8,

    /// The file system refused the read.
    ReadFailed {
        /// What the file system reported.
        reason: String,
    },
}

impl fmt::Display for GuideError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName => write!(
                formatter,
                "The guide name must be 1 to {MAX_GUIDE_NAME_LENGTH} characters of lowercase \
                    letters, digits and hyphens, and must not start with a hyphen."
            ),
            Self::UnknownName => write!(formatter, "No guide has that name."),
            Self::PluginNotFound { searched } => write!(
                formatter,
                "The UAIP plugin was not found. Searched: {}.",
                searched.join("; ")
            ),
            Self::NotShipped => {
                write!(
                    formatter,
                    "This version of the UAIP plugin ships no guides."
                )
            }
            Self::TooLarge { size_bytes } => write!(
                formatter,
                "The guide is {size_bytes} bytes, over the limit of {MAX_GUIDE_BYTES} bytes."
            ),
            Self::OutsideGuidesDirectory => write!(
                formatter,
                "The guide file is not inside the plugin's Guides directory, so it was not read."
            ),
            Self::NotUtf8 => write!(formatter, "The guide file is not valid UTF-8."),
            Self::ReadFailed { reason } => write!(
                formatter,
                "The guide could not be read: \
                {reason}"
            ),
        }
    }
}

impl std::error::Error for GuideError {}

/// The plugin guides are read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PluginSource {
    /// The plugin directory that was used.
    pub(crate) plugin_directory: PathBuf,

    /// The `VersionName` of the plugin, when its descriptor has a readable one.
    pub(crate) plugin_version: Option<String>,

    /// The other plugin directories found in the same layer.
    pub(crate) other_candidates: Vec<PathBuf>,

    /// Whether the plugin's version is below the lowest one this bridge accepts, or could not
    /// be determined.
    pub(crate) is_version_mismatch: bool,
}

/// One guide in the plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuideSummary {
    /// The guide name, without the file ending.
    pub(crate) name: String,

    /// The size of the file, in bytes.
    pub(crate) size_bytes: u64,
}

/// Whether the text is a valid guide name: `^[a-z0-9][a-z0-9-]{0,63}$`.
///
/// A name of this shape holds no path separator, no dot and no drive letter, so it cannot
/// name anything but a file directly in the `Guides` directory.
pub(crate) fn is_valid_guide_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    let is_lowercase_or_digit =
        |character: char| character.is_ascii_lowercase() || character.is_ascii_digit();
    is_lowercase_or_digit(first)
        && name.len() <= MAX_GUIDE_NAME_LENGTH
        && characters.all(|character| is_lowercase_or_digit(character) || character == '-')
}

/// Find the plugin for a project without starting an editor.
pub(crate) fn locate_plugin(
    uproject_path: &str,
    editor_path: &str,
) -> Result<PluginSource, GuideError> {
    let layer_plan = build_layers(uproject_path, editor_path);
    let discovery = discover_plugin(&layer_plan);
    let Some(FoundPlugin {
        plugin_directory,
        other_candidates,
    }) = discovery.found
    else {
        return Err(GuideError::PluginNotFound {
            searched: discovery.searched,
        });
    };

    let plugin_version = read_plugin_version(&plugin_directory);
    let minimum = embedded_manifest()
        .ok()
        .map(|manifest| manifest.uaip_min_version);
    let is_version_mismatch = minimum
        .as_deref()
        .is_some_and(|minimum_text| is_below_minimum(plugin_version.as_deref(), minimum_text));
    Ok(PluginSource {
        plugin_directory,
        plugin_version,
        other_candidates,
        is_version_mismatch,
    })
}

/// The guides of the plugin, by name.
pub(crate) fn list_guides(plugin_source: &PluginSource) -> Result<Vec<GuideSummary>, GuideError> {
    let guides_directory = find_guides_directory(plugin_source)?;
    let entries = fs::read_dir(&guides_directory).map_err(read_failed)?;
    let mut guides = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let Some(name) = file_name.strip_suffix(GUIDE_FILE_SUFFIX) else {
            continue;
        };
        if !is_valid_guide_name(name) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_file() {
            guides.push(GuideSummary {
                name: name.to_owned(),
                size_bytes: metadata.len(),
            });
        }
    }
    guides.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(guides)
}

/// The `Guides` directory of the plugin, or [`GuideError::NotShipped`] when there is none and the
/// plugin's version is known to come without one. A directory that is missing from any other
/// plugin is left for the caller to fail on.
fn find_guides_directory(plugin_source: &PluginSource) -> Result<PathBuf, GuideError> {
    let guides_directory = plugin_source.plugin_directory.join(GUIDES_DIRECTORY);
    let is_absent = fs::symlink_metadata(&guides_directory)
        .is_err_and(|io_error| io_error.kind() == io::ErrorKind::NotFound);
    if is_absent && is_version_without_guides(plugin_source.plugin_version.as_deref()) {
        return Err(GuideError::NotShipped);
    }
    Ok(guides_directory)
}

/// Whether releases of this plugin version ship no guides. A version that is missing or cannot be
/// parsed is not one of them, because the missing guides may then be a damaged installation.
fn is_version_without_guides(plugin_version: Option<&str>) -> bool {
    plugin_version
        .and_then(|version_text| parse_version(version_text, PLUGIN_VERSION_SUBJECT).ok())
        .is_some_and(|version| version.major < FIRST_MAJOR_VERSION_WITH_GUIDES)
}

/// The text of one guide.
pub(crate) fn read_guide(plugin_source: &PluginSource, name: &str) -> Result<String, GuideError> {
    if !is_valid_guide_name(name) {
        return Err(GuideError::InvalidName);
    }

    let guides_directory = find_guides_directory(plugin_source)?;
    // The base is the final path of the Guides directory, so a Guides directory that is itself
    // a junction is accepted, and nothing else is.
    let base = fs::canonicalize(&guides_directory).map_err(read_failed)?;
    let file_path = guides_directory.join(format!("{name}{GUIDE_FILE_SUFFIX}"));
    let guide_file = File::open(&file_path).map_err(|io_error| {
        if io_error.kind() == io::ErrorKind::NotFound {
            GuideError::UnknownName
        } else {
            read_failed(io_error)
        }
    })?;

    // Judged on the open handle, so the file that is read is the file that was judged.
    let final_path = platform::final_path_of_file(&guide_file).map_err(read_failed)?;
    if !is_inside_directory(&base, &final_path) {
        return Err(GuideError::OutsideGuidesDirectory);
    }

    let metadata = guide_file.metadata().map_err(read_failed)?;
    if !metadata.is_file() {
        return Err(GuideError::UnknownName);
    }
    if metadata.len() > MAX_GUIDE_BYTES {
        return Err(GuideError::TooLarge {
            size_bytes: metadata.len(),
        });
    }

    // One byte more than the limit is read, so a file that grew after the size check is caught.
    let mut bytes = Vec::new();
    guide_file
        .take(MAX_GUIDE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(read_failed)?;
    if bytes.len() as u64 > MAX_GUIDE_BYTES {
        return Err(GuideError::TooLarge {
            size_bytes: bytes.len() as u64,
        });
    }
    let text = String::from_utf8(bytes).map_err(|_| GuideError::NotUtf8)?;
    Ok(text
        .strip_prefix(BYTE_ORDER_MARK)
        .map(str::to_owned)
        .unwrap_or(text))
}

/// Whether `candidate` is below `base`.
///
/// Both paths are put in the same form first: the extended-length prefixes are removed and the
/// case is folded, because the file system ignores it. The base then gets a trailing separator,
/// so that a sibling whose name only starts with the base's name is not accepted.
pub(crate) fn is_inside_directory(base: &Path, candidate: &Path) -> bool {
    let mut base_text = comparable_text(base);
    if !base_text.ends_with('\\') {
        base_text.push('\\');
    }
    comparable_text(candidate).starts_with(&base_text)
}

/// A path in the form [`is_inside_directory`] compares.
fn comparable_text(compared_path: &Path) -> String {
    let text = compared_path.to_string_lossy().replace('/', "\\");
    let without_prefix = if let Some(rest) = text.strip_prefix(EXTENDED_LENGTH_UNC_PREFIX) {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(EXTENDED_LENGTH_PREFIX) {
        rest.to_owned()
    } else {
        text
    };
    without_prefix.to_lowercase()
}

/// Whether the version is below the minimum. A version that is missing or cannot be parsed is
/// reported as below, because the plugin cannot be confirmed to be a supported one.
fn is_below_minimum(plugin_version: Option<&str>, minimum_text: &str) -> bool {
    let Some(plugin_version) = plugin_version else {
        return true;
    };
    let (Ok(actual), Ok(minimum)) = (
        parse_version(plugin_version, PLUGIN_VERSION_SUBJECT),
        parse_version(minimum_text, PLUGIN_VERSION_SUBJECT),
    ) else {
        return true;
    };
    actual < minimum
}

/// The `VersionName` of a plugin, when its descriptor is readable.
fn read_plugin_version(plugin_directory: &Path) -> Option<String> {
    let text = read_descriptor_text(&plugin_directory.join(PLUGIN_DESCRIPTOR_FILE)).ok()?;
    let document: Value = serde_json::from_str(&text).ok()?;
    document
        .get(VERSION_NAME_KEY)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A file system error as a guide error.
fn read_failed(io_error: io::Error) -> GuideError {
    GuideError::ReadFailed {
        reason: io_error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guides::test_support::Scratch;

    /// A source for a plugin directory.
    fn source_of(plugin_directory: PathBuf) -> PluginSource {
        PluginSource {
            plugin_directory,
            plugin_version: None,
            other_candidates: Vec::new(),
            is_version_mismatch: false,
        }
    }

    #[test]
    fn a_name_with_a_separator_or_dots_is_refused() {
        for refused in [
            "",
            "..",
            "../index",
            "..\\index",
            "a/b",
            "a\\b",
            "C:\\index",
            "/etc/passwd",
            "index.md",
            ".hidden",
            "-index",
            "Index",
            "index ",
            "usage\0",
        ] {
            assert!(!is_valid_guide_name(refused), "{refused:?} was accepted");
        }
        assert!(!is_valid_guide_name(&"a".repeat(MAX_GUIDE_NAME_LENGTH + 1)));
        for accepted in ["index", "a", "graph-editing", "0day", "a-"] {
            assert!(is_valid_guide_name(accepted), "{accepted:?} was refused");
        }
        assert!(is_valid_guide_name(&"a".repeat(MAX_GUIDE_NAME_LENGTH)));
    }

    #[test]
    fn a_sibling_directory_with_the_same_prefix_is_outside() {
        let base = Path::new(r"\\?\C:\Project\Plugins\Uaip\Guides");

        assert!(is_inside_directory(
            base,
            Path::new(r"\\?\C:\Project\Plugins\Uaip\Guides\index.md")
        ));
        assert!(is_inside_directory(
            base,
            Path::new(r"c:\project\plugins\uaip\GUIDES\index.md")
        ));
        assert!(!is_inside_directory(
            base,
            Path::new(r"\\?\C:\Project\Plugins\Uaip\Guides-evil\index.md")
        ));
        assert!(!is_inside_directory(
            base,
            Path::new(r"\\?\C:\Project\Plugins\Uaip\Guides")
        ));
        assert!(!is_inside_directory(
            base,
            Path::new(r"\\?\C:\Elsewhere\index.md")
        ));
        assert!(is_inside_directory(
            Path::new(r"\\?\UNC\server\share\Guides"),
            Path::new(r"\\server\share\Guides\index.md")
        ));
    }

    #[test]
    fn guides_are_listed_by_name_and_read_without_the_byte_order_mark() {
        let scratch_directory = Scratch::new();
        scratch_directory.write("Uaip/Guides/usage.md", "usage text");
        scratch_directory.write("Uaip/Guides/index.md", "\u{feff}index text");
        scratch_directory.write("Uaip/Guides/notes.txt", "not a guide");
        scratch_directory.write("Uaip/Guides/Bad Name.md", "not a valid name");
        let plugin_source = source_of(scratch_directory.directory_path.join("Uaip"));

        let guides = list_guides(&plugin_source).expect("the guides are listed");
        let names: Vec<&str> = guides.iter().map(|guide| guide.name.as_str()).collect();
        let index_text = read_guide(&plugin_source, "index");

        assert_eq!(names, ["index", "usage"]);
        assert_eq!(guides[1].size_bytes, "usage text".len() as u64);
        assert_eq!(index_text.as_deref(), Ok("index text"));
    }

    #[test]
    fn a_guide_that_does_not_exist_is_unknown() {
        let scratch_directory = Scratch::new();
        scratch_directory.write("Uaip/Guides/index.md", "index text");
        let plugin_source = source_of(scratch_directory.directory_path.join("Uaip"));

        assert_eq!(
            read_guide(&plugin_source, "missing"),
            Err(GuideError::UnknownName)
        );
        assert_eq!(
            read_guide(&plugin_source, "../index"),
            Err(GuideError::InvalidName)
        );
    }

    #[test]
    fn missing_guides_are_expected_only_of_a_version_that_ships_none() {
        let scratch_directory = Scratch::new();
        let mut plugin_source = source_of(scratch_directory.plugin("Uaip", "1.3.1"));

        for version_without_guides in ["1.3.0", "1.3.1", "1.9"] {
            plugin_source.plugin_version = Some(version_without_guides.to_owned());
            assert_eq!(list_guides(&plugin_source), Err(GuideError::NotShipped));
            assert_eq!(
                read_guide(&plugin_source, "index"),
                Err(GuideError::NotShipped)
            );
            assert_eq!(
                read_guide(&plugin_source, "../index"),
                Err(GuideError::InvalidName)
            );
        }
        for other_version in [Some("2.0.0"), Some("not a version"), None] {
            plugin_source.plugin_version = other_version.map(str::to_owned);
            assert!(matches!(
                list_guides(&plugin_source),
                Err(GuideError::ReadFailed { .. })
            ));
            assert!(matches!(
                read_guide(&plugin_source, "index"),
                Err(GuideError::ReadFailed { .. })
            ));
        }
    }

    #[test]
    fn a_guide_over_the_size_limit_is_refused() {
        let scratch_directory = Scratch::new();
        scratch_directory.write(
            "Uaip/Guides/huge.md",
            &"x".repeat(MAX_GUIDE_BYTES as usize + 1),
        );
        scratch_directory.write(
            "Uaip/Guides/exact.md",
            &"x".repeat(MAX_GUIDE_BYTES as usize),
        );
        let plugin_source = source_of(scratch_directory.directory_path.join("Uaip"));

        assert_eq!(
            read_guide(&plugin_source, "huge"),
            Err(GuideError::TooLarge {
                size_bytes: MAX_GUIDE_BYTES + 1
            })
        );
        assert!(read_guide(&plugin_source, "exact").is_ok());
    }

    #[test]
    fn a_guide_that_is_not_utf8_is_refused() {
        let scratch_directory = Scratch::new();
        let guide_path = scratch_directory.write("Uaip/Guides/binary.md", "");
        fs::write(&guide_path, [0xff_u8, 0xfe, 0x00]).expect("the file is written");
        let plugin_source = source_of(scratch_directory.directory_path.join("Uaip"));

        assert_eq!(
            read_guide(&plugin_source, "binary"),
            Err(GuideError::NotUtf8)
        );
    }

    #[test]
    fn a_version_below_the_minimum_or_unknown_is_a_mismatch() {
        assert!(is_below_minimum(Some("1.2.9"), "1.3.0"));
        assert!(is_below_minimum(None, "1.3.0"));
        assert!(is_below_minimum(Some("not a version"), "1.3.0"));
        assert!(!is_below_minimum(Some("1.3.0"), "1.3.0"));
        assert!(!is_below_minimum(Some("2.0.0"), "1.3.0"));
    }

    #[test]
    fn the_plugin_is_found_from_the_project_and_its_version_is_read() {
        let scratch_directory = Scratch::new();
        let uproject = scratch_directory.write("project/Game.uproject", "{}");
        let plugin_directory = scratch_directory.plugin("project/Plugins/Uaip", "2.0.0");

        let plugin_source =
            locate_plugin(&uproject.to_string_lossy(), "").expect("the plugin is found");

        assert_eq!(plugin_source.plugin_directory, plugin_directory);
        assert_eq!(plugin_source.plugin_version.as_deref(), Some("2.0.0"));
        assert!(!plugin_source.is_version_mismatch);
    }

    #[test]
    fn a_missing_plugin_reports_where_it_looked() {
        let scratch_directory = Scratch::new();
        let uproject = scratch_directory.write("project/Game.uproject", "{}");

        let guide_error =
            locate_plugin(&uproject.to_string_lossy(), "").expect_err("no plugin exists");

        match guide_error {
            GuideError::PluginNotFound { searched } => {
                assert!(searched[0].starts_with("project plugins"));
            }
            other => panic!("unexpected error: {other}"),
        }
    }
}
