//! Version compatibility between the bridge and the UAIP plugin.
//!
//! Two independent directions are checked against the same ordering:
//!
//! - the bridge validates the plugin it connected to, against the manifest embedded in the
//!   executable (`uaip_min_version` / `uaip_max_major`);
//! - the bridge validates itself against the floor the plugin declares in its HealthCheck
//!   response (`MinBridgeVersion`). That floor cannot come from anything shipped with the
//!   bridge, because a bundled floor would always match the bundled version.
//!
//! This module only compares versions. Where the three-state result of a check is cached is
//! decided by the lifecycle code.
//!
//! Versions are compared by Semantic Versioning precedence: the numeric core first, then a
//! version with a pre-release part sorts below the same core without one, and build metadata
//! is ignored.

use std::cmp::Ordering;
use std::fmt;

use serde::Deserialize;

/// The manifest embedded in the executable.
const EMBEDDED_MANIFEST_JSON: &str = include_str!("../../compatibility.json");

/// Subject name used in errors about the plugin's version.
const UAIP_SUBJECT: &str = "UAIP";

/// Subject name used in errors about the bridge's own version.
const BRIDGE_SUBJECT: &str = "Bridge";

/// Subject name used in errors about the floor the plugin declares for the bridge.
const DECLARED_MINIMUM_BRIDGE_SUBJECT: &str = "UAIP-declared minimum bridge";

/// Prefix a version string may start with.
const VERSION_PREFIX: char = 'v';

/// Character that starts the build metadata of a version string.
const BUILD_METADATA_SEPARATOR: char = '+';

/// Character that starts the pre-release part of a version string.
const PRE_RELEASE_SEPARATOR: char = '-';

/// Character that separates the components of the numeric core and the pre-release identifiers.
const COMPONENT_SEPARATOR: char = '.';

/// Number of numeric components in the core of a version (major, minor, patch).
const CORE_COMPONENT_COUNT: usize = 3;

/// Why a compatibility check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompatibilityError {
    /// A version string is empty.
    EmptyVersion {
        /// Whose version it is ("UAIP", "Bridge", ...).
        subject: &'static str,
    },

    /// A version string cannot be parsed. The text of the string is not included.
    UnparseableVersion {
        /// Whose version it is.
        subject: &'static str,
    },

    /// The manifest is not valid. The check fails closed.
    ManifestBroken,

    /// The plugin's version is below the manifest's floor.
    UaipBelowMinimum {
        /// The version the plugin reported.
        actual: String,

        /// The floor.
        minimum: String,
    },

    /// The plugin's major version is above the manifest's ceiling.
    UaipMajorTooNew {
        /// The version the plugin reported.
        actual: String,

        /// The major version of `actual`.
        major: u64,

        /// The highest major version the manifest accepts.
        maximum_major: u64,
    },

    /// The bridge's version is below the floor the plugin declares.
    BridgeBelowMinimum {
        /// The bridge's version.
        actual: String,

        /// The floor the plugin declared.
        minimum: String,
    },
}

impl fmt::Display for CompatibilityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompatibilityError::EmptyVersion { subject } => {
                write!(formatter, "{subject} version string is empty")
            }
            CompatibilityError::UnparseableVersion { subject } => {
                write!(formatter, "{subject} returned an unparseable version")
            }
            CompatibilityError::ManifestBroken => write!(
                formatter,
                "the compatibility manifest embedded in this executable is not valid; \
reinstall the bridge from the official release"
            ),
            CompatibilityError::UaipBelowMinimum { actual, minimum } => write!(
                formatter,
                "UAIP version {actual:?} is below the minimum required {minimum:?}. Please \
upgrade the UAIP plugin."
            ),
            CompatibilityError::UaipMajorTooNew {
                actual,
                major,
                maximum_major,
            } => write!(
                formatter,
                "UAIP version {actual:?} has major version {major}, which exceeds the maximum \
supported major {maximum_major}. Update the MCP Bridge to a version that supports UAIP {major}.x."
            ),
            CompatibilityError::BridgeBelowMinimum { actual, minimum } => write!(
                formatter,
                "This MCP Bridge is version {actual:?}, which is below the minimum {minimum:?} \
required by the connected UAIP plugin. Update the MCP Bridge to a version that supports this \
UAIP release."
            ),
        }
    }
}

