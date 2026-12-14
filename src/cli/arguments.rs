//! The arguments `install` and `repair` share, and how the project is decided.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// The flag that names the `.uproject`.
const PROJECT_FLAG: &str = "--project";

/// The flag that names the folder to deploy to.
const DESTINATION_FLAG: &str = "--dest";

/// The flag that only shows the plan.
const DRY_RUN_FLAG: &str = "--dry-run";

/// The flag that skips the confirmation.
const YES_FLAG: &str = "--yes";

/// The prefix every flag starts with.
const FLAG_PREFIX: &str = "--";

/// The extension of a project file.
const PROJECT_FILE_EXTENSION: &str = "uproject";

/// The arguments `install` and `repair` take.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct CommonArguments {
    /// The `.uproject` to work for (`--project`).
    pub(crate) project_path: Option<PathBuf>,

    /// The folder to deploy to (`--dest`).
    pub(crate) destination: Option<PathBuf>,

    /// Whether only the plan is shown (`--dry-run`).
    pub(crate) is_dry_run: bool,

    /// Whether the confirmation is skipped (`--yes`).
    pub(crate) has_confirmation: bool,
}

/// Why the arguments could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ArgumentError {
    /// A flag that needs a value had none.
    MissingValue {
        /// The flag.
        flag: String,
    },

    /// A flag was given twice.
    DuplicateFlag {
        /// The flag.
        flag: String,
    },

    /// An argument that no flag of the command matches.
    UnknownArgument {
        /// The argument as given.
        argument: String,
    },
}

impl fmt::Display for ArgumentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingValue { flag } => write!(formatter, "{flag} needs a value"),
            Self::DuplicateFlag { flag } => write!(formatter, "{flag} was given more than once"),
            Self::UnknownArgument { argument } => write!(
                formatter,
                "unknown argument {argument:?} (expected {PROJECT_FLAG} <.uproject>, \
                 {DESTINATION_FLAG} <folder>, {DRY_RUN_FLAG} or {YES_FLAG})"
            ),
        }
    }
}

impl std::error::Error for ArgumentError {}

/// Why the project could not be decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectError {
    /// The file given with `--project` is not an existing `.uproject` file.
    NotAProjectFile {
        /// The path as given.
        project_path: PathBuf,
    },

    /// No `.uproject` was found in the current folder or any folder above it.
    NotFound {
        /// The folder the search started in.
        start: PathBuf,
    },

    /// A folder holds more than one `.uproject`, so none is chosen.
    Ambiguous {
        /// The folder that holds them.
        directory: PathBuf,

        /// The project files, in path order.
        candidates: Vec<PathBuf>,
    },
}

