//! The `version` command: the bridge's own version, the commit it was built from, the
//! compatibility manifest embedded in it, and whether the copy next to the deployed executable
//! agrees with that manifest.
//!
//! The install self-check runs this command on the executable it just placed, so it must work
//! with no arguments and without any file next to the executable.

use std::fs;
use std::path::Path;

use crate::cli::arguments::parse_common_arguments;
use crate::cli::exit_code::CliExitCode;
use crate::config::compat::{
    bridge_version, embedded_manifest, parse_manifest, CompatibilityManifest,
};

/// The name of the compatibility manifest file next to the deployed executable.
pub(crate) const COMPATIBILITY_FILE_NAME: &str = "compatibility.json";

/// The commit the executable was built from, as the build environment set it.
const BUILD_COMMIT: Option<&str> = option_env!("UAIP_BRIDGE_BUILD_COMMIT");

/// What is printed when the build did not record a commit.
const UNKNOWN_BUILD_COMMIT: &str = "unknown";

/// What is said about a manifest file whose content is not a valid manifest.
const INVALID_COPY_DETAIL: &str = "its content is not a valid compatibility manifest";

/// How the manifest file next to the executable compares with the embedded one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompatibilityCopy {
    /// There is no manifest file next to the executable.
    Missing,

    /// The file holds the same constraints as the embedded manifest.
    Matches,

    /// The file holds other constraints.
    Differs {
        /// What the file holds.
        copy: CompatibilityManifest,
    },

    /// The file could not be read or is not a valid manifest.
    Unreadable {
        /// Why it could not be used.
        detail: String,
    },
}

/// Run `version`; returns the exit code. Only `--dest` is used: it names the folder whose
/// manifest copy is compared, and the folder of the running executable is used otherwise.
pub(crate) fn run_version(arguments: &[String], executable_path: &Path) -> CliExitCode {
    let common_arguments = match parse_common_arguments(arguments) {
        Ok(common_arguments) => common_arguments,
        Err(argument_error) => {
            eprintln!("{argument_error}");
            return CliExitCode::MissingPrecondition;
        }
    };

    let embedded = match embedded_manifest() {
        Ok(embedded) => embedded,
        Err(compatibility_error) => {
            eprintln!("The embedded compatibility manifest is broken: {compatibility_error}");
            return CliExitCode::Unexpected;
        }
    };
    let folder = common_arguments
        .destination
        .or_else(|| executable_path.parent().map(Path::to_path_buf));
    let compatibility_copy = match folder {
        Some(folder) => compare_compatibility_copy(&embedded, &folder),
        None => CompatibilityCopy::Missing,
    };
    for line in version_lines(&embedded, &compatibility_copy) {
        println!("{line}");
    }
    CliExitCode::Success
}

/// The lines `version` prints.
pub(crate) fn version_lines(
    embedded: &CompatibilityManifest,
    compatibility_copy: &CompatibilityCopy,
) -> Vec<String> {
    let max_major = embedded
        .uaip_max_major
        .map_or_else(|| "none".to_owned(), |major| major.to_string());
    let mut lines = vec![
        format!("uaip-mcp-bridge {}", bridge_version()),
        format!(
            "build commit: {}",
            BUILD_COMMIT.unwrap_or(UNKNOWN_BUILD_COMMIT)
        ),
        format!(
            "compatibility: UAIP {} or later, up to major version {max_major}",
            embedded.uaip_min_version
        ),
    ];
    match compatibility_copy {
        CompatibilityCopy::Missing => lines.push(format!(
            "{COMPATIBILITY_FILE_NAME} next to the executable: not found (the embedded manifest \
             is used)"
        )),
        CompatibilityCopy::Matches => lines.push(format!(
            "{COMPATIBILITY_FILE_NAME} next to the executable: matches the embedded manifest"
        )),
        CompatibilityCopy::Differs { copy } => lines.push(format!(
            "{COMPATIBILITY_FILE_NAME} next to the executable: DIFFERS (UAIP {} or later); \
             run repair to replace it",
            copy.uaip_min_version
        )),
        CompatibilityCopy::Unreadable { detail } => lines.push(format!(
            "{COMPATIBILITY_FILE_NAME} next to the executable: cannot be used ({detail}); \
             run repair to replace it"
        )),
    }
    lines
}

