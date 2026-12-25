//! Screening of the arguments an agent supplies for the editor's launch.
//!
//! The rules are a hand-written scanner, not a regular-expression engine, and they are the
//! same rules as the editor plugin's own screening: the shared case table in
//! `contracts/agent_launch_argument_cases.json` is what keeps the two in step.
//!
//! Matching is case-insensitive for ASCII only, like the engine's own matching. A "token
//! start" is the beginning of the text or a position whose previous character is not
//! printable ASCII other than `"`. It is defined by exclusion so that it does not depend on
//! which characters the engine treats as whitespace.
//!
//! No reason ever contains the text of the argument, because it may carry a secret.

use std::collections::HashMap;
use std::fmt;

use crate::log::redact::is_python_space;

/// Reason a `-uaip-policy-` flag is refused.
const SAFETY_POLICY_FLAG_REASON: &str = "it sets a SafetyPolicy flag; SafetyPolicy flags lift \
restrictions on the bridge's own clients, so the bridge does not pass them. Set the matching key \
in the [UAIP.SafetyPolicy] section of the project's Config/DefaultUAIP.ini instead";

/// Reason a `-uaip-` flag at a token start is refused.
const BRIDGE_MANAGED_FLAG_REASON: &str = "it sets a bridge-managed flag; flags starting with \
-uaip- are managed by the bridge (MCP mode, HTTP port, scenario route) and overriding them \
would break the bridge's connection to the editor";

/// Reason a `-uaip-` text embedded in another argument is refused.
const EMBEDDED_UAIP_FLAG_REASON: &str = "it contains -uaip- inside another argument; the editor \
can read what follows it as a UAIP flag, so the bridge does not pass it. If it is part of a \
path or a value, change that name so that it does not contain -uaip-";

/// Reason the UAIP ini override on the command line is refused.
const UAIP_INI_OVERRIDE_REASON: &str = "it overrides the UAIP ini on the command line \
(-ini:UAIP:...); that would let a client set [UAIP.SafetyPolicy] keys and lift its own \
restrictions, so the bridge does not pass it. Set the key in the project's \
Config/DefaultUAIP.ini instead";

/// Reason a switch that replaces the UAIP ini file is refused.
const UAIP_INI_FILE_REDIRECT_REASON: &str = "it contains DEFUAIPINI= or UAIPINI=, which replace \
the ini file UAIP reads its settings from; the bridge cannot inspect that file's content, so a \
client may not pass it. Write the setting in the project's Config/DefaultUAIP.ini instead";

/// Reason a switch whose name ends with `INI=` is refused on a reload.
const WIDENED_CONFIG_REDIRECT_REASON: &str = "it contains a switch whose name ends with INI=, \
which can make the editor read its settings from another file; the bridge cannot inspect that \
file's content, so a client may not pass it. Write the setting in the project's Config instead";

/// Lower-cased `-uaip-policy-` prefix of a SafetyPolicy flag.
const SAFETY_POLICY_FLAG_PATTERN: &str = "-uaip-policy-";

/// Lower-cased `/uaip-policy-` prefix of a SafetyPolicy flag written with a slash.
const SAFETY_POLICY_SLASH_FLAG_PATTERN: &str = "/uaip-policy-";

/// Lower-cased `-uaip-` prefix of a bridge-managed flag.
const UAIP_FLAG_PATTERN: &str = "-uaip-";

/// Lower-cased `/uaip-` prefix of a bridge-managed flag written with a slash.
const UAIP_SLASH_FLAG_PATTERN: &str = "/uaip-";

/// Lower-cased start of the engine's ini override that targets the UAIP ini.
const UAIP_INI_OVERRIDE_PATTERN: &str = "-ini:uaip:";

/// Lower-cased start of any engine ini override.
const INI_OVERRIDE_PATTERN: &str = "-ini:";

/// Lower-cased text that follows `-ini:` when the override targets the UAIP ini.
const UAIP_INI_TARGET_PATTERN: &str = "uaip:";

/// Lower-cased `UAIPINI=` switch that replaces the ini file UAIP reads.
const UAIP_INI_FILE_SWITCH_PATTERN: &str = "uaipini=";

/// Lower-cased ending shared by every switch that names an ini file.
const INI_FILE_SWITCH_ENDING: &str = "ini=";

/// Canonical spelling reported for the `UAIPINI=` switch.
const UAIP_INI_FILE_SWITCH_WORD: &str = "UAIPINI";

/// Lower-cased name of the `-unattended` flag the bridge passes itself.
const UNATTENDED_FLAG_NAME: &str = "unattended";

/// Lower-cased name of the `-nopause` flag the bridge passes itself.
const NOPAUSE_FLAG_NAME: &str = "nopause";

/// Separator placed between the reasons of several matching engine-command categories.
const ENGINE_COMMAND_REASON_SEPARATOR: &str = "; and ";

/// Code point of `!`, the printable ASCII character just before `"`.
const EXCLAMATION_MARK_CODE_POINT: u32 = 0x21;

/// First printable ASCII code point after `"` (`#`).
const FIRST_CODE_POINT_AFTER_QUOTE: u32 = 0x23;