impl std::error::Error for CompatibilityError {}

/// One dot-separated identifier of a pre-release part.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PreReleaseIdentifier {
    /// An identifier made only of digits, compared as a number.
    Numeric(u64),

    /// An identifier that contains a letter or a hyphen, compared as text.
    Alphanumeric(String),
}

impl Ord for PreReleaseIdentifier {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PreReleaseIdentifier::Numeric(left), PreReleaseIdentifier::Numeric(right)) => {
                left.cmp(right)
            }
            // A numeric identifier sorts below an alphanumeric one.
            (PreReleaseIdentifier::Numeric(_), PreReleaseIdentifier::Alphanumeric(_)) => {
                Ordering::Less
            }
            (PreReleaseIdentifier::Alphanumeric(_), PreReleaseIdentifier::Numeric(_)) => {
                Ordering::Greater
            }
            (
                PreReleaseIdentifier::Alphanumeric(left),
                PreReleaseIdentifier::Alphanumeric(right),
            ) => left.cmp(right),
        }
    }
}

impl PartialOrd for PreReleaseIdentifier {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A parsed version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Version {
    /// The major number.
    pub(crate) major: u64,

    /// The minor number (0 when the string has none).
    pub(crate) minor: u64,

    /// The patch number (0 when the string has none).
    pub(crate) patch: u64,

    /// The dot-separated identifiers of the pre-release part; empty for a release.
    pre_release: Vec<PreReleaseIdentifier>,
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let core =
            (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if core != Ordering::Equal {
            return core;
        }
        match (self.pre_release.is_empty(), other.pre_release.is_empty()) {
            (true, true) => Ordering::Equal,
            // A version with a pre-release part sorts below the release.
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => self.pre_release.cmp(&other.pre_release),
        }
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Whether the text is a non-empty run of ASCII letters, digits and hyphens.
fn is_valid_identifier(identifier: &str) -> bool {
    !identifier.is_empty()
        && identifier
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
}

/// Parse a version string: one to three numeric components, then an optional `-pre.release`
/// and an optional `+build`. A leading `v` is accepted. Surrounding whitespace is ignored.
pub(crate) fn parse_version(
    text: &str,
    subject: &'static str,
) -> Result<Version, CompatibilityError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(CompatibilityError::EmptyVersion { subject });
    }
    let unparseable = CompatibilityError::UnparseableVersion { subject };

    let without_prefix = trimmed.strip_prefix(VERSION_PREFIX).unwrap_or(trimmed);
    let without_build = without_prefix
        .split(BUILD_METADATA_SEPARATOR)
        .next()
        .unwrap_or_default();
    let has_build_metadata = without_build.len() != without_prefix.len();
    if has_build_metadata
        && !is_valid_identifier(
            &without_prefix[without_build.len() + BUILD_METADATA_SEPARATOR.len_utf8()..]
                .replace(COMPONENT_SEPARATOR, "-"),
        )
    {
        return Err(unparseable);
    }

    let (core_text, pre_release_text) = match without_build.split_once(PRE_RELEASE_SEPARATOR) {
        Some((core_part, pre_release_part)) => (core_part, Some(pre_release_part)),
        None => (without_build, None),
    };

    let mut numbers = [0_u64; CORE_COMPONENT_COUNT];
    let components: Vec<&str> = core_text.split(COMPONENT_SEPARATOR).collect();
    if components.is_empty() || components.len() > CORE_COMPONENT_COUNT {
        return Err(unparseable);
    }
    for (slot, component) in numbers.iter_mut().zip(&components) {
        if component.is_empty()
            || !component
                .chars()
                .all(|character| character.is_ascii_digit())
        {
            return Err(unparseable);
        }
        *slot = component.parse().map_err(|_| unparseable.clone())?;
    }

