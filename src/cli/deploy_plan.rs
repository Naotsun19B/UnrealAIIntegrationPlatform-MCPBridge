//! Decides where the bridge is deployed for install and repair, and whether that is safe.
//!
//! The plan is made before anything is changed. It refuses, with a reason that names the
//! folders involved, when any of these holds:
//!
//! 1. two or more UAIP plugins are found in the same search layer and no destination was named
//!    (with a named destination every one of them is protected instead);
//! 2. the destination is itself a junction or a symbolic link;
//! 3. the destination is, or contains, the plugin, the plugins folder that was searched, or the
//!    project or engine folder, or it lies inside the plugin;
//! 4. the folder the files are extracted in and the destination are nested in either direction
//!    (the same real folder that holds the running executable is not nested: it is a run from
//!    the destination);
//! 5. the destination already exists and does not look like a bridge, so nothing in it is ever
//!    deleted.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::cli::known_files::{
    has_any_known_file, VIRTUAL_ENVIRONMENT_DIRECTORY_NAME, VIRTUAL_ENVIRONMENT_MARKER_FILE_NAME,
};
use crate::guides::discover::{
    build_layers, scan_for_plugin_strict, LayerKind, PLUGIN_DESCRIPTOR_FILE,
};
use crate::platform;

/// Name of the folder the bridge is deployed to, next to the UAIP plugin folder.
pub(crate) const DEPLOY_DIRECTORY_NAME: &str = "UAIPMCPBridge";

/// Name of the config file an earlier install may leave in an otherwise emptied folder.
const LEFTOVER_CONFIG_FILE_NAME: &str = "config.json";

/// Number of ancestors from the engine plugins folder (`Engine/Plugins`) to the engine root.
const ENGINE_PLUGINS_DEPTH: usize = 2;

/// What an install is asked to deploy and from where.
#[derive(Debug, Clone)]
pub(crate) struct DeployRequest {
    /// The UAIP plugin folder, when the operator named it.
    pub(crate) uaip_directory: Option<PathBuf>,

    /// The `.uproject` whose plugin layers are searched for the UAIP plugin.
    pub(crate) uproject_path: Option<PathBuf>,

    /// The editor executable that tells which engine's plugins are searched.
    pub(crate) editor_path: Option<PathBuf>,

    /// The folder to deploy to. The default is `UAIPMCPBridge` next to the plugin folder.
    pub(crate) destination: Option<PathBuf>,

    /// The running executable. Its folder is where the extracted files are.
    pub(crate) executable_path: PathBuf,
}

/// How the extracted files relate to the destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeploymentRelationship {
    /// The files are somewhere else and are copied to the destination.
    SeparateSource,

    /// The executable already runs from the destination, so only the rest is repaired.
    RunsFromDestination,
}

/// What a safe plan holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeployPlan {
    /// The folder the bridge is deployed to, as an absolute path.
    pub(crate) destination: PathBuf,

    /// How the extracted files relate to the destination.
    pub(crate) relationship: DeploymentRelationship,

    /// The UAIP plugin folder, when one was found or named.
    pub(crate) uaip_plugin_directory: Option<PathBuf>,

    /// Whether the destination folder already exists.
    pub(crate) does_destination_exist: bool,
}

/// What a folder that must not be emptied or overlapped stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProtectedFolderKind {
    /// The UAIP plugin folder.
    Plugin,

    /// The plugins folder that was searched.
    PluginsFolder,

    /// The project or engine folder.
    ProjectOrEngine,
}

impl ProtectedFolderKind {
    /// A short label for messages.
    fn label(self) -> &'static str {
        match self {
            Self::Plugin => "the UAIP plugin folder",
            Self::PluginsFolder => "the plugins folder that was searched",
            Self::ProjectOrEngine => "the project or engine folder",
        }
    }
}