/// Last printable ASCII code point (`~`).
const LAST_PRINTABLE_ASCII_CODE_POINT: u32 = 0x7E;

/// Last code point of the C0 control block.
const LAST_C0_CONTROL_CODE_POINT: u32 = 0x1F;

/// First code point of DEL and the C1 control block.
const FIRST_DELETE_OR_C1_CODE_POINT: u32 = 0x7F;

/// Last code point of the C1 control block.
const LAST_C1_CONTROL_CODE_POINT: u32 = 0x9F;

/// Mongolian vowel separator, which the engine treats as whitespace although
/// `is_python_space` does not.
const MONGOLIAN_VOWEL_SEPARATOR: char = '\u{180e}';

/// Number of switch characters (`-` or `/`) that lets the capture take back the last one.
const MINIMUM_SWITCH_RUN_FOR_GIVE_BACK: usize = 2;

/// Why an argument an agent supplies for the editor's launch is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaunchArgumentRefusal {
    /// `-uaip-policy-` at any position, or `/uaip-policy-` at a token start.
    SafetyPolicyFlag,

    /// `-uaip-` at any position, or `/uaip-` at a token start.
    UaipFlag,

    /// `-ini:UAIP:` at a token start.
    UaipIniOverride,

    /// A switch that makes the engine read other files (`-CmdLineFile=`, `UAIPINI=`, ...).
    ConfigRedirect,
}

impl LaunchArgumentRefusal {
    /// The name the shared case table uses for the category. A refused reload answers it as
    /// its decline reason.
    pub(crate) fn name(self) -> &'static str {
        match self {
            LaunchArgumentRefusal::SafetyPolicyFlag => "SafetyPolicyFlag",
            LaunchArgumentRefusal::UaipFlag => "UaipFlag",
            LaunchArgumentRefusal::UaipIniOverride => "UaipIniOverride",
            LaunchArgumentRefusal::ConfigRedirect => "ConfigRedirect",
        }
    }
}

/// The result of classifying one argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LaunchArgumentFinding {
    /// The check that matched first, in the order safety policy flag, UAIP flag, UAIP ini
    /// override, config redirect.
    pub(crate) category: LaunchArgumentRefusal,

    /// Only meaningful for `UaipFlag`: whether an occurrence is at a token start. It picks
    /// between the two reason texts. False for every other category.
    pub(crate) is_at_token_start: bool,

    /// Only set for `ConfigRedirect`: a fixed canonical spelling of the switch, never the
    /// argument's own spelling.
    pub(crate) matched_word: Option<&'static str>,
}

/// Which way an argument makes the engine run commands or load code.
///
/// The declaration order is the order a result is reported in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum EngineCommandCategory {
    /// `execcmds=` anywhere, `exec=` after a non-alphanumeric character, `cmdlink` anywhere.
    ConsoleCommandExecution,

    /// `-run=` after a non-alphanumeric character, `commandlet` anywhere.
    CommandletLaunch,

    /// `-executepythonscript=` or `-executorpythonclass=` anywhere.
    PythonExecution,

    /// `dpcvar` anywhere.
    ConsoleVariableOverride,

    /// `-ini:` other than the UAIP ini override.
    EngineIniOverride,

    /// `-plugin=`, `-enableplugins=`, `-enableallplugins` anywhere.
    PluginLoading,

    /// `-messaging` / `/messaging`, `tcpmessaging`, `udpmessaging_`, `sessionowner=`,
    /// `rcwebcontrolenable`.
    ExternalCommandEndpoint,
}

impl EngineCommandCategory {
    /// Every category, in reporting order.
    const ALL: [EngineCommandCategory; 7] = [
        EngineCommandCategory::ConsoleCommandExecution,
        EngineCommandCategory::CommandletLaunch,
        EngineCommandCategory::PythonExecution,
        EngineCommandCategory::ConsoleVariableOverride,
        EngineCommandCategory::EngineIniOverride,
        EngineCommandCategory::PluginLoading,
        EngineCommandCategory::ExternalCommandEndpoint,
    ];