    let mut pre_release = Vec::new();
    if let Some(pre_release_text) = pre_release_text {
        for identifier in pre_release_text.split(COMPONENT_SEPARATOR) {
            if !is_valid_identifier(identifier) {
                return Err(unparseable);
            }
            if identifier
                .chars()
                .all(|character| character.is_ascii_digit())
            {
                pre_release.push(PreReleaseIdentifier::Numeric(
                    identifier.parse().map_err(|_| unparseable.clone())?,
                ));
            } else {
                pre_release.push(PreReleaseIdentifier::Alphanumeric(identifier.to_owned()));
            }
        }
    }

    Ok(Version {
        major: numbers[0],
        minor: numbers[1],
        patch: numbers[2],
        pre_release,
    })
}

/// The compatibility manifest.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct CompatibilityManifest {
    /// The lowest UAIP version this bridge accepts.
    pub(crate) uaip_min_version: String,

    /// The highest UAIP major version this bridge accepts, or `None` for no upper bound.
    #[serde(default)]
    pub(crate) uaip_max_major: Option<u64>,
}

/// Parse a manifest. Anything that is not a valid manifest is an error, so that a damaged
/// manifest never turns the check off.
pub(crate) fn parse_manifest(json: &str) -> Result<CompatibilityManifest, CompatibilityError> {
    let compatibility_manifest: CompatibilityManifest =
        serde_json::from_str(json).map_err(|_| CompatibilityError::ManifestBroken)?;
    parse_version(&compatibility_manifest.uaip_min_version, UAIP_SUBJECT)
        .map_err(|_| CompatibilityError::ManifestBroken)?;
    Ok(compatibility_manifest)
}

/// The manifest embedded in this executable.
pub(crate) fn embedded_manifest() -> Result<CompatibilityManifest, CompatibilityError> {
    parse_manifest(EMBEDDED_MANIFEST_JSON)
}

/// The text of the manifest embedded in this executable, as it is written next to a deployment.
pub(crate) fn embedded_manifest_text() -> &'static str {
    EMBEDDED_MANIFEST_JSON
}

/// This bridge's own version.
pub(crate) fn bridge_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Validate the version the plugin reported against the manifest's constraints.
pub(crate) fn check_uaip_version(
    uaip_version: &str,
    compatibility_manifest: &CompatibilityManifest,
) -> Result<(), CompatibilityError> {
    let actual = parse_version(uaip_version, UAIP_SUBJECT)?;

    let minimum = parse_version(&compatibility_manifest.uaip_min_version, UAIP_SUBJECT)?;
    if actual < minimum {
        return Err(CompatibilityError::UaipBelowMinimum {
            actual: uaip_version.to_owned(),
            minimum: compatibility_manifest.uaip_min_version.clone(),
        });
    }

    let exceeded_maximum_major = compatibility_manifest
        .uaip_max_major
        .filter(|&maximum_major| actual.major > maximum_major);
    if let Some(maximum_major) = exceeded_maximum_major {
        return Err(CompatibilityError::UaipMajorTooNew {
            actual: uaip_version.to_owned(),
            major: actual.major,
            maximum_major,
        });
    }
    Ok(())
}

