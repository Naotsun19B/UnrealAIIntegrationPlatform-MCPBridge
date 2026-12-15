//! Finding the installed UAIP plugin without an editor.
//!
//! The search follows the order in which the engine resolves plugins: the project's own
//! `Plugins/` directory, then every directory the `.uproject` lists in
//! `AdditionalPluginDirectories`, then the engine's `Engine/Plugins/`. The first layer that
//! holds the plugin wins. The walk is shared with the install and repair subcommands, which
//! decide for themselves what several matches in one layer mean.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::platform;
use crate::platform::descriptor::read_descriptor_text;

/// File name of the plugin descriptor.
pub(crate) const PLUGIN_DESCRIPTOR_FILE: &str = "UnrealAIIntegrationPlatform.uplugin";

/// Extension of every plugin descriptor.
const PLUGIN_DESCRIPTOR_EXTENSION: &str = "uplugin";

/// Directory below a project or an engine that holds plugins.
const PLUGINS_DIRECTORY: &str = "Plugins";

/// Directories the walk never enters: content, and build output or backups that may hold a
/// copy of the plugin.
const SKIPPED_DIRECTORY_NAMES: [&str; 5] = [
    "Content",
    "Intermediate",
    "Saved",
    "Binaries",
    "HostProject",
];

/// Path of the engine version file below an engine root.
const ENGINE_VERSION_FILE_RELATIVE: [&str; 3] = ["Engine", "Build", "Build.version"];

/// Directory below an engine root that holds the engine's plugins.
const ENGINE_PLUGINS_RELATIVE: [&str; 2] = ["Engine", PLUGINS_DIRECTORY];

/// Key of the extra plugin directories in a `.uproject`.
const ADDITIONAL_PLUGIN_DIRECTORIES_KEY: &str = "AdditionalPluginDirectories";

/// Key of the engine association in a `.uproject`.
const ENGINE_ASSOCIATION_KEY: &str = "EngineAssociation";

/// Which place a search layer stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayerKind {
    /// The `Plugins/` directory of the project.
    Project,

    /// A directory listed in `AdditionalPluginDirectories`.
    AdditionalDirectory,

    /// The `Engine/Plugins/` directory of the engine.
    Engine,
}

impl LayerKind {
    /// A short label for messages.
    fn label(self) -> &'static str {
        match self {
            Self::Project => "project plugins",
            Self::AdditionalDirectory => "additional plugin directory",
            Self::Engine => "engine plugins",
        }
    }
}

/// One directory tree to search, in the order the engine consults it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchLayer {
    /// Which place this layer stands for.
    pub(crate) kind: LayerKind,

    /// The directory the walk starts from.
    pub(crate) root: PathBuf,
}

/// The layers to search, with the reasons any layer could not be built.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct LayerPlan {
    /// The layers in search order.
    pub(crate) layers: Vec<SearchLayer>,

    /// Why a layer is missing, for the message of a failed search.
    pub(crate) notes: Vec<String>,
}

/// The plugin a search found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FoundPlugin {
    /// The plugin directory that was chosen: the first one by path order in the first layer
    /// that has any.
    pub(crate) plugin_directory: PathBuf,

    /// The other plugin directories of the same layer, in path order.
    pub(crate) other_candidates: Vec<PathBuf>,
}

/// The outcome of a search.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Discovery {
    /// The plugin, when one was found.
    pub(crate) found: Option<FoundPlugin>,

    /// Every place that was searched, and every layer that could not be built.
    pub(crate) searched: Vec<String>,
}