    /// The name the shared case table uses for the category. A refused reload answers it as
    /// its decline reason.
    pub(crate) fn name(self) -> &'static str {
        match self {
            EngineCommandCategory::ConsoleCommandExecution => "ConsoleCommandExecution",
            EngineCommandCategory::CommandletLaunch => "CommandletLaunch",
            EngineCommandCategory::PythonExecution => "PythonExecution",
            EngineCommandCategory::ConsoleVariableOverride => "ConsoleVariableOverride",
            EngineCommandCategory::EngineIniOverride => "EngineIniOverride",
            EngineCommandCategory::PluginLoading => "PluginLoading",
            EngineCommandCategory::ExternalCommandEndpoint => "ExternalCommandEndpoint",
        }
    }

    /// The fixed reason this category is refused. It names the setting that lets a person
    /// allow it.
    fn reason(self) -> &'static str {
        match self {
            EngineCommandCategory::ConsoleCommandExecution => {
                "it makes the engine run console commands at startup (ExecCmds=, Exec=, -cmdlink), \
which reach Python; a person can allow it with allow_reload_engine_command_arguments"
            }
            EngineCommandCategory::CommandletLaunch => {
                "it makes the engine run a commandlet (-run=, ...Commandlet), which can reach \
Python; a person can allow it with allow_reload_engine_command_arguments"
            }
            EngineCommandCategory::PythonExecution => {
                "it makes the engine run Python at startup (-ExecutePythonScript=, \
-ExecutorPythonClass=); a person can allow it with allow_reload_engine_command_arguments"
            }
            EngineCommandCategory::ConsoleVariableOverride => {
                "it sets console variables at startup (DPCVars=), read-only ones included; a \
person can allow it with allow_reload_engine_command_arguments"
            }
            EngineCommandCategory::EngineIniOverride => {
                "it overrides an ini file other than the UAIP ini on the command line (-ini:...), \
which can run startup scripts and set variables; a person can allow it with \
allow_reload_engine_command_arguments"
            }
            EngineCommandCategory::PluginLoading => {
                "it makes the engine load plugin code (-Plugin=, -EnablePlugins=, \
-EnableAllPlugins); a person can allow it with allow_reload_engine_command_arguments"
            }
            EngineCommandCategory::ExternalCommandEndpoint => {
                "it opens an endpoint that accepts commands from outside the editor (-messaging, \
TcpMessaging, UdpMessaging_, SessionOwner=, RCWebControlEnable); a person can allow it with \
allow_reload_engine_command_arguments"
            }
        }
    }
}