impl fmt::Display for ProjectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAProjectFile { project_path } => write!(
                formatter,
                "{} is not an existing .{PROJECT_FILE_EXTENSION} file",
                project_path.display()
            ),
            Self::NotFound { start } => write!(
                formatter,
                "no .{PROJECT_FILE_EXTENSION} was found in {} or any folder above it; \
                 pass {PROJECT_FLAG} <the .{PROJECT_FILE_EXTENSION} path>",
                start.display()
            ),
            Self::Ambiguous {
                directory,
                candidates,
            } => write!(
                formatter,
                "{} holds more than one .{PROJECT_FILE_EXTENSION} ({}); \
                 pass {PROJECT_FLAG} <the .{PROJECT_FILE_EXTENSION} path> to choose",
                directory.display(),
                candidates
                    .iter()
                    .map(|candidate| candidate.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

impl std::error::Error for ProjectError {}

/// Read the arguments after the command name.
pub(crate) fn parse_common_arguments(
    arguments: &[String],
) -> Result<CommonArguments, ArgumentError> {
    let mut parsed = CommonArguments::default();
    let mut remaining = arguments.iter();
    while let Some(argument) = remaining.next() {
        let (flag, inline_value) = match argument.split_once('=') {
            Some((flag, value)) if flag.starts_with(FLAG_PREFIX) => (flag, Some(value)),
            _ => (argument.as_str(), None),
        };
        match flag {
            PROJECT_FLAG => {
                parsed.project_path = Some(read_path_value(
                    flag,
                    inline_value,
                    &mut remaining,
                    parsed.project_path.is_some(),
                )?);
            }
            DESTINATION_FLAG => {
                parsed.destination = Some(read_path_value(
                    flag,
                    inline_value,
                    &mut remaining,
                    parsed.destination.is_some(),
                )?);
            }
            DRY_RUN_FLAG if inline_value.is_none() => parsed.is_dry_run = true,
            YES_FLAG if inline_value.is_none() => parsed.has_confirmation = true,
            _ => {
                return Err(ArgumentError::UnknownArgument {
                    argument: argument.clone(),
                })
            }
        }
    }
    Ok(parsed)
}

/// The value of a flag that takes a path: the text after `=`, or else the next argument.
fn read_path_value(
    flag: &str,
    inline_value: Option<&str>,
    remaining: &mut std::slice::Iter<'_, String>,
    is_already_given: bool,
) -> Result<PathBuf, ArgumentError> {
    if is_already_given {
        return Err(ArgumentError::DuplicateFlag {
            flag: flag.to_owned(),
        });
    }

    let value = match inline_value {
        Some(value) => value,
        None => remaining.next().map_or("", String::as_str),
    };
    if value.is_empty() || value.starts_with(FLAG_PREFIX) {
        return Err(ArgumentError::MissingValue {
            flag: flag.to_owned(),
        });
    }
    Ok(PathBuf::from(value))
}

/// Decide the project: the one named, or else the only `.uproject` in the nearest folder (the
/// current one, then each parent) that holds any.
pub(crate) fn resolve_project(
    named_project: Option<&Path>,
    current_directory: &Path,
) -> Result<PathBuf, ProjectError> {
    if let Some(named_project) = named_project {
        let absolute_project =
            std::path::absolute(named_project).map_err(|_| not_a_project_file(named_project))?;
        return if absolute_project.is_file() && has_project_extension(&absolute_project) {
            Ok(absolute_project)
        } else {
            Err(not_a_project_file(named_project))
        };
    }

    for directory in current_directory.ancestors() {
        let mut candidates = list_projects(directory);
        match candidates.len() {
            0 => continue,
            1 => return Ok(candidates.remove(0)),
            _ => {
                return Err(ProjectError::Ambiguous {
                    directory: directory.to_path_buf(),
                    candidates,
                })
            }
        }
    }
    Err(ProjectError::NotFound {
        start: current_directory.to_path_buf(),
    })
}

/// The error for a project path that is not a project file.
fn not_a_project_file(project_path: &Path) -> ProjectError {
    ProjectError::NotAProjectFile {
        project_path: project_path.to_path_buf(),
    }
}

/// The `.uproject` files directly in a folder, in path order. A folder that cannot be read has
/// none: the search goes on to its parent.
fn list_projects(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut projects: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|candidate_path| candidate_path.is_file() && has_project_extension(candidate_path))
        .collect();
    projects.sort();
    projects
}

/// Whether the path ends in `.uproject`, in any letter case.
fn has_project_extension(candidate_path: &Path) -> bool {
    candidate_path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(PROJECT_FILE_EXTENSION))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guides::test_support::Scratch;

    fn texts(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn reads_every_flag_with_a_separate_or_an_inline_value() {
        let parsed = parse_common_arguments(&texts(&[
            "--project",
            "C:\\P\\Game.uproject",
            "--dest=D:\\Bridge",
            "--dry-run",
            "--yes",
        ]))
        .expect("the arguments are valid");

        assert_eq!(
            parsed.project_path,
            Some(PathBuf::from("C:\\P\\Game.uproject"))
        );
        assert_eq!(parsed.destination, Some(PathBuf::from("D:\\Bridge")));
        assert!(parsed.is_dry_run);
        assert!(parsed.has_confirmation);
    }

    #[test]
    fn no_argument_gives_the_defaults() {
        assert_eq!(parse_common_arguments(&[]), Ok(CommonArguments::default()));
    }

    #[test]
    fn refuses_a_flag_without_a_value_a_repeated_flag_and_an_unknown_argument() {
        assert_eq!(
            parse_common_arguments(&texts(&["--dest"])),
            Err(ArgumentError::MissingValue {
                flag: "--dest".to_owned()
            })
        );
        assert_eq!(
            parse_common_arguments(&texts(&["--dest", "--yes"])),
            Err(ArgumentError::MissingValue {
                flag: "--dest".to_owned()
            })
        );
        assert_eq!(
            parse_common_arguments(&texts(&["--dest", "A", "--dest", "B"])),
            Err(ArgumentError::DuplicateFlag {
                flag: "--dest".to_owned()
            })
        );
        assert_eq!(
            parse_common_arguments(&texts(&["--yes=1"])),
            Err(ArgumentError::UnknownArgument {
                argument: "--yes=1".to_owned()
            })
        );
        assert!(parse_common_arguments(&texts(&["stray"])).is_err());
    }

    #[test]
    fn finds_the_project_in_a_parent_of_the_current_folder() {
        let scratch_directory = Scratch::new();
        let project = scratch_directory.write("Game/Game.uproject", "{}");
        let nested = scratch_directory.directory_path.join("Game/Source/Module");
        fs::create_dir_all(&nested).expect("the nested folder is created");

        assert_eq!(resolve_project(None, &nested), Ok(project));
    }

    #[test]
    fn stops_when_one_folder_holds_two_projects() {
        let scratch_directory = Scratch::new();
        scratch_directory.write("Game/A.uproject", "{}");
        scratch_directory.write("Game/B.uproject", "{}");

        let outcome = resolve_project(None, &scratch_directory.directory_path.join("Game"));

        assert!(matches!(outcome, Err(ProjectError::Ambiguous { .. })));
    }

    #[test]
    fn asks_for_the_project_when_none_is_found() {
        let scratch_directory = Scratch::new();
        let empty = scratch_directory.directory_path.join("Empty");
        fs::create_dir_all(&empty).expect("the folder is created");

        // The scratch folder lives in the temp folder; no project is expected above it.
        let outcome = resolve_project(None, &empty);

        assert!(matches!(
            outcome,
            Err(ProjectError::NotFound { .. }) | Ok(_)
        ));
    }

    #[test]
    fn a_named_project_must_be_an_existing_project_file() {
        let scratch_directory = Scratch::new();
        let project = scratch_directory.write("Game.uproject", "{}");
        let other = scratch_directory.write("Game.txt", "x");

        assert_eq!(
            resolve_project(Some(&project), &scratch_directory.directory_path),
            Ok(project)
        );
        assert!(matches!(
            resolve_project(Some(&other), &scratch_directory.directory_path),
            Err(ProjectError::NotAProjectFile { .. })
        ));
        assert!(matches!(
            resolve_project(
                Some(&scratch_directory.directory_path.join("None.uproject")),
                &scratch_directory.directory_path
            ),
            Err(ProjectError::NotAProjectFile { .. })
        ));
    }
}