/// Compare the manifest file in a folder with the embedded manifest.
pub(crate) fn compare_compatibility_copy(
    embedded: &CompatibilityManifest,
    folder: &Path,
) -> CompatibilityCopy {
    let copy_path = folder.join(COMPATIBILITY_FILE_NAME);
    if !copy_path.exists() {
        return CompatibilityCopy::Missing;
    }

    let content = match fs::read_to_string(&copy_path) {
        Ok(content) => content,
        Err(io_error) => {
            return CompatibilityCopy::Unreadable {
                detail: io_error.to_string(),
            }
        }
    };
    match parse_manifest(&content) {
        Ok(copy) if copy == *embedded => CompatibilityCopy::Matches,
        Ok(copy) => CompatibilityCopy::Differs { copy },
        // The parse error speaks about the embedded manifest, which is not the one that is broken.
        Err(_) => CompatibilityCopy::Unreadable {
            detail: INVALID_COPY_DETAIL.to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guides::test_support::Scratch;

    fn embedded() -> CompatibilityManifest {
        embedded_manifest().expect("the embedded manifest is valid")
    }

    #[test]
    fn a_missing_copy_is_reported_as_missing() {
        let scratch_directory = Scratch::new();

        assert_eq!(
            compare_compatibility_copy(&embedded(), &scratch_directory.directory_path),
            CompatibilityCopy::Missing
        );
    }

    #[test]
    fn an_identical_copy_matches_and_a_changed_one_differs() {
        let scratch_directory = Scratch::new();
        let compatibility_manifest = embedded();
        scratch_directory.write(
            COMPATIBILITY_FILE_NAME,
            &format!(
                "{{\"uaip_min_version\": \"{}\", \"uaip_max_major\": {}}}",
                compatibility_manifest.uaip_min_version,
                compatibility_manifest
                    .uaip_max_major
                    .map_or_else(|| "null".to_owned(), |major| major.to_string())
            ),
        );
        assert_eq!(
            compare_compatibility_copy(&compatibility_manifest, &scratch_directory.directory_path),
            CompatibilityCopy::Matches
        );

        scratch_directory.write(
            COMPATIBILITY_FILE_NAME,
            "{\"uaip_min_version\": \"99.0.0\", \"uaip_max_major\": null}",
        );
        assert!(matches!(
            compare_compatibility_copy(&compatibility_manifest, &scratch_directory.directory_path),
            CompatibilityCopy::Differs { .. }
        ));
    }

    #[test]
    fn a_broken_copy_is_unreadable_not_a_match() {
        let scratch_directory = Scratch::new();
        scratch_directory.write(COMPATIBILITY_FILE_NAME, "{ not json");

        assert!(matches!(
            compare_compatibility_copy(&embedded(), &scratch_directory.directory_path),
            CompatibilityCopy::Unreadable { .. }
        ));
    }

    #[test]
    fn the_lines_name_the_version_the_commit_and_the_copy_state() {
        let lines = version_lines(&embedded(), &CompatibilityCopy::Missing);

        assert!(lines[0].starts_with("uaip-mcp-bridge "));
        assert!(lines[0].ends_with(bridge_version()));
        assert!(lines[1].starts_with("build commit: "));
        assert!(lines[2].starts_with("compatibility: "));
        assert!(lines[3].contains("not found"));
    }

    #[test]
    fn a_differing_copy_is_called_out() {
        let copy = CompatibilityManifest {
            uaip_min_version: "9.9.9".to_owned(),
            uaip_max_major: None,
        };

        let lines = version_lines(&embedded(), &CompatibilityCopy::Differs { copy });

        assert!(lines[3].contains("DIFFERS"));
        assert!(lines[3].contains("9.9.9"));
    }
}