/// Why a second copy of a flag the bridge passes itself is refused, by lower-cased flag name.
fn bridge_passed_flag_reason(flag_name: &str) -> Option<&'static str> {
    match flag_name {
        UNATTENDED_FLAG_NAME => Some(
            "the bridge decides -unattended itself from launch_attended \
(UAIP_LAUNCH_ATTENDED / config.json); change that setting instead",
        ),
        NOPAUSE_FLAG_NAME => Some("the bridge already passes -nopause on every launch"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------
// Scanner primitives. The text is lower-cased for ASCII only before it is scanned.
// ---------------------------------------------------------------------------------------

/// The argument as characters, with ASCII letters lower-cased and everything else unchanged.
fn lowered(argument: &str) -> Vec<char> {
    argument
        .chars()
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

/// Whether the (lower-case ASCII) pattern occurs at the index.
fn is_match_at(text: &[char], index: usize, pattern: &str) -> bool {
    pattern
        .chars()
        .enumerate()
        .all(|(offset, expected)| text.get(index + offset) == Some(&expected))
}

/// A position begins a token when it is the start of the text or the previous character is
/// not printable ASCII other than `"`.
fn is_token_start(text: &[char], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let previous = text[index - 1] as u32;
    !(previous == EXCLAMATION_MARK_CODE_POINT
        || (FIRST_CODE_POINT_AFTER_QUOTE..=LAST_PRINTABLE_ASCII_CODE_POINT).contains(&previous))
}

/// The left boundary of the engine's key reader: the previous character is not an ASCII
/// letter or digit (or there is none).
fn is_key_boundary(text: &[char], index: usize) -> bool {
    index == 0 || !text[index - 1].is_ascii_alphanumeric()
}

/// Whether the pattern occurs anywhere in the text.
fn has_pattern(text: &[char], pattern: &str) -> bool {
    (0..text.len()).any(|index| is_match_at(text, index, pattern))
}

/// Whether the pattern occurs at a position that is a token start.
fn has_pattern_at_token_start(text: &[char], pattern: &str) -> bool {
    (0..text.len()).any(|index| is_token_start(text, index) && is_match_at(text, index, pattern))
}

/// Whether the pattern occurs at a position that follows a key boundary.
fn has_pattern_after_key_boundary(text: &[char], pattern: &str) -> bool {
    (0..text.len()).any(|index| is_key_boundary(text, index) && is_match_at(text, index, pattern))
}

/// Whether the text carries a SafetyPolicy flag.
fn is_safety_policy_flag(text: &[char]) -> bool {
    has_pattern(text, SAFETY_POLICY_FLAG_PATTERN)
        || has_pattern_at_token_start(text, SAFETY_POLICY_SLASH_FLAG_PATTERN)
}

/// Whether the text carries the engine's override for the UAIP ini at a token start.
fn is_uaip_ini_override(text: &[char]) -> bool {
    has_pattern_at_token_start(text, UAIP_INI_OVERRIDE_PATTERN)
}

/// Whether one extra editor argument is the engine's override for the UAIP ini
/// (`-ini:UAIP:...`).
pub(crate) fn is_uaip_ini_override_argument(argument: &str) -> bool {
    is_uaip_ini_override(&lowered(argument))
}

/// The canonical spelling of the first file-reading switch in the text, if any.
fn find_config_redirect_word(text: &[char]) -> Option<&'static str> {
    /// Pairs of a lower-cased file-reading switch and its canonical spelling.
    const SWITCHES: [(&str, &str); 5] = [
        ("-cmdlinefile=", "CmdLineFile"),
        ("-inifile=", "iniFile"),
        ("-customconfig=", "CustomConfig"),
        ("inibootstrap=", "IniBootstrap"),
        (UAIP_INI_FILE_SWITCH_PATTERN, UAIP_INI_FILE_SWITCH_WORD),
    ];
    for index in 0..text.len() {
        for (pattern, word) in SWITCHES {
            if is_match_at(text, index, pattern) {
                return Some(word);
            }
        }
    }
    None
}

/// Classify an argument an agent supplies for the editor's launch, or return `None` when it
/// may pass.
///
/// The checks run in a fixed order and the first that matches decides the category,
/// whatever the position of the match. The UAIP ini override and config redirect checks run
/// only when the matching flag is true.
pub(crate) fn classify_agent_launch_argument(
    argument: &str,
    should_refuse_uaip_ini_override: bool,
    should_refuse_config_redirect: bool,
) -> Option<LaunchArgumentFinding> {
    let text = lowered(argument);

    if is_safety_policy_flag(&text) {
        return Some(LaunchArgumentFinding {
            category: LaunchArgumentRefusal::SafetyPolicyFlag,
            is_at_token_start: false,
            matched_word: None,
        });
    }

    let is_slash_flag_found = has_pattern_at_token_start(&text, UAIP_SLASH_FLAG_PATTERN);
    if is_slash_flag_found || has_pattern(&text, UAIP_FLAG_PATTERN) {
        let is_at_token_start =
            is_slash_flag_found || has_pattern_at_token_start(&text, UAIP_FLAG_PATTERN);
        return Some(LaunchArgumentFinding {
            category: LaunchArgumentRefusal::UaipFlag,
            is_at_token_start,
            matched_word: None,
        });
    }

    if should_refuse_uaip_ini_override && is_uaip_ini_override(&text) {
        return Some(LaunchArgumentFinding {
            category: LaunchArgumentRefusal::UaipIniOverride,
            is_at_token_start: false,
            matched_word: None,
        });
    }

    if !should_refuse_config_redirect {
        return None;
    }

    let word = find_config_redirect_word(&text)?;
    Some(LaunchArgumentFinding {
        category: LaunchArgumentRefusal::ConfigRedirect,
        is_at_token_start: false,
        matched_word: Some(word),
    })
}

/// Return the category and the reason for refusing to pass the argument to the editor's
/// launch, or `None` when it may be passed. The reason is a clause that follows a subject
/// ("element 2 was refused: it sets ...").
pub(crate) fn find_agent_launch_argument_refusal(
    argument: &str,
    should_refuse_uaip_ini_override: bool,
    should_refuse_config_redirect: bool,
) -> Option<(LaunchArgumentRefusal, String)> {
    let finding = classify_agent_launch_argument(
        argument,
        should_refuse_uaip_ini_override,
        should_refuse_config_redirect,
    )?;
    Some((finding.category, describe_launch_argument_finding(finding)))
}

/// The fixed reason of a finding, as a clause that follows a subject.
fn describe_launch_argument_finding(finding: LaunchArgumentFinding) -> String {
    match finding.category {
        LaunchArgumentRefusal::SafetyPolicyFlag => SAFETY_POLICY_FLAG_REASON.to_owned(),
        LaunchArgumentRefusal::UaipFlag => if finding.is_at_token_start {
            BRIDGE_MANAGED_FLAG_REASON
        } else {
            EMBEDDED_UAIP_FLAG_REASON
        }
        .to_owned(),
        LaunchArgumentRefusal::UaipIniOverride => UAIP_INI_OVERRIDE_REASON.to_owned(),
        LaunchArgumentRefusal::ConfigRedirect => {
            let word = finding.matched_word.unwrap_or_default();
            if word == UAIP_INI_FILE_SWITCH_WORD {
                UAIP_INI_FILE_REDIRECT_REASON.to_owned()
            } else {
                format!(
                    "it contains {word}=, which makes the editor read arguments or settings \
from a file; the bridge cannot inspect that file's content, so a client may not pass it. Write \
the arguments directly in EditorExtraArguments and the settings in the project's Config instead"
                )
            }
        }
    }
}

/// Return every engine-command category the argument matches, in reporting order, without
/// repeats. Empty when none matches. `-ini:uaip:` is not a category, but any other `-ini:`
/// is.
pub(crate) fn classify_engine_command_argument(argument: &str) -> Vec<EngineCommandCategory> {
    let text = lowered(argument);
    let mut categories = Vec::new();

    for category in EngineCommandCategory::ALL {
        let is_matched = match category {
            EngineCommandCategory::ConsoleCommandExecution => {
                has_pattern(&text, "execcmds=")
                    || has_pattern_after_key_boundary(&text, "exec=")
                    || has_pattern(&text, "cmdlink")
            }
            EngineCommandCategory::CommandletLaunch => {
                has_pattern_after_key_boundary(&text, "-run=") || has_pattern(&text, "commandlet")
            }
            EngineCommandCategory::PythonExecution => {
                has_pattern(&text, "-executepythonscript=")
                    || has_pattern(&text, "-executorpythonclass=")
            }
            EngineCommandCategory::ConsoleVariableOverride => has_pattern(&text, "dpcvar"),
            EngineCommandCategory::EngineIniOverride => (0..text.len()).any(|index| {
                is_key_boundary(&text, index)
                    && is_match_at(&text, index, INI_OVERRIDE_PATTERN)
                    && !is_match_at(
                        &text,
                        index + INI_OVERRIDE_PATTERN.len(),
                        UAIP_INI_TARGET_PATTERN,
                    )
            }),
            EngineCommandCategory::PluginLoading => {
                has_pattern(&text, "-plugin=")
                    || has_pattern(&text, "-enableplugins=")
                    || has_pattern(&text, "-enableallplugins")
            }
            EngineCommandCategory::ExternalCommandEndpoint => {
                has_pattern_after_key_boundary(&text, "-messaging")
                    || has_pattern_after_key_boundary(&text, "/messaging")
                    || has_pattern(&text, "tcpmessaging")
                    || has_pattern(&text, "udpmessaging_")
                    || has_pattern(&text, "sessionowner=")
                    || has_pattern(&text, "rcwebcontrolenable")
            }
        };
        if is_matched {
            categories.push(category);
        }
    }
    categories
}

/// Return why the argument must not be passed while the engine-command arguments are not
/// allowed, or `None`. When several categories match, all their reasons are joined.
pub(crate) fn find_engine_command_argument_refusal(argument: &str) -> Option<String> {
    let categories = classify_engine_command_argument(argument);
    if categories.is_empty() {
        return None;
    }
    Some(
        categories
            .iter()
            .map(|category| category.reason())
            .collect::<Vec<_>>()
            .join(ENGINE_COMMAND_REASON_SEPARATOR),
    )
}

/// The switch whose name ends with `ini=`, at any position. It is wider than the config
/// redirect check on purpose and is applied only to what a reload adds.
fn is_widened_config_redirect(text: &[char]) -> bool {
    has_pattern(text, INI_FILE_SWITCH_ENDING)
}

/// One element of a reload's arguments that `find_reload_only_refusals` refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReloadOnlyRefusal {
    /// Position of the element, counted from 0.
    pub(crate) element_index: usize,

    /// The fixed reason when the element carries a widened file-reading switch (no setting
    /// lifts it).
    pub(crate) config_redirect_reason: Option<&'static str>,

    /// The engine-command categories the element matches, refused because the setting is
    /// off. Empty otherwise.
    pub(crate) engine_commands: Vec<EngineCommandCategory>,

    /// The fixed reason for `engine_commands`, or `None` when it is empty.
    pub(crate) engine_command_reason: Option<String>,
}

impl ReloadOnlyRefusal {
    /// The name of the category that refused the element: the file-reading switch when the
    /// element carries one, otherwise its first engine-command category.
    pub(crate) fn category_name(&self) -> &'static str {
        if self.config_redirect_reason.is_some() {
            return LaunchArgumentRefusal::ConfigRedirect.name();
        }
        self.engine_commands
            .first()
            .expect("an element is refused only for a file-reading switch or an engine command")
            .name()
    }
}