/// Validate this bridge's own version against the floor the plugin declares.
///
/// `None` means the plugin declared no floor (it predates the field or has nothing to
/// require), and the check passes. An empty string is not "no floor".
pub(crate) fn check_bridge_version(
    bridge_version: &str,
    minimum_bridge_version: Option<&str>,
) -> Result<(), CompatibilityError> {
    let Some(minimum_text) = minimum_bridge_version else {
        return Ok(());
    };

    let actual = parse_version(bridge_version, BRIDGE_SUBJECT)?;
    let minimum = parse_version(minimum_text, DECLARED_MINIMUM_BRIDGE_SUBJECT)?;
    if actual < minimum {
        return Err(CompatibilityError::BridgeBelowMinimum {
            actual: bridge_version.to_owned(),
            minimum: minimum_text.to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parse a version that the test expects to be valid.
    fn version(text: &str) -> Version {
        parse_version(text, "test").expect("the version parses")
    }

    #[test]
    fn embedded_manifest_is_valid_and_has_the_provisional_floor() {
        let compatibility_manifest = embedded_manifest().expect("the embedded manifest is valid");
        assert_eq!(compatibility_manifest.uaip_min_version, "1.3.0");
        assert_eq!(compatibility_manifest.uaip_max_major, None);
    }

    #[test]
    fn the_bridge_version_parses() {
        assert!(parse_version(bridge_version(), BRIDGE_SUBJECT).is_ok());
    }

    #[test]
    fn versions_are_ordered_by_semver_precedence() {
        assert!(version("1.2.0") < version("1.10.0"));
        assert!(version("2.0.0-dev") < version("2.0.0"));
        assert!(version("2.0.0-rc.1") < version("2.0.0-rc.2"));
        assert!(version("2.0.0-rc.2") < version("2.0.0-rc.10"));
        assert!(version("2.0.0-1") < version("2.0.0-alpha"));
        assert_eq!(version("1.3.1+build5"), version("1.3.1"));
        assert_eq!(version("v1.2"), version("1.2.0"));
    }

    #[test]
    fn unparseable_versions_are_refused_without_echoing_the_text() {
        for text in [
            "", "  ", "abc", "1.2.3.4", "1..2", "1.2.x", "1.2.3-", "1.2.3+", "-1",
        ] {
            let compatibility_error =
                parse_version(text, UAIP_SUBJECT).expect_err("the text is not a valid version");
            assert!(!compatibility_error.to_string().contains("abc"), "{text:?}");
        }
    }

    #[test]
    fn uaip_check_applies_floor_and_ceiling() {
        let compatibility_manifest = CompatibilityManifest {
            uaip_min_version: "1.3.0".to_owned(),
            uaip_max_major: Some(2),
        };
        assert_eq!(check_uaip_version("1.3.0", &compatibility_manifest), Ok(()));
        assert_eq!(check_uaip_version("2.9.9", &compatibility_manifest), Ok(()));
        assert!(matches!(
            check_uaip_version("1.2.9", &compatibility_manifest),
            Err(CompatibilityError::UaipBelowMinimum { .. })
        ));
        assert!(matches!(
            check_uaip_version("3.0.0", &compatibility_manifest),
            Err(CompatibilityError::UaipMajorTooNew { major: 3, .. })
        ));
        assert!(matches!(
            check_uaip_version("", &compatibility_manifest),
            Err(CompatibilityError::EmptyVersion { .. })
        ));
    }

    #[test]
    fn bridge_check_passes_without_a_floor_and_fails_below_it() {
        assert_eq!(check_bridge_version("2.0.0", None), Ok(()));
        assert_eq!(check_bridge_version("2.0.0", Some("1.1.0")), Ok(()));
        assert!(matches!(
            check_bridge_version("1.0.0", Some("1.1.0")),
            Err(CompatibilityError::BridgeBelowMinimum { .. })
        ));
        assert!(matches!(
            check_bridge_version("2.0.0", Some("")),
            Err(CompatibilityError::EmptyVersion { .. })
        ));
    }

    #[test]
    fn a_damaged_manifest_fails_closed() {
        for json in [
            "",
            "{}",
            "[]",
            r#"{"uaip_min_version": 3}"#,
            r#"{"uaip_min_version": "x"}"#,
            r#"{"uaip_min_version": "1.0.0", "uaip_max_major": "a"}"#,
        ] {
            assert_eq!(
                parse_manifest(json),
                Err(CompatibilityError::ManifestBroken),
                "{json}"
            );
        }
    }
}