/// Build the layers for a project. `editor_path` may be empty, in which case the engine is
/// found through the `EngineAssociation` of the `.uproject`.
pub(crate) fn build_layers(uproject_path: &str, editor_path: &str) -> LayerPlan {
    let mut layer_plan = LayerPlan::default();
    if uproject_path.is_empty() {
        layer_plan
            .notes
            .push("UProjectPath is not set, so no project could be searched".to_owned());
        return layer_plan;
    }

    let uproject = Path::new(uproject_path);
    let project_directory = uproject.parent().unwrap_or_else(|| Path::new(""));
    layer_plan.layers.push(SearchLayer {
        kind: LayerKind::Project,
        root: project_directory.join(PLUGINS_DIRECTORY),
    });

    let descriptor = read_descriptor_text(uproject)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    if descriptor.is_none() {
        layer_plan.notes.push(
            "the .uproject could not be read, so its additional plugin directories were not \
                searched"
                .to_owned(),
        );
    }

    let additional_directories = descriptor
        .as_ref()
        .and_then(|document| document.get(ADDITIONAL_PLUGIN_DIRECTORIES_KEY))
        .and_then(Value::as_array);
    for directory in additional_directories.into_iter().flatten() {
        if let Some(directory_text) = directory.as_str() {
            layer_plan.layers.push(SearchLayer {
                kind: LayerKind::AdditionalDirectory,
                // An absolute entry replaces the project directory, a relative one is below it.
                root: project_directory.join(directory_text),
            });
        }
    }

    let editor = if editor_path.is_empty() {
        descriptor
            .as_ref()
            .and_then(|document| document.get(ENGINE_ASSOCIATION_KEY))
            .and_then(Value::as_str)
            .and_then(platform::installed_editor_for_association)
    } else {
        Some(PathBuf::from(editor_path))
    };
    match editor.as_deref().and_then(engine_root_of_editor) {
        Some(engine_root) => layer_plan.layers.push(SearchLayer {
            kind: LayerKind::Engine,
            root: ENGINE_PLUGINS_RELATIVE
                .iter()
                .fold(engine_root, |joined_path, part| joined_path.join(part)),
        }),
        None => layer_plan.notes.push(
            "the engine root could not be determined, so the engine plugins were not searched"
                .to_owned(),
        ),
    }
    layer_plan
}

/// The engine root above an editor executable or launch script: the first ancestor that holds
/// `Engine/Build/Build.version`.
pub(crate) fn engine_root_of_editor(editor_path: &Path) -> Option<PathBuf> {
    let real_path =
        platform::resolve_path(editor_path).unwrap_or_else(|_| editor_path.to_path_buf());
    let start = if real_path.is_dir() {
        real_path.as_path()
    } else {
        real_path.parent()?
    };
    start
        .ancestors()
        .find(|ancestor| {
            ENGINE_VERSION_FILE_RELATIVE
                .iter()
                .fold(ancestor.to_path_buf(), |joined_path, part| {
                    joined_path.join(part)
                })
                .is_file()
        })
        .map(Path::to_path_buf)
}

/// Search the layers in order and stop at the first one that holds the plugin.
pub(crate) fn discover_plugin(layer_plan: &LayerPlan) -> Discovery {
    let mut discovery = Discovery::default();
    for layer in &layer_plan.layers {
        discovery
            .searched
            .push(format!("{}: {}", layer.kind.label(), layer.root.display()));
        let mut candidates = scan_for_plugin(&layer.root).into_iter();
        if let Some(plugin_directory) = candidates.next() {
            discovery.found = Some(FoundPlugin {
                plugin_directory,
                other_candidates: candidates.collect(),
            });
            return discovery;
        }
    }
    discovery.searched.extend(layer_plan.notes.iter().cloned());
    discovery
}

/// Every directory below `root` that holds the plugin descriptor, in path order.
///
/// The walk is breadth first with no depth limit. It does not enter a directory that holds any
/// plugin descriptor, as the engine does not, and it skips [`SKIPPED_DIRECTORY_NAMES`].
/// Junctions and symbolic links are followed; the final path of every visited directory is
/// remembered so that a link cycle ends the walk.
///
/// A directory that cannot be read is skipped without a word. Use [`scan_for_plugin_strict`]
/// where a plugin hidden in such a directory would matter.
pub(crate) fn scan_for_plugin(root: &Path) -> Vec<PathBuf> {
    walk_for_plugin(root).found
}

/// Like [`scan_for_plugin`], but a directory that cannot be read is an error. A plugin below
/// it could not be seen, so the result would not be the whole answer.
pub(crate) fn scan_for_plugin_strict(root: &Path) -> Result<Vec<PathBuf>, ScanError> {
    let walk = walk_for_plugin(root);
    match walk.first_error {
        Some(scan_error) => Err(scan_error),
        None => Ok(walk.found),
    }
}

/// A directory the walk could not read.
#[derive(Debug)]
pub(crate) struct ScanError {
    /// The directory that could not be read.
    pub(crate) directory: PathBuf,

    /// Why it could not be read.
    pub(crate) io_error: io::Error,
}

impl fmt::Display for ScanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the folder {} could not be read ({}), so a UAIP plugin below it \
             could not be ruled out",
            self.directory.display(),
            self.io_error
        )
    }
}

impl std::error::Error for ScanError {}

/// What one walk found, and the first directory it could not read.
struct PluginWalk {
    /// The plugin directories, in path order.
    found: Vec<PathBuf>,

    /// The first directory that could not be read.
    first_error: Option<ScanError>,
}

/// Keep the first read error of a walk and drop the later ones.
fn record_scan_error(first_error: &mut Option<ScanError>, directory: &Path, io_error: io::Error) {
    first_error.get_or_insert(ScanError {
        directory: directory.to_path_buf(),
        io_error,
    });
}