/// The result of `find_reload_only_refusals`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ReloadOnlyScreening {
    /// The refused elements, in the order they appear.
    pub(crate) refusals: Vec<ReloadOnlyRefusal>,

    /// Positions of the elements that match an engine-command category and were let
    /// through because the setting is on.
    pub(crate) accepted_engine_command_indexes: Vec<usize>,
}

/// Screen the arguments a reload carries for what only a reload refuses, element by element.
///
/// An element equal to one of the current value is not judged, counted as a multiset:
/// `unchanged_elements` holds how many times each current element may be skipped. The
/// exception is a change in how the engine sees the quotes: unless the arguments equal
/// `current_elements` exactly, when any element has an odd number of double quotes every
/// element is judged, because a changed element can reverse the quote state for the
/// unchanged ones.
pub(crate) fn find_reload_only_refusals(
    arguments: &[String],
    unchanged_elements: &HashMap<String, usize>,
    current_elements: &[String],
    should_allow_engine_command_arguments: bool,
) -> ReloadOnlyScreening {
    let is_identical_to_current = arguments == current_elements;
    let has_odd_quote_element = !is_identical_to_current
        && arguments
            .iter()
            .any(|argument| argument.matches('"').count() % 2 == 1);

    let mut remaining_unchanged = unchanged_elements.clone();
    let mut screening = ReloadOnlyScreening::default();

    for (index, argument) in arguments.iter().enumerate() {
        let skippable_count = if has_odd_quote_element {
            None
        } else {
            remaining_unchanged
                .get_mut(argument)
                .filter(|remaining_count| **remaining_count > 0)
        };
        if let Some(remaining_count) = skippable_count {
            *remaining_count -= 1;
            continue;
        }

        let text = lowered(argument);
        let config_redirect_reason = if is_widened_config_redirect(&text) {
            Some(if has_pattern(&text, UAIP_INI_FILE_SWITCH_PATTERN) {
                UAIP_INI_FILE_REDIRECT_REASON
            } else {
                WIDENED_CONFIG_REDIRECT_REASON
            })
        } else {
            None
        };

        let engine_commands = classify_engine_command_argument(argument);
        let is_engine_command_refused =
            !engine_commands.is_empty() && !should_allow_engine_command_arguments;
        if !engine_commands.is_empty() && should_allow_engine_command_arguments {
            screening.accepted_engine_command_indexes.push(index);
        }

        if config_redirect_reason.is_none() && !is_engine_command_refused {
            continue;
        }

        screening.refusals.push(ReloadOnlyRefusal {
            element_index: index,
            config_redirect_reason,
            engine_commands: if is_engine_command_refused {
                engine_commands
            } else {
                Vec::new()
            },
            engine_command_reason: if is_engine_command_refused {
                find_engine_command_argument_refusal(argument)
            } else {
                None
            },
        });
    }
    screening
}