/// Why a plan was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeployRefusal {
    /// Neither a plugin folder, a project nor a destination was given.
    MissingPluginSource,

    /// No UAIP plugin was found. The places that were searched are listed.
    PluginNotFound {
        /// The places that were searched, and the layers that could not be built.
        searched: Vec<String>,
    },

    /// Two or more UAIP plugins were found in the same layer.
    AmbiguousPlugins {
        /// The plugin folders, in path order.
        candidates: Vec<PathBuf>,
    },

    /// A folder of the plugin search could not be read, so another plugin could be hidden in it.
    PluginSearchFailed {
        /// The folder that could not be read.
        directory: PathBuf,

        /// Why it could not be read.
        reason: String,
    },

    /// The named plugin folder is not a UAIP plugin folder.
    InvalidPluginDirectory {
        /// The folder that was named.
        refused_path: PathBuf,
    },

    /// The destination is a path that cannot be used as a folder to deploy to.
    UnusableDestination {
        /// The destination as given.
        refused_path: PathBuf,

        /// Why it cannot be used.
        reason: UnusableDestinationReason,
    },

    /// The destination is itself a junction or a symbolic link.
    DestinationIsLink {
        /// The destination.
        refused_path: PathBuf,
    },

    /// The destination resolves to a folder other than the one its own path names.
    DestinationRedirected {
        /// The destination.
        refused_path: PathBuf,
    },

    /// The destination is, or contains, a protected folder.
    DestinationOverlapsProtectedFolder {
        /// The destination.
        destination: PathBuf,

        /// The protected folder.
        protected_folder: PathBuf,

        /// What the protected folder stands for.
        kind: ProtectedFolderKind,
    },

    /// The destination lies inside the UAIP plugin folder.
    DestinationInsidePlugin {
        /// The destination.
        destination: PathBuf,

        /// The plugin folder.
        plugin_directory: PathBuf,
    },

    /// The extracted files and the destination are nested, or could not be told apart.
    SourceAndDestinationNested {
        /// The folder the extracted files are in.
        source_directory: PathBuf,

        /// The destination.
        destination: PathBuf,
    },

    /// The destination exists and does not look like a bridge, so nothing is deleted.
    DestinationIsNotABridge {
        /// The destination.
        destination: PathBuf,

        /// Whether the destination is a folder at all.
        is_directory: bool,
    },
}

/// Why a destination cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnusableDestinationReason {
    /// The path could not be made absolute.
    NotAbsolute,

    /// The path is the root of a drive.
    DriveRoot,

    /// The path holds a control character such as a line break.
    ControlCharacter,
}

impl fmt::Display for DeployRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPluginSource => write!(
                formatter,
                "no UAIP plugin folder, project or destination was given; \
                 pass --dest to choose where to deploy"
            ),
            Self::PluginNotFound { searched } => write!(
                formatter,
                "no UAIP plugin was found (searched: {}); pass --dest to choose where to deploy",
                searched.join("; ")
            ),
            Self::AmbiguousPlugins { candidates } => write!(
                formatter,
                "more than one UAIP plugin was found ({}); pass --dest to choose where to deploy",
                join_paths(candidates)
            ),
            Self::PluginSearchFailed { directory, reason } => write!(
                formatter,
                "the folder {} could not be read ({reason}), so a UAIP plugin below it could not \
                 be ruled out; nothing was changed",
                directory.display()
            ),
            Self::InvalidPluginDirectory { refused_path } => write!(
                formatter,
                "{} is not a UAIP plugin folder (it holds no {PLUGIN_DESCRIPTOR_FILE})",
                refused_path.display()
            ),
            Self::UnusableDestination {
                refused_path,
                reason,
            } => write!(
                formatter,
                "the destination {refused_path:?} cannot be used: {}",
                match reason {
                    UnusableDestinationReason::NotAbsolute => "it is not an absolute path",
                    UnusableDestinationReason::DriveRoot => "it is the root of a drive",
                    UnusableDestinationReason::ControlCharacter => "it holds a control character",
                }
            ),
            Self::DestinationIsLink { refused_path } => write!(
                formatter,
                "the destination {} is itself a link (a junction or symbolic link); \
                 emptying it could delete what it points to",
                refused_path.display()
            ),
            Self::DestinationRedirected { refused_path } => write!(
                formatter,
                "the destination {} resolves to a different folder than its own path names",
                refused_path.display()
            ),
            Self::DestinationOverlapsProtectedFolder {
                destination,
                protected_folder,
                kind,
            } => write!(
                formatter,
                "the destination {} is, or contains, {} ({})",
                destination.display(),
                kind.label(),
                protected_folder.display()
            ),
            Self::DestinationInsidePlugin {
                destination,
                plugin_directory,
            } => write!(
                formatter,
                "the destination {} lies inside the UAIP plugin folder {}",
                destination.display(),
                plugin_directory.display()
            ),
            Self::SourceAndDestinationNested {
                source_directory,
                destination,
            } => write!(
                formatter,
                "the folder of the extracted files ({}) and the destination ({}) are the same \
                 folder without this executable in it, or one is inside the other",
                source_directory.display(),
                destination.display()
            ),
            Self::DestinationIsNotABridge {
                destination,
                is_directory,
            } => write!(
                formatter,
                "the destination {} already exists and {}; nothing was deleted",
                destination.display(),
                if *is_directory {
                    "does not look like a bridge folder"
                } else {
                    "is not a folder"
                }
            ),
        }
    }
}