/// The walk behind both scans. A root that does not exist holds no plugin and is not an error.
fn walk_for_plugin(root: &Path) -> PluginWalk {
    let mut found = Vec::new();
    let mut first_error: Option<ScanError> = None;
    if let Err(io_error) = fs::symlink_metadata(root) {
        if io_error.kind() != io::ErrorKind::NotFound {
            record_scan_error(&mut first_error, root, io_error);
        }
        return PluginWalk { found, first_error };
    }

    let mut visited: HashSet<String> = HashSet::new();
    let mut pending = VecDeque::from([root.to_path_buf()]);
    while let Some(directory) = pending.pop_front() {
        let real_directory = match platform::resolve_path(&directory) {
            Ok(real_directory) => real_directory,
            Err(io_error) => {
                record_scan_error(&mut first_error, &directory, io_error);
                continue;
            }
        };
        if !visited.insert(real_directory.to_string_lossy().to_lowercase()) {
            continue;
        }
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(io_error) => {
                record_scan_error(&mut first_error, &directory, io_error);
                continue;
            }
        };

        let mut has_descriptor = false;
        let mut has_own_descriptor = false;
        let mut subdirectories = Vec::new();
        for entry_result in entries {
            let directory_entry = match entry_result {
                Ok(directory_entry) => directory_entry,
                Err(io_error) => {
                    record_scan_error(&mut first_error, &directory, io_error);
                    continue;
                }
            };
            let entry_path = directory_entry.path();
            let file_name = directory_entry.file_name();
            if entry_path.is_dir() {
                if !is_skipped_directory(&file_name) {
                    subdirectories.push(entry_path);
                }
                continue;
            }
            if is_descriptor(&entry_path) {
                has_descriptor = true;
                has_own_descriptor |= file_name
                    .to_string_lossy()
                    .eq_ignore_ascii_case(PLUGIN_DESCRIPTOR_FILE);
            }
        }

        if has_descriptor {
            if has_own_descriptor {
                found.push(directory);
            }
            continue;
        }
        subdirectories.sort();
        pending.extend(subdirectories);
    }
    found.sort_by_key(|found_path| found_path.to_string_lossy().into_owned());
    PluginWalk { found, first_error }
}

/// Whether the walk must not enter a directory of this name.
fn is_skipped_directory(name: &OsStr) -> bool {
    SKIPPED_DIRECTORY_NAMES
        .iter()
        .any(|skipped| name.to_string_lossy().eq_ignore_ascii_case(skipped))
}