/// Why a list of extra editor arguments is refused. The element's own text is never
/// included, because it may carry a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchArgumentError {
    /// The element is empty or whitespace only.
    Empty {
        /// Position of the element.
        index: usize,
    },

    /// The element contains a control character (Unicode category Cc).
    ControlCharacter {
        /// Position of the element.
        index: usize,
    },

    /// The element matched a refusal rule.
    Refused {
        /// Position of the element.
        index: usize,
        /// The rule that matched.
        category: LaunchArgumentRefusal,
        /// The fixed reason.
        reason: String,
    },

    /// The element repeats a flag the bridge passes itself.
    RepeatsBridgeFlag {
        /// Position of the element.
        index: usize,
        /// The fixed reason.
        reason: &'static str,
    },
}

impl fmt::Display for LaunchArgumentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LaunchArgumentError::Empty { index } => write!(formatter, "element {index} is empty"),
            LaunchArgumentError::ControlCharacter { index } => write!(
                formatter,
                "element {index} contains a control character, which cannot be passed on the \
editor's command line intact"
            ),
            LaunchArgumentError::Refused { index, reason, .. } => {
                write!(formatter, "element {index} was refused: {reason}")
            }
            LaunchArgumentError::RepeatsBridgeFlag { index, reason } => write!(
                formatter,
                "element {index} repeats a flag the bridge passes itself; {reason}"
            ),
        }
    }
}

impl std::error::Error for LaunchArgumentError {}

/// Whether the character is in Unicode category Cc.
fn is_control_character(character: char) -> bool {
    let code_point = character as u32;
    code_point <= LAST_C0_CONTROL_CODE_POINT
        || (FIRST_DELETE_OR_C1_CODE_POINT..=LAST_C1_CONTROL_CODE_POINT).contains(&code_point)
}

/// The names of the flags an argument sets, without the switch prefix, leading double
/// quotes or any `=value`.
///
/// Pieces are matched rather than only the start of the whole argument because the engine
/// does not see arguments one by one: it re-joins them into a single string and finds a
/// flag anywhere in it that follows whitespace. U+180E counts as a separator because the
/// engine treats it as whitespace although `is_python_space` does not.
fn find_flag_names(text: &[char]) -> Vec<String> {
    /// Whether the character can be part of a flag name.
    fn is_capture_character(character: char) -> bool {
        !is_python_space(character) && character != '=' && character != '"'
    }

    /// Try to match `"*[-/]+([^\s="]+)` from `start`; returns the capture's bounds.
    fn match_from(text: &[char], start: usize) -> Option<(usize, usize)> {
        let mut position = start;
        while text.get(position) == Some(&'"') {
            position += 1;
        }
        let switches_start = position;
        while matches!(text.get(position), Some('-') | Some('/')) {
            position += 1;
        }
        if position == switches_start {
            return None;
        }
        let is_capture_next = text
            .get(position)
            .is_some_and(|&character| is_capture_character(character));
        let capture_start = if is_capture_next {
            position
        } else if position - switches_start >= MINIMUM_SWITCH_RUN_FOR_GIVE_BACK {
            // The switch run gives its last character back to the capture.
            position - 1
        } else {
            return None;
        };
        let mut capture_end = capture_start;
        while text
            .get(capture_end)
            .is_some_and(|&character| is_capture_character(character))
        {
            capture_end += 1;
        }
        Some((capture_start, capture_end))
    }

    let mut names = Vec::new();
    let mut search_from = 0;
    while search_from <= text.len() {
        let mut found: Option<(usize, usize)> = None;
        if search_from == 0 {
            found = match_from(text, 0);
        }
        let is_separator_here = text.get(search_from).is_some_and(|&separator| {
            is_python_space(separator) || separator == MONGOLIAN_VOWEL_SEPARATOR
        });
        if found.is_none() && is_separator_here {
            found = match_from(text, search_from + 1);
        }

        match found {
            Some((capture_start, capture_end)) => {
                names.push(text[capture_start..capture_end].iter().collect());
                search_from = capture_end;
            }
            None => search_from += 1,
        }
    }
    names
}