impl std::error::Error for DeployRefusal {}

/// The plugin that was chosen and the folders around it that must be protected.
struct ChosenPlugin {
    /// The plugin folder, when there is one.
    plugin_directory: Option<PathBuf>,

    /// The folders that the destination must not be or contain.
    protected_folders: Vec<(ProtectedFolderKind, PathBuf)>,
}

/// Work out where to deploy and refuse when that is unsafe. Nothing is changed.
pub(crate) fn plan_deployment(deploy_request: &DeployRequest) -> Result<DeployPlan, DeployRefusal> {
    let chosen_plugin = choose_plugin(deploy_request)?;
    let destination = match &deploy_request.destination {
        Some(destination) => absolute_destination(destination)?,
        None => default_destination(chosen_plugin.plugin_directory.as_deref())?,
    };

    check_destination_safety(&destination, &chosen_plugin)?;
    let relationship = classify_relationship(&deploy_request.executable_path, &destination)?;
    check_bridge_contents(&destination)?;
    Ok(DeployPlan {
        does_destination_exist: destination.exists(),
        destination,
        relationship,
        uaip_plugin_directory: chosen_plugin.plugin_directory,
    })
}

/// Find the UAIP plugin from the explicit folder or from the project's plugin layers.
fn choose_plugin(deploy_request: &DeployRequest) -> Result<ChosenPlugin, DeployRefusal> {
    if let Some(uaip_directory) = &deploy_request.uaip_directory {
        return explicit_plugin(uaip_directory);
    }

    let Some(uproject_path) = &deploy_request.uproject_path else {
        if deploy_request.destination.is_some() {
            return Ok(ChosenPlugin {
                plugin_directory: None,
                protected_folders: Vec::new(),
            });
        }
        return Err(DeployRefusal::MissingPluginSource);
    };

    let editor_text = deploy_request
        .editor_path
        .as_deref()
        .map(|editor_path| editor_path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let layer_plan = build_layers(&uproject_path.to_string_lossy(), &editor_text);
    let project_directory = uproject_path.parent().map(Path::to_path_buf);
    let mut searched = Vec::new();
    for layer in &layer_plan.layers {
        searched.push(layer.root.display().to_string());
        // A folder that cannot be read may hide another plugin, so the plan stops here.
        let candidates = scan_for_plugin_strict(&layer.root).map_err(|scan_error| {
            DeployRefusal::PluginSearchFailed {
                directory: scan_error.directory,
                reason: scan_error.io_error.to_string(),
            }
        })?;
        if candidates.is_empty() {
            continue;
        }
        if candidates.len() > 1 && deploy_request.destination.is_none() {
            return Err(DeployRefusal::AmbiguousPlugins { candidates });
        }

        let owner_directory = match layer.kind {
            LayerKind::Project => project_directory.clone(),
            LayerKind::AdditionalDirectory => Some(layer.root.clone()),
            LayerKind::Engine => layer
                .root
                .ancestors()
                .nth(ENGINE_PLUGINS_DEPTH)
                .map(Path::to_path_buf),
        };
        // With a named destination, several plugins do not stop the plan: none of them is
        // chosen and every one is protected instead.
        let chosen_directory = (candidates.len() == 1).then(|| candidates[0].clone());
        let mut protected_folders: Vec<(ProtectedFolderKind, PathBuf)> = candidates
            .into_iter()
            .map(|candidate| (ProtectedFolderKind::Plugin, candidate))
            .collect();
        protected_folders.push((ProtectedFolderKind::PluginsFolder, layer.root.clone()));
        protected_folders.extend(
            owner_directory.map(|directory| (ProtectedFolderKind::ProjectOrEngine, directory)),
        );
        return Ok(ChosenPlugin {
            plugin_directory: chosen_directory,
            protected_folders,
        });
    }

    if deploy_request.destination.is_some() {
        // The destination was named, so a missing plugin does not stop the install. The
        // project folder is still protected.
        return Ok(ChosenPlugin {
            plugin_directory: None,
            protected_folders: project_directory
                .map(|directory| (ProtectedFolderKind::ProjectOrEngine, directory))
                .into_iter()
                .collect(),
        });
    }
    searched.extend(layer_plan.notes);
    Err(DeployRefusal::PluginNotFound { searched })
}

/// The plugin the operator named, after checking that it is one.
fn explicit_plugin(uaip_directory: &Path) -> Result<ChosenPlugin, DeployRefusal> {
    let plugin_directory =
        std::path::absolute(uaip_directory).map_err(|_| DeployRefusal::InvalidPluginDirectory {
            refused_path: uaip_directory.to_path_buf(),
        })?;
    if !plugin_directory.join(PLUGIN_DESCRIPTOR_FILE).is_file() {
        return Err(DeployRefusal::InvalidPluginDirectory {
            refused_path: plugin_directory,
        });
    }

    let mut protected_folders = vec![(ProtectedFolderKind::Plugin, plugin_directory.clone())];
    if let Some(plugins_folder) = plugin_directory
        .parent()
        .filter(|folder| !is_drive_root(folder))
    {
        protected_folders.push((
            ProtectedFolderKind::PluginsFolder,
            plugins_folder.to_path_buf(),
        ));
        if let Some(owner_directory) = plugins_folder
            .parent()
            .filter(|folder| !is_drive_root(folder))
        {
            protected_folders.push((
                ProtectedFolderKind::ProjectOrEngine,
                owner_directory.to_path_buf(),
            ));
        }
    }
    Ok(ChosenPlugin {
        plugin_directory: Some(plugin_directory),
        protected_folders,
    })
}

/// The default destination: `UAIPMCPBridge` next to the plugin folder.
fn default_destination(plugin_directory: Option<&Path>) -> Result<PathBuf, DeployRefusal> {
    let Some(plugin_directory) = plugin_directory else {
        return Err(DeployRefusal::MissingPluginSource);
    };
    let parent_directory = plugin_directory.parent().unwrap_or(plugin_directory);
    absolute_destination(&parent_directory.join(DEPLOY_DIRECTORY_NAME))
}

/// Make a destination absolute and refuse one that cannot be a deploy folder.
fn absolute_destination(destination: &Path) -> Result<PathBuf, DeployRefusal> {
    let unusable =
        |unusable_reason: UnusableDestinationReason| DeployRefusal::UnusableDestination {
            refused_path: destination.to_path_buf(),
            reason: unusable_reason,
        };
    if destination.to_string_lossy().chars().any(char::is_control) {
        return Err(unusable(UnusableDestinationReason::ControlCharacter));
    }

    let absolute_path = std::path::absolute(destination)
        .map_err(|_| unusable(UnusableDestinationReason::NotAbsolute))?;
    if is_drive_root(&absolute_path) {
        return Err(unusable(UnusableDestinationReason::DriveRoot));
    }
    Ok(absolute_path)
}

/// Checks 2 and 3: the destination is not a link and does not overlap a protected folder.
fn check_destination_safety(
    destination: &Path,
    chosen_plugin: &ChosenPlugin,
) -> Result<(), DeployRefusal> {
    if is_link_itself(destination) {
        return Err(DeployRefusal::DestinationIsLink {
            refused_path: destination.to_path_buf(),
        });
    }
    if is_redirected(destination) {
        return Err(DeployRefusal::DestinationRedirected {
            refused_path: destination.to_path_buf(),
        });
    }

    for (kind, protected_folder) in &chosen_plugin.protected_folders {
        if is_within(protected_folder, destination) {
            return Err(DeployRefusal::DestinationOverlapsProtectedFolder {
                destination: destination.to_path_buf(),
                protected_folder: protected_folder.clone(),
                kind: *kind,
            });
        }
    }

    if let Some(plugin_directory) = &chosen_plugin.plugin_directory {
        if is_within(destination, plugin_directory) {
            return Err(DeployRefusal::DestinationInsidePlugin {
                destination: destination.to_path_buf(),
                plugin_directory: plugin_directory.clone(),
            });
        }
    }
    Ok(())
}

/// Check 4: how the folder of the running executable relates to the destination.
fn classify_relationship(
    executable_path: &Path,
    destination: &Path,
) -> Result<DeploymentRelationship, DeployRefusal> {
    let source_directory = executable_path.parent().unwrap_or_else(|| Path::new("."));
    let nested = || DeployRefusal::SourceAndDestinationNested {
        source_directory: source_directory.to_path_buf(),
        destination: destination.to_path_buf(),
    };

    if normalized_path(source_directory) == normalized_path(destination) {
        // The same real folder is a run from the destination only when the destination holds
        // this very executable. Matching paths alone could be a trick of the file system.
        let Some(executable_name) = executable_path.file_name() else {
            return Err(nested());
        };
        let is_same_executable =
            normalized_path(&destination.join(executable_name)) == normalized_path(executable_path);
        return if is_same_executable && executable_path.is_file() {
            Ok(DeploymentRelationship::RunsFromDestination)
        } else {
            Err(nested())
        };
    }

    if is_within(source_directory, destination) || is_within(destination, source_directory) {
        return Err(nested());
    }
    Ok(DeploymentRelationship::SeparateSource)
}

/// Check 5: the destination is absent, or looks like a bridge folder.
fn check_bridge_contents(destination: &Path) -> Result<(), DeployRefusal> {
    if !destination.exists() {
        return Ok(());
    }

    let not_a_bridge = |is_directory: bool| DeployRefusal::DestinationIsNotABridge {
        destination: destination.to_path_buf(),
        is_directory,
    };
    if !destination.is_dir() {
        return Err(not_a_bridge(false));
    }
    if has_any_known_file(destination) {
        return Ok(());
    }

    // What an earlier install leaves after it deleted its own files: a virtual environment and
    // the config file. Accepting it is what lets the operator recover.
    let Ok(entries) = fs::read_dir(destination) else {
        return Err(not_a_bridge(true));
    };
    let is_leftover_only = entries.flatten().all(|entry| {
        let entry_name = entry.file_name().to_string_lossy().to_lowercase();
        if entry_name == LEFTOVER_CONFIG_FILE_NAME {
            return true;
        }
        entry_name == VIRTUAL_ENVIRONMENT_DIRECTORY_NAME
            && entry.path().is_dir()
            && entry
                .path()
                .join(VIRTUAL_ENVIRONMENT_MARKER_FILE_NAME)
                .is_file()
    });
    if is_leftover_only {
        Ok(())
    } else {
        Err(not_a_bridge(true))
    }
}

/// Whether the path itself is a junction or a symbolic link. A cloud-sync placeholder is not.
fn is_link_itself(candidate_path: &Path) -> bool {
    fs::symlink_metadata(candidate_path)
        .is_ok_and(|path_metadata| path_metadata.file_type().is_symlink())
}

/// Whether the path resolves somewhere other than its resolved parent joined with its name,
/// a second way to see a link the first check misses.
fn is_redirected(candidate_path: &Path) -> bool {
    let (Some(parent_directory), Some(file_name)) =
        (candidate_path.parent(), candidate_path.file_name())
    else {
        return false;
    };
    let (Ok(resolved_path), Ok(resolved_parent)) = (
        platform::resolve_path(candidate_path),
        platform::resolve_path(parent_directory),
    ) else {
        return false;
    };
    normalized_path(&resolved_path) != normalized_path(&resolved_parent.join(file_name))
}

/// Whether the path is the root of a drive (or of a share).
fn is_drive_root(candidate_path: &Path) -> bool {
    candidate_path.parent().is_none()
}

/// Whether `inner` is `outer` or lies below it, compared on whole path components and with
/// links resolved.
fn is_within(inner: &Path, outer: &Path) -> bool {
    normalized_path(inner).starts_with(normalized_path(outer))
}

/// The real path in a form that compares equal for the same folder: links resolved as far as
/// the path exists, the rest appended, and lower case.
fn normalized_path(original_path: &Path) -> PathBuf {
    let absolute_path =
        std::path::absolute(original_path).unwrap_or_else(|_| original_path.to_path_buf());
    let mut missing_parts = Vec::new();
    let mut existing = absolute_path.as_path();
    let resolved_existing = loop {
        if let Ok(resolved) = platform::resolve_path(existing) {
            break resolved;
        }
        let (Some(parent_directory), Some(file_name)) = (existing.parent(), existing.file_name())
        else {
            break existing.to_path_buf();
        };
        missing_parts.push(file_name.to_os_string());
        existing = parent_directory;
    };

    let resolved_path = missing_parts
        .iter()
        .rev()
        .fold(resolved_existing, |resolved, part| resolved.join(part));
    PathBuf::from(resolved_path.to_string_lossy().to_lowercase())
}

/// Paths joined for a message.
fn join_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|listed_path| listed_path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guides::test_support::Scratch;

    /// A request that names the plugin folder and the zip folder's executable.
    fn request_for(scratch_directory: &Scratch, plugin_directory: &Path) -> DeployRequest {
        DeployRequest {
            uaip_directory: Some(plugin_directory.to_path_buf()),
            uproject_path: None,
            editor_path: None,
            destination: None,
            executable_path: scratch_directory.write("zip/uaip-mcp-bridge.exe", ""),
        }
    }

    #[test]
    fn the_default_destination_is_next_to_the_plugin() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Project/Plugins/UAIP", "2.0.0");

        let deploy_plan = plan_deployment(&request_for(&scratch_directory, &plugin_directory))
            .expect("the plan is safe");

        assert_eq!(
            deploy_plan.destination,
            plugin_directory
                .parent()
                .unwrap()
                .join(DEPLOY_DIRECTORY_NAME)
        );
        assert_eq!(
            deploy_plan.relationship,
            DeploymentRelationship::SeparateSource
        );
        assert!(!deploy_plan.does_destination_exist);
    }

    #[test]
    fn two_plugins_in_one_layer_ask_for_a_destination() {
        let scratch_directory = Scratch::new();
        let uproject_path = scratch_directory.write("Project/Game.uproject", "{}");
        scratch_directory.plugin("Project/Plugins/A", "2.0.0");
        scratch_directory.plugin("Project/Plugins/B", "2.0.0");
        let mut deploy_request = request_for(&scratch_directory, Path::new(""));
        deploy_request.uaip_directory = None;
        deploy_request.uproject_path = Some(uproject_path);

        let deploy_refusal = plan_deployment(&deploy_request).expect_err("the plugin is ambiguous");

        let DeployRefusal::AmbiguousPlugins { candidates } = deploy_refusal else {
            panic!("expected an ambiguity refusal");
        };
        assert_eq!(candidates.len(), 2);
    }

    #[test]
    fn a_named_destination_settles_the_ambiguity() {
        let scratch_directory = Scratch::new();
        let uproject_path = scratch_directory.write("Project/Game.uproject", "{}");
        scratch_directory.plugin("Project/Plugins/A", "2.0.0");
        scratch_directory.plugin("Project/Plugins/B", "2.0.0");
        let mut deploy_request = request_for(&scratch_directory, Path::new(""));
        deploy_request.uaip_directory = None;
        deploy_request.uproject_path = Some(uproject_path);
        deploy_request.destination = Some(scratch_directory.directory_path.join("Bridge"));

        let deploy_plan =
            plan_deployment(&deploy_request).expect("the destination settles the choice");

        assert!(deploy_plan.uaip_plugin_directory.is_none());
    }

    #[test]
    fn with_several_plugins_a_destination_that_contains_one_is_refused() {
        let scratch_directory = Scratch::new();
        let uproject_path = scratch_directory.write("Project/Game.uproject", "{}");
        scratch_directory.plugin("Project/Plugins/A", "2.0.0");
        scratch_directory.plugin("Project/Plugins/B", "2.0.0");
        let mut deploy_request = request_for(&scratch_directory, Path::new(""));
        deploy_request.uaip_directory = None;
        deploy_request.uproject_path = Some(uproject_path);
        deploy_request.destination =
            Some(scratch_directory.directory_path.join("Project/Plugins/B"));

        let deploy_refusal =
            plan_deployment(&deploy_request).expect_err("the destination is a plugin");

        assert!(matches!(
            deploy_refusal,
            DeployRefusal::DestinationOverlapsProtectedFolder { .. }
        ));
    }

    #[test]
    fn a_plugins_folder_that_cannot_be_read_stops_the_plan_even_with_a_destination() {
        let scratch_directory = Scratch::new();
        let uproject_path = scratch_directory.write("Project/Game.uproject", "{}");
        // A file where the plugins folder should be cannot be listed.
        scratch_directory.write("Project/Plugins", "not a folder");
        let mut deploy_request = request_for(&scratch_directory, Path::new(""));
        deploy_request.uaip_directory = None;
        deploy_request.uproject_path = Some(uproject_path);
        deploy_request.destination = Some(scratch_directory.directory_path.join("Bridge"));

        let deploy_refusal =
            plan_deployment(&deploy_request).expect_err("the search cannot be completed");

        assert!(matches!(
            deploy_refusal,
            DeployRefusal::PluginSearchFailed { .. }
        ));
    }

    #[test]
    fn nothing_to_go_on_asks_for_a_destination() {
        let scratch_directory = Scratch::new();
        let mut deploy_request = request_for(&scratch_directory, Path::new(""));
        deploy_request.uaip_directory = None;

        let deploy_refusal =
            plan_deployment(&deploy_request).expect_err("there is nothing to go on");

        assert_eq!(deploy_refusal, DeployRefusal::MissingPluginSource);
    }

    #[test]
    fn a_destination_alone_is_accepted_without_a_plugin() {
        let scratch_directory = Scratch::new();
        let mut deploy_request = request_for(&scratch_directory, Path::new(""));
        deploy_request.uaip_directory = None;
        deploy_request.destination = Some(scratch_directory.directory_path.join("Bridge"));

        let deploy_plan = plan_deployment(&deploy_request).expect("the plan is safe");

        assert!(deploy_plan.uaip_plugin_directory.is_none());
    }

    #[test]
    fn a_folder_that_is_not_a_plugin_is_refused() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.directory_path.join("NotAPlugin");
        fs::create_dir_all(&plugin_directory).expect("the folder is made");

        let deploy_refusal = plan_deployment(&request_for(&scratch_directory, &plugin_directory))
            .expect_err("the folder is not a plugin");

        assert!(matches!(
            deploy_refusal,
            DeployRefusal::InvalidPluginDirectory { .. }
        ));
    }

    #[test]
    fn a_destination_that_contains_the_plugin_is_refused() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Project/Plugins/UAIP", "2.0.0");
        let mut deploy_request = request_for(&scratch_directory, &plugin_directory);
        deploy_request.destination = Some(scratch_directory.directory_path.join("Project/Plugins"));

        let deploy_refusal =
            plan_deployment(&deploy_request).expect_err("the destination holds the plugin");

        assert!(matches!(
            deploy_refusal,
            DeployRefusal::DestinationOverlapsProtectedFolder { .. }
        ));
    }

    #[test]
    fn a_destination_inside_the_plugin_is_refused() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Project/Plugins/UAIP", "2.0.0");
        let mut deploy_request = request_for(&scratch_directory, &plugin_directory);
        deploy_request.destination = Some(plugin_directory.join("Bridge"));

        let deploy_refusal =
            plan_deployment(&deploy_request).expect_err("the destination is in the plugin");

        assert!(matches!(
            deploy_refusal,
            DeployRefusal::DestinationInsidePlugin { .. }
        ));
    }

    #[test]
    fn a_drive_root_is_refused_as_a_destination() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Project/Plugins/UAIP", "2.0.0");
        let mut deploy_request = request_for(&scratch_directory, &plugin_directory);
        deploy_request.destination = scratch_directory
            .directory_path
            .ancestors()
            .last()
            .map(Path::to_path_buf);

        let deploy_refusal =
            plan_deployment(&deploy_request).expect_err("a drive root is not a destination");

        assert!(matches!(
            deploy_refusal,
            DeployRefusal::UnusableDestination {
                reason: UnusableDestinationReason::DriveRoot,
                ..
            }
        ));
    }

    #[test]
    fn a_destination_that_holds_the_extracted_files_is_refused() {
        let scratch_directory = Scratch::new();
        // The plugin is elsewhere, so only the extracted files lie inside the destination.
        let plugin_scratch = Scratch::new();
        let plugin_directory = plugin_scratch.plugin("Project/Plugins/UAIP", "2.0.0");
        let mut deploy_request = request_for(&scratch_directory, &plugin_directory);
        deploy_request.destination = Some(scratch_directory.directory_path.clone());

        let deploy_refusal =
            plan_deployment(&deploy_request).expect_err("the source is inside the destination");

        assert!(matches!(
            deploy_refusal,
            DeployRefusal::SourceAndDestinationNested { .. }
        ));
    }

    #[test]
    fn a_destination_inside_the_extracted_files_is_refused() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Project/Plugins/UAIP", "2.0.0");
        let mut deploy_request = request_for(&scratch_directory, &plugin_directory);
        deploy_request.destination = Some(scratch_directory.directory_path.join("zip/Bridge"));

        let deploy_refusal =
            plan_deployment(&deploy_request).expect_err("the destination is inside the source");

        assert!(matches!(
            deploy_refusal,
            DeployRefusal::SourceAndDestinationNested { .. }
        ));
    }

    #[test]
    fn running_from_the_destination_is_a_repair() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Project/Plugins/UAIP", "2.0.0");
        let mut deploy_request = request_for(&scratch_directory, &plugin_directory);
        deploy_request.destination = Some(scratch_directory.directory_path.join("zip"));

        let deploy_plan = plan_deployment(&deploy_request).expect("the plan is safe");

        assert_eq!(
            deploy_plan.relationship,
            DeploymentRelationship::RunsFromDestination
        );
        assert!(deploy_plan.does_destination_exist);
    }

    #[test]
    fn an_existing_folder_that_is_not_a_bridge_is_refused() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Project/Plugins/UAIP", "2.0.0");
        scratch_directory.write("Project/Plugins/UAIPMCPBridge/photos.txt", "");

        let deploy_refusal = plan_deployment(&request_for(&scratch_directory, &plugin_directory))
            .expect_err("the folder is not a bridge");

        assert!(matches!(
            deploy_refusal,
            DeployRefusal::DestinationIsNotABridge {
                is_directory: true,
                ..
            }
        ));
    }

    #[test]
    fn an_existing_bridge_folder_is_accepted() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Project/Plugins/UAIP", "2.0.0");
        scratch_directory.write("Project/Plugins/UAIPMCPBridge/thin_proxy.py", "");

        let deploy_plan = plan_deployment(&request_for(&scratch_directory, &plugin_directory))
            .expect("the folder looks like a bridge");

        assert!(deploy_plan.does_destination_exist);
    }

    #[test]
    fn a_folder_with_only_leftovers_of_an_earlier_install_is_accepted() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Project/Plugins/UAIP", "2.0.0");
        scratch_directory.write("Project/Plugins/UAIPMCPBridge/config.json", "{}");
        scratch_directory.write("Project/Plugins/UAIPMCPBridge/.venv/pyvenv.cfg", "");

        assert!(plan_deployment(&request_for(&scratch_directory, &plugin_directory)).is_ok());
    }

    #[test]
    fn a_virtual_environment_without_its_marker_file_is_not_a_leftover() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Project/Plugins/UAIP", "2.0.0");
        scratch_directory.write("Project/Plugins/UAIPMCPBridge/.venv/other.txt", "");

        assert!(plan_deployment(&request_for(&scratch_directory, &plugin_directory)).is_err());
    }
}