/// Whether a path is a plugin descriptor of any plugin.
fn is_descriptor(descriptor_path: &Path) -> bool {
    descriptor_path.extension().is_some_and(|extension| {
        extension
            .to_string_lossy()
            .eq_ignore_ascii_case(PLUGIN_DESCRIPTOR_EXTENSION)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guides::test_support::Scratch;

    /// A plan with a project layer and an engine layer rooted in the scratch directory.
    fn project_and_engine_plan(scratch_directory: &Scratch) -> LayerPlan {
        LayerPlan {
            layers: vec![
                SearchLayer {
                    kind: LayerKind::Project,
                    root: scratch_directory.directory_path.join("project/Plugins"),
                },
                SearchLayer {
                    kind: LayerKind::Engine,
                    root: scratch_directory
                        .directory_path
                        .join("engine/Engine/Plugins"),
                },
            ],
            notes: Vec::new(),
        }
    }

    #[test]
    fn layers_are_searched_in_order() {
        let scratch_directory = Scratch::new();
        scratch_directory.plugin("engine/Engine/Plugins/Marketplace/Uaip", "1.3.1");
        let project_plugin = scratch_directory.plugin("project/Plugins/Uaip", "1.3.1");
        let layer_plan = project_and_engine_plan(&scratch_directory);

        let discovery = discover_plugin(&layer_plan);
        let found = discovery.found.expect("a plugin is found");

        assert_eq!(found.plugin_directory, project_plugin);
        assert!(found.other_candidates.is_empty());
        assert_eq!(
            discovery.searched.len(),
            1,
            "the engine layer is not reached"
        );
    }

    #[test]
    fn a_later_layer_is_used_when_the_earlier_ones_are_empty() {
        let scratch_directory = Scratch::new();
        let engine_plugin =
            scratch_directory.plugin("engine/Engine/Plugins/Marketplace/Uaip", "1.3.1");
        std::fs::create_dir_all(scratch_directory.directory_path.join("project/Plugins")).unwrap();
        let layer_plan = project_and_engine_plan(&scratch_directory);

        let found = discover_plugin(&layer_plan)
            .found
            .expect("a plugin is found");

        assert_eq!(found.plugin_directory, engine_plugin);
    }

    #[test]
    fn excluded_directories_are_skipped() {
        let scratch_directory = Scratch::new();
        for skipped in [
            "Content",
            "Intermediate",
            "Saved",
            "Binaries",
            "HostProject",
        ] {
            scratch_directory.plugin(&format!("Plugins/{skipped}/Copy"), "1.0.0");
        }
        let real = scratch_directory.plugin("Plugins/Group/Uaip", "1.3.1");

        let found = scan_for_plugin(&scratch_directory.directory_path.join("Plugins"));

        assert_eq!(found, vec![real]);
    }

    #[test]
    fn the_walk_does_not_enter_a_plugin_directory() {
        let scratch_directory = Scratch::new();
        let outer = scratch_directory.plugin("Plugins/Uaip", "1.3.1");
        scratch_directory.plugin("Plugins/Uaip/ThirdParty/Nested", "9.9.9");
        scratch_directory.write("Plugins/Other/Other.uplugin", "{}");
        scratch_directory.plugin("Plugins/Other/Nested", "9.9.9");

        let found = scan_for_plugin(&scratch_directory.directory_path.join("Plugins"));

        assert_eq!(found, vec![outer]);
    }

    #[test]
    fn several_in_one_layer_are_listed_as_other_candidates() {
        let scratch_directory = Scratch::new();
        let second = scratch_directory.plugin("Plugins/B/Uaip", "1.3.1");
        let first = scratch_directory.plugin("Plugins/A/Uaip", "1.3.0");
        let third = scratch_directory.plugin("Plugins/C/Uaip", "1.2.0");
        let layer_plan = LayerPlan {
            layers: vec![SearchLayer {
                kind: LayerKind::Project,
                root: scratch_directory.directory_path.join("Plugins"),
            }],
            notes: Vec::new(),
        };

        let found = discover_plugin(&layer_plan)
            .found
            .expect("a plugin is found");

        assert_eq!(found.plugin_directory, first);
        assert_eq!(found.other_candidates, vec![second, third]);
    }

    #[test]
    fn a_missing_root_holds_no_plugin_and_is_not_an_error() {
        let scratch_directory = Scratch::new();

        let found = scan_for_plugin_strict(&scratch_directory.directory_path.join("NoSuchPlugins"));

        assert!(found.expect("a missing root is not an error").is_empty());
    }

    #[test]
    fn a_root_that_cannot_be_listed_is_an_error_in_the_strict_scan_only() {
        let scratch_directory = Scratch::new();
        let file_as_root = scratch_directory.write("Plugins", "not a folder");

        let scan_error = scan_for_plugin_strict(&file_as_root).expect_err("the root is a file");

        assert_eq!(scan_error.directory, file_as_root);
        assert!(scan_for_plugin(&file_as_root).is_empty());
    }

    #[test]
    fn the_strict_scan_finds_what_the_lenient_scan_finds() {
        let scratch_directory = Scratch::new();
        let plugin_directory = scratch_directory.plugin("Plugins/Group/Uaip", "2.0.0");

        let found = scan_for_plugin_strict(&scratch_directory.directory_path.join("Plugins"));

        assert_eq!(found.expect("the scan succeeds"), vec![plugin_directory]);
    }

    #[test]
    fn an_unset_project_path_builds_no_layer_and_says_so() {
        let layer_plan = build_layers("", "");

        assert!(layer_plan.layers.is_empty());
        assert!(layer_plan.notes[0].contains("UProjectPath"));
        assert!(discover_plugin(&layer_plan).found.is_none());
    }

    #[test]
    fn the_uproject_adds_its_additional_directories_between_project_and_engine() {
        let scratch_directory = Scratch::new();
        let uproject = scratch_directory.write(
            "project/Game.uproject",
            r#"{"AdditionalPluginDirectories": ["../Shared"]}"#,
        );
        scratch_directory.write("engine/Engine/Build/Build.version", "{}");
        let editor = scratch_directory.write("engine/Engine/Binaries/Win64/UnrealEditor.exe", "");

        let layer_plan = build_layers(&uproject.to_string_lossy(), &editor.to_string_lossy());

        let kinds: Vec<LayerKind> = layer_plan.layers.iter().map(|layer| layer.kind).collect();
        assert_eq!(
            kinds,
            [
                LayerKind::Project,
                LayerKind::AdditionalDirectory,
                LayerKind::Engine
            ]
        );
        assert!(layer_plan.layers[2].root.ends_with("Plugins"));
    }
}