/// Check extra editor launch arguments. Either every element passes or the whole value is
/// refused.
///
/// An element is refused when it is empty or whitespace only, contains a control character,
/// matches a refusal rule of `find_agent_launch_argument_refusal`, or repeats `-unattended`
/// or `-nopause`, which the bridge passes itself.
///
/// The paths that carry a client's arguments pass `true` for both flags. The arguments a
/// person writes into `UAIP_EDITOR_EXTRA_ARGUMENTS` pass `false`, and so does the launcher's last
/// check, which cannot tell the two origins apart.
pub(crate) fn validate_editor_extra_arguments(
    extra_arguments: &[String],
    should_refuse_uaip_ini_override: bool,
    should_refuse_config_redirect: bool,
) -> Result<(), LaunchArgumentError> {
    for (index, argument) in extra_arguments.iter().enumerate() {
        if argument.chars().all(is_python_space) {
            return Err(LaunchArgumentError::Empty { index });
        }

        if argument.chars().any(is_control_character) {
            return Err(LaunchArgumentError::ControlCharacter { index });
        }

        if let Some(finding) = classify_agent_launch_argument(
            argument,
            should_refuse_uaip_ini_override,
            should_refuse_config_redirect,
        ) {
            return Err(LaunchArgumentError::Refused {
                index,
                category: finding.category,
                reason: describe_launch_argument_finding(finding),
            });
        }

        let characters: Vec<char> = argument.chars().collect();
        for flag_name in find_flag_names(&characters) {
            if let Some(reason) = bridge_passed_flag_reason(&flag_name.to_ascii_lowercase()) {
                return Err(LaunchArgumentError::RepeatsBridgeFlag { index, reason });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// The shared case table, which the editor plugin's own screening is tested against too.
    const CASES_JSON: &str = include_str!("../../contracts/agent_launch_argument_cases.json");

    /// Number of cases the shared case table holds.
    const EXPECTED_CASE_COUNT: usize = 116;

    /// Value the case table's columns hold when a case has no category.
    const NO_CATEGORY: &str = "None";

    #[test]
    fn a_uaip_ini_override_is_recognised_at_a_token_start() {
        assert!(is_uaip_ini_override_argument("-ini:UAIP:[A]:B=C"));
        assert!(is_uaip_ini_override_argument("-ABC -INI:uaip:x"));
        assert!(!is_uaip_ini_override_argument("-ini:Engine:x"));
        assert!(!is_uaip_ini_override_argument("x-ini:UAIP:y"));
    }

    /// Parse the shared case table.
    fn load_cases() -> Vec<Value> {
        serde_json::from_str::<Vec<Value>>(CASES_JSON).expect("the case table is valid JSON")
    }

    /// Read a string column of one case.
    fn text_of<'a>(case: &'a Value, key: &str) -> &'a str {
        case[key].as_str().expect("the column is a string")
    }

    #[test]
    fn case_table_has_116_cases_with_unique_ids() {
        let cases = load_cases();
        assert_eq!(cases.len(), EXPECTED_CASE_COUNT);
        let mut ids: Vec<i64> = cases
            .iter()
            .map(|case| case["id"].as_i64().expect("every case has an integer id"))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), EXPECTED_CASE_COUNT);
    }

    #[test]
    fn classification_matches_the_required_column_of_every_case() {
        for case in load_cases() {
            let input = text_of(&case, "input");
            let mut category = classify_agent_launch_argument(input, true, true)
                .map(|finding| finding.category.name())
                .unwrap_or(NO_CATEGORY);
            // The widened file-reading check only adds ConfigRedirect to an input the
            // first check lets pass.
            if category == NO_CATEGORY {
                let screening =
                    find_reload_only_refusals(&[input.to_owned()], &HashMap::new(), &[], true);
                if screening
                    .refusals
                    .iter()
                    .any(|refusal| refusal.config_redirect_reason.is_some())
                {
                    category = "ConfigRedirect";
                }
            }
            assert_eq!(category, text_of(&case, "required"), "case {}", case["id"]);
        }
    }

    #[test]
    fn engine_command_classification_matches_the_required_column_of_every_case() {
        for case in load_cases() {
            let input = text_of(&case, "input");
            let categories = classify_engine_command_argument(input);
            let described = if categories.is_empty() {
                NO_CATEGORY.to_owned()
            } else {
                categories
                    .iter()
                    .map(|category| category.name())
                    .collect::<Vec<_>>()
                    .join("|")
            };
            assert_eq!(
                described,
                text_of(&case, "required_engine_commands"),
                "case {}",
                case["id"]
            );
        }
    }

    #[test]
    fn the_family_column_follows_from_the_other_columns() {
        for case in load_cases() {
            let has_refusal = text_of(&case, "required") != NO_CATEGORY
                || text_of(&case, "anywhere") != NO_CATEGORY;
            let has_engine_command = text_of(&case, "required_engine_commands") != NO_CATEGORY
                || text_of(&case, "anywhere_engine_commands") != NO_CATEGORY;
            let expected = match (has_refusal, has_engine_command) {
                (true, true) => "Both",
                (true, false) => "R1",
                (false, true) => "EC",
                (false, false) => NO_CATEGORY,
            };
            assert_eq!(text_of(&case, "family"), expected, "case {}", case["id"]);
        }
    }

    #[test]
    fn uaip_flag_finding_records_whether_an_occurrence_is_at_a_token_start() {
        for (argument, expected) in [
            ("-uaip-x", true),
            ("a -uaip-x", true),
            ("/uaip-x", true),
            ("x-uaip-a", false),
            ("-Foo=-uaip-x", false),
            ("x-uaip-a -uaip-b", true),
            ("-uaip-a x-uaip-b", true),
        ] {
            let finding = classify_agent_launch_argument(argument, true, true)
                .expect("the argument carries a UAIP flag");
            assert_eq!(
                finding.category,
                LaunchArgumentRefusal::UaipFlag,
                "{argument}"
            );
            assert_eq!(finding.is_at_token_start, expected, "{argument}");
        }
    }

    #[test]
    fn config_redirect_reports_a_fixed_spelling() {
        let finding = classify_agent_launch_argument("-CMDLINEFILE=x", true, true)
            .expect("the argument carries a file-reading switch");
        assert_eq!(finding.matched_word, Some("CmdLineFile"));
        let finding = classify_agent_launch_argument("a UAIPINI=b", true, true)
            .expect("the argument carries a file-reading switch");
        assert_eq!(finding.matched_word, Some("UAIPINI"));
        assert!(classify_agent_launch_argument("-inifile=x", true, false).is_none());
    }

    #[test]
    fn a_refusal_reason_never_carries_the_argument_text() {
        let secret = "-Foo=-uaip-hunter2secret";
        let (category, reason) = find_agent_launch_argument_refusal(secret, true, true)
            .expect("the argument carries a UAIP flag");
        assert_eq!(category, LaunchArgumentRefusal::UaipFlag);
        assert!(!reason.contains("hunter2secret"));
    }

    #[test]
    fn engine_command_matches_are_listed_in_order() {
        let categories = classify_engine_command_argument(
            "-TcpMessaging -ini:Engine:[A]:B=C -ExecCmds=a -run=B",
        );
        assert_eq!(
            categories,
            vec![
                EngineCommandCategory::ConsoleCommandExecution,
                EngineCommandCategory::CommandletLaunch,
                EngineCommandCategory::EngineIniOverride,
                EngineCommandCategory::ExternalCommandEndpoint,
            ]
        );
    }

    #[test]
    fn validation_refuses_empty_control_and_repeated_bridge_flags() {
        let to_strings = |values: &[&str]| -> Vec<String> {
            values.iter().map(|value| (*value).to_owned()).collect()
        };

        assert_eq!(
            validate_editor_extra_arguments(&to_strings(&["-a", "  "]), true, true),
            Err(LaunchArgumentError::Empty { index: 1 })
        );
        assert_eq!(
            validate_editor_extra_arguments(&to_strings(&["-a\tb"]), true, true),
            Err(LaunchArgumentError::ControlCharacter { index: 0 })
        );
        assert!(matches!(
            validate_editor_extra_arguments(&to_strings(&["-Unattended"]), true, true),
            Err(LaunchArgumentError::RepeatsBridgeFlag { index: 0, .. })
        ));
        assert!(matches!(
            validate_editor_extra_arguments(&to_strings(&["-ExecCmds=foo -nopause"]), true, true),
            Err(LaunchArgumentError::RepeatsBridgeFlag { .. })
        ));
        assert!(matches!(
            validate_editor_extra_arguments(&to_strings(&["\"-nopause"]), true, true),
            Err(LaunchArgumentError::RepeatsBridgeFlag { .. })
        ));
        assert_eq!(
            validate_editor_extra_arguments(
                &to_strings(&["-stomp2malloc", "-abslog=C:/a b/x.log"]),
                true,
                true
            ),
            Ok(())
        );
        // A person-written ini override passes when the flag is off.
        assert_eq!(
            validate_editor_extra_arguments(&to_strings(&["-ini:UAIP:[A]:B=C"]), false, false),
            Ok(())
        );
        assert!(
            validate_editor_extra_arguments(&to_strings(&["-ini:UAIP:[A]:B=C"]), true, false)
                .is_err()
        );
    }

    #[test]
    fn flag_names_follow_the_separator_and_switch_rules() {
        let names = |value: &str| find_flag_names(&value.chars().collect::<Vec<_>>());
        assert_eq!(names("-a=b -c"), vec!["a", "c"]);
        assert_eq!(names("--x"), vec!["x"]);
        assert_eq!(names("-"), Vec::<String>::new());
        assert_eq!(names("--"), vec!["-"]);
        assert_eq!(names("\"-q\"x"), vec!["q"]);
        assert_eq!(names("a-b"), Vec::<String>::new());
    }

    #[test]
    fn reload_only_screening_skips_unchanged_elements_unless_quotes_are_odd() {
        let current = vec!["-DPCVars=a".to_owned()];
        let mut unchanged = HashMap::new();
        unchanged.insert("-DPCVars=a".to_owned(), 1);

        let same = find_reload_only_refusals(&current, &unchanged, &current, false);
        assert!(same.refusals.is_empty());

        let added = vec!["-DPCVars=a".to_owned(), "-run=B".to_owned()];
        let screening = find_reload_only_refusals(&added, &unchanged, &current, false);
        assert_eq!(screening.refusals.len(), 1);
        assert_eq!(screening.refusals[0].element_index, 1);

        let allowed = find_reload_only_refusals(&added, &unchanged, &current, true);
        assert!(allowed.refusals.is_empty());
        assert_eq!(allowed.accepted_engine_command_indexes, vec![1]);

        let odd = vec!["-DPCVars=a".to_owned(), "\"x".to_owned()];
        let screening = find_reload_only_refusals(&odd, &unchanged, &current, false);
        assert_eq!(screening.refusals.len(), 1);
        assert_eq!(screening.refusals[0].element_index, 0);
    }
}
