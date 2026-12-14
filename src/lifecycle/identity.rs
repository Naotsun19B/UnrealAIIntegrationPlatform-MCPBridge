//! Deciding whose editor answers on the port.
//!
//! Everything here is a pure judgement over facts the caller gathered (the instance proof,
//! the HealthCheck's project path, the process table's answer about the listener), so each
//! branch can be tested without a network or a process. The actor gathers the facts.

use std::net::Ipv4Addr;

use super::state::{PortOccupiedReason, RefusalKind};
use crate::platform::{PlatformError, PortOwnerBackend, ProcessQuery};

/// The key of the HealthCheck result that names the project the editor has open.
pub(crate) const HEALTH_CHECK_PROJECT_FILE_PATH_KEY: &str = "ProjectFilePath";

/// The detail text of a refusal because another process took a launched editor's port.
pub(crate) const LOST_PORT_DETAIL: &str =
    "another process, not the editor this bridge launched, is listening on the port";

/// Outcome of comparing a project path a peer reported with the configured one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathComparison {
    /// The reported path names the configured project file.
    Match,

    /// The reported path is an ordinary local path naming a different file.
    Mismatch,

    /// The reported path cannot be compared without touching the file system, so it proves
    /// nothing either way.
    Uncomparable,
}

/// A comparison key for a local, absolute Windows path, or `None` when there is none.
///
/// Computed from the text alone: the path comes from a peer that has not proven who it is,
/// and resolving it would let that peer make this bridge open a network share or a device.
/// `/` and `\` are alike, `.` and `..` segments are folded lexically and the result is
/// case-folded. UNC and device paths, relative and drive-relative paths, and anything
/// containing a NUL have no key.
pub(crate) fn lexical_project_path_key(path_text: &str) -> Option<String> {
    if path_text.is_empty() || path_text.contains('\0') {
        return None;
    }
    let normalised = path_text.replace('/', "\\");
    if normalised.starts_with("\\\\") {
        return None;
    }
    let mut characters = normalised.chars();
    let drive = characters.next()?;
    if !drive.is_ascii_alphabetic() || characters.next()? != ':' || characters.next()? != '\\' {
        return None;
    }
    let remainder: String = characters.collect();
    let mut folded: Vec<&str> = Vec::new();
    for part in remainder.split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                folded.pop();
            }
            other => folded.push(other),
        }
    }
    Some(format!("{drive}:\\{}", folded.join("\\")).to_lowercase())
}

/// The configured `.uproject` path prepared once for comparisons.
///
/// Two keys are kept: how the configured value reads, and where it leads once links on this
/// machine are followed. A reported path matches when its lexical key equals either, so a
/// project opened through a junction is still recognised while the reported value itself is
/// never resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfiguredProjectPath {
    /// The key of the path as the configuration spells it; `None` when it has none.
    lexical_key: Option<String>,

    /// The key of the path after links on this machine are followed; `None` when it has none.
    resolved_key: Option<String>,
}

impl ConfiguredProjectPath {
    /// Prepare the path as it appears in the configuration.
    pub(crate) fn from_config_value(uproject_path: &str) -> Self {
        if uproject_path.is_empty() {
            return Self {
                lexical_key: None,
                resolved_key: None,
            };
        }
        // A path that cannot be made absolute or resolved simply has no key of that kind.
        let lexical_key = lexical_project_path_key(uproject_path).or_else(|| {
            std::path::absolute(uproject_path)
                .ok()
                .and_then(|absolute| lexical_project_path_key(&absolute.to_string_lossy()))
        });
        let resolved_key = crate::platform::resolve_path(std::path::Path::new(uproject_path))
            .ok()
            .and_then(|resolved| lexical_project_path_key(&resolved.to_string_lossy()));
        Self {
            lexical_key,
            resolved_key,
        }
    }

    /// Compare a path a peer reported with this configured path.
    pub(crate) fn compare(&self, reported_path: &str) -> PathComparison {
        let Some(reported_key) = lexical_project_path_key(reported_path) else {
            return PathComparison::Uncomparable;
        };
        let keys = [&self.lexical_key, &self.resolved_key];
        if keys.iter().all(|key| key.is_none()) {
            return PathComparison::Uncomparable;
        }
        if keys
            .iter()
            .any(|key| key.as_deref() == Some(reported_key.as_str()))
        {
            PathComparison::Match
        } else {
            PathComparison::Mismatch
        }
    }
}

/// What the identity handshake found out about the peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IdentityOutcome {
    /// The peer is this project's editor.
    Match,

    /// The peer has a different project open (or could not sign with this project's secret).
    Mismatch,

    /// The peer answered but could not say which project it has open.
    Unverifiable(Option<PathComparison>),

    /// No handshake could be completed.
    Unreachable,
}

/// Decide the outcome from the HealthCheck's reported project path (the instance proof was
/// asked first and could not decide).
pub(crate) fn outcome_from_reported_path(
    reported_path: Option<&str>,
    configured_project_path: &ConfiguredProjectPath,
    has_configured_path: bool,
) -> IdentityOutcome {
    let Some(reported) = reported_path.filter(|path| !path.is_empty()) else {
        return IdentityOutcome::Unverifiable(None);
    };
    if !has_configured_path {
        return IdentityOutcome::Unverifiable(None);
    }
    match configured_project_path.compare(reported) {
        PathComparison::Match => IdentityOutcome::Match,
        PathComparison::Mismatch => IdentityOutcome::Mismatch,
        PathComparison::Uncomparable => {
            IdentityOutcome::Unverifiable(Some(PathComparison::Uncomparable))
        }
    }
}

/// What the process table says about the process listening on the port, while the bridge
/// holds a live process of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnListenerVerdict {
    /// The listener is the bridge's own process or one of its descendants.
    Ours,

    /// The listener is another process.
    NotOurs,

    /// The table cannot attribute the listener (no listener, several, or not decidable).
    Unknown,

    /// The platform cannot tell at all.
    Unsupported,
}

/// The listener lookup and the verdict reached from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListenerFinding {
    /// The verdict about the bridge's own process.
    pub(crate) verdict: OwnListenerVerdict,

    /// The process id when exactly one process listens.
    pub(crate) sole_listener: Option<u32>,

    /// How many processes listen (0 when the lookup failed).
    pub(crate) listener_count: usize,
}

/// Look up who listens on the port on the loopback address.
fn listeners<O: PortOwnerBackend>(owner: &O, port: u16) -> Result<Vec<u32>, PlatformError> {
    let mut process_ids = owner.listening_process_ids(Ipv4Addr::LOCALHOST, port)?;
    process_ids.sort_unstable();
    process_ids.dedup();
    Ok(process_ids)
}

/// The process id of the sole listener, if the lookup found exactly one.
pub(crate) fn find_sole_listener<O: PortOwnerBackend>(owner: &O, port: u16) -> Option<u32> {
    match listeners(owner, port) {
        Ok(process_ids) if process_ids.len() == 1 => Some(process_ids[0]),
        _ => None,
    }
}

/// Classify the listener while the bridge holds the live process `expected_process_id`.
pub(crate) fn classify_own_listener<O: PortOwnerBackend, Q: ProcessQuery>(
    owner: &O,
    processes: &Q,
    port: u16,
    expected_process_id: u32,
) -> ListenerFinding {
    let process_ids = match listeners(owner, port) {
        Ok(process_ids) => process_ids,
        Err(PlatformError::Unsupported) => {
            return ListenerFinding {
                verdict: OwnListenerVerdict::Unsupported,
                sole_listener: None,
                listener_count: 0,
            };
        }
        Err(_) => {
            return ListenerFinding {
                verdict: OwnListenerVerdict::Unknown,
                sole_listener: None,
                listener_count: 0,
            };
        }
    };
    let listener_count = process_ids.len();
    if listener_count != 1 {
        return ListenerFinding {
            verdict: OwnListenerVerdict::Unknown,
            sole_listener: None,
            listener_count,
        };
    }
    let listener = process_ids[0];
    let own_listener_verdict = if listener == expected_process_id {
        OwnListenerVerdict::Ours
    } else {
        match processes.is_descendant(listener, expected_process_id) {
            Ok(true) => OwnListenerVerdict::Ours,
            Ok(false) => OwnListenerVerdict::NotOurs,
            Err(_) => OwnListenerVerdict::Unknown,
        }
    };
    ListenerFinding {
        verdict: own_listener_verdict,
        sole_listener: Some(listener),
        listener_count,
    }
}

/// What the check decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Adopt the peer as this project's editor. `is_unverified_accepted` is true when the
    /// peer could not report its project and the relaxation let it through.
    Adopt {
        /// Whether the peer was accepted without a confirmed project.
        is_unverified_accepted: bool,
    },

    /// Leave the state as it is: the handshake could not be completed with an editor that
    /// is already known.
    Keep,

    /// Refuse the port.
    Refuse {
        /// Why the port is refused.
        reason: PortOccupiedReason,

        /// Kind of the refusal, when it has one.
        kind: Option<RefusalKind>,
    },
}

/// The facts the final judgement needs besides the outcome.
#[derive(Debug, Clone, Copy)]
pub(crate) struct JudgeFacts {
    /// The bridge holds a live process of its own, so the check is about that process.
    pub(crate) is_own_process_expected: bool,

    /// The listener was shown to be the bridge's own process.
    pub(crate) is_own_listener: bool,

    /// The check runs for a launch that has not been verified yet.
    pub(crate) is_launch_route: bool,

    /// The bridge has no editor recorded (ownership is none).
    pub(crate) has_no_ownership: bool,

    /// The instance proof positively showed the peer is not this project's editor.
    pub(crate) is_proof_mismatch: bool,

    /// The configuration lets an editor without a project report be attached.
    pub(crate) is_unverified_attach_allowed: bool,

    /// The listener is the process already known to have taken a launched editor's port.
    pub(crate) has_listener_taken_launched_port: bool,
}

/// Turn the outcome of a consistent identity check into a decision. A check about the
/// bridge's own live process, and any check for a launch, is strict: an editor that cannot
/// report its project is refused whatever the relaxation says, because the relaxation exists
/// for older editors this bridge did not start.
pub(crate) fn judge(identity_outcome: IdentityOutcome, judge_facts: JudgeFacts) -> Decision {
    let is_strict = judge_facts.is_own_process_expected || judge_facts.is_launch_route;
    match identity_outcome {
        IdentityOutcome::Match => Decision::Adopt {
            is_unverified_accepted: false,
        },
        IdentityOutcome::Unverifiable(path_comparison) => {
            let refusal_kind = if path_comparison == Some(PathComparison::Uncomparable) {
                RefusalKind::UncomparablePath
            } else {
                RefusalKind::NotReported
            };
            if !is_strict
                && judge_facts.is_unverified_attach_allowed
                && !judge_facts.has_listener_taken_launched_port
            {
                Decision::Adopt {
                    is_unverified_accepted: true,
                }
            } else {
                Decision::Refuse {
                    reason: PortOccupiedReason::ProjectNotReported,
                    kind: Some(refusal_kind),
                }
            }
        }
        IdentityOutcome::Unreachable => {
            if judge_facts.is_launch_route || judge_facts.has_no_ownership {
                Decision::Refuse {
                    reason: PortOccupiedReason::Unconfirmed,
                    kind: None,
                }
            } else {
                // An editor already known: a failed handshake says the command layer is
                // busy, not that the port changed hands.
                Decision::Keep
            }
        }
        IdentityOutcome::Mismatch => {
            let refusal_kind = if judge_facts.is_proof_mismatch {
                if judge_facts.is_own_listener {
                    RefusalKind::ConfigProofMismatch
                } else {
                    RefusalKind::OtherProject
                }
            } else if judge_facts.is_own_listener {
                RefusalKind::PathMismatch
            } else {
                RefusalKind::OtherProject
            };
            Decision::Refuse {
                reason: PortOccupiedReason::ProjectMismatch,
                kind: Some(refusal_kind),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{DescendantQuery, ProcessIdentity};

    #[test]
    fn the_key_folds_separators_dots_and_case() {
        assert_eq!(
            lexical_project_path_key("C:/Work/./Sub/../Game/Game.uproject"),
            Some("c:\\work\\game\\game.uproject".to_owned())
        );
        assert_eq!(
            lexical_project_path_key("c:\\WORK\\\\Game"),
            Some("c:\\work\\game".to_owned())
        );
    }

    #[test]
    fn unc_device_relative_and_nul_paths_have_no_key() {
        for text in [
            "",
            "\\\\server\\share\\a.uproject",
            "\\\\?\\C:\\a.uproject",
            "relative\\a.uproject",
            "C:a.uproject",
            "C:",
            "\\a.uproject",
            "C:\\a\0b",
        ] {
            assert_eq!(lexical_project_path_key(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_reported_path_is_compared_without_touching_the_file_system() {
        let configured_project_path =
            ConfiguredProjectPath::from_config_value("C:\\Work\\Game\\Game.uproject");
        assert_eq!(
            configured_project_path.compare("c:/work/game/GAME.uproject"),
            PathComparison::Match
        );
        assert_eq!(
            configured_project_path.compare("C:\\Other\\Game.uproject"),
            PathComparison::Mismatch
        );
        assert_eq!(
            configured_project_path.compare("\\\\server\\share\\Game.uproject"),
            PathComparison::Uncomparable
        );
        let nothing = ConfiguredProjectPath::from_config_value("");
        assert_eq!(
            nothing.compare("C:\\Work\\Game.uproject"),
            PathComparison::Uncomparable
        );
    }

    #[test]
    fn the_reported_path_decides_the_outcome() {
        let configured_project_path =
            ConfiguredProjectPath::from_config_value("C:\\Work\\Game.uproject");
        let outcome = |reported: Option<&str>| {
            outcome_from_reported_path(reported, &configured_project_path, true)
        };
        assert_eq!(
            outcome(Some("C:\\Work\\Game.uproject")),
            IdentityOutcome::Match
        );
        assert_eq!(
            outcome(Some("C:\\Else\\Game.uproject")),
            IdentityOutcome::Mismatch
        );
        assert_eq!(outcome(None), IdentityOutcome::Unverifiable(None));
        assert_eq!(outcome(Some("")), IdentityOutcome::Unverifiable(None));
        assert_eq!(
            outcome(Some("\\\\h\\s\\Game.uproject")),
            IdentityOutcome::Unverifiable(Some(PathComparison::Uncomparable))
        );
        assert_eq!(
            outcome_from_reported_path(
                Some("C:\\Work\\Game.uproject"),
                &configured_project_path,
                false
            ),
            IdentityOutcome::Unverifiable(None)
        );
    }

    /// A port-owner lookup that answers with a fixed result.
    struct FakeOwner(Result<Vec<u32>, ()>);

    impl PortOwnerBackend for FakeOwner {
        fn listening_process_ids(
            &self,
            _host: Ipv4Addr,
            _port: u16,
        ) -> Result<Vec<u32>, PlatformError> {
            match &self.0 {
                Ok(process_ids) => Ok(process_ids.clone()),
                Err(()) => Err(PlatformError::Os(5)),
            }
        }
    }

    /// A process table whose only meaningful answer is the descendant query.
    struct FakeProcesses {
        /// The answer to every descendant query.
        descendant: Result<bool, ()>,
    }

    impl ProcessQuery for FakeProcesses {
        fn identity(&self, _process_id: u32) -> Result<Option<ProcessIdentity>, PlatformError> {
            Ok(None)
        }
        fn is_alive(&self, _process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(true)
        }
        fn is_descendant(&self, _process_id: u32, _ancestor: u32) -> Result<bool, PlatformError> {
            self.descendant
                .map_err(|()| PlatformError::Undecidable("test"))
        }
        fn find_live_descendants(
            &self,
            _query: &DescendantQuery<'_>,
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            Ok(Vec::new())
        }
        fn find_live_processes(
            &self,
            _name_patterns: &[String],
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            Ok(Vec::new())
        }
        fn read_command_line(
            &self,
            _process_identity: &ProcessIdentity,
        ) -> Result<Option<String>, PlatformError> {
            Ok(None)
        }
        fn terminate(&self, _process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(false)
        }
    }

    /// Classify with a fake port owner and a fake process table.
    fn classify(owner: Result<Vec<u32>, ()>, descendant: Result<bool, ()>) -> ListenerFinding {
        classify_own_listener(&FakeOwner(owner), &FakeProcesses { descendant }, 1234, 10)
    }

    #[test]
    fn the_listener_is_classified_against_the_bridges_own_process() {
        assert_eq!(
            classify(Ok(vec![10]), Ok(false)).verdict,
            OwnListenerVerdict::Ours
        );
        assert_eq!(
            classify(Ok(vec![11]), Ok(true)).verdict,
            OwnListenerVerdict::Ours
        );
        let stranger = classify(Ok(vec![11]), Ok(false));
        assert_eq!(stranger.verdict, OwnListenerVerdict::NotOurs);
        assert_eq!(stranger.sole_listener, Some(11));
        assert_eq!(
            classify(Ok(vec![11]), Err(())).verdict,
            OwnListenerVerdict::Unknown
        );
        assert_eq!(
            classify(Ok(vec![]), Ok(true)).verdict,
            OwnListenerVerdict::Unknown
        );
        let shared = classify(Ok(vec![10, 11]), Ok(true));
        assert_eq!(shared.verdict, OwnListenerVerdict::Unknown);
        assert_eq!(shared.listener_count, 2);
        assert_eq!(
            classify(Err(()), Ok(true)).verdict,
            OwnListenerVerdict::Unknown
        );
    }

    /// Facts of a plain foreign editor with no relaxation and no launch.
    fn judge_facts() -> JudgeFacts {
        JudgeFacts {
            is_own_process_expected: false,
            is_own_listener: false,
            is_launch_route: false,
            has_no_ownership: true,
            is_proof_mismatch: false,
            is_unverified_attach_allowed: false,
            has_listener_taken_launched_port: false,
        }
    }

    #[test]
    fn a_matching_peer_is_adopted() {
        assert_eq!(
            judge(IdentityOutcome::Match, judge_facts()),
            Decision::Adopt {
                is_unverified_accepted: false
            }
        );
    }

    #[test]
    fn an_unreported_project_is_accepted_only_by_the_relaxation_for_foreign_editors() {
        let unreported = IdentityOutcome::Unverifiable(None);
        let refused = Decision::Refuse {
            reason: PortOccupiedReason::ProjectNotReported,
            kind: Some(RefusalKind::NotReported),
        };
        assert_eq!(judge(unreported, judge_facts()), refused);
        let relaxed = JudgeFacts {
            is_unverified_attach_allowed: true,
            ..judge_facts()
        };
        assert_eq!(
            judge(unreported, relaxed),
            Decision::Adopt {
                is_unverified_accepted: true
            }
        );
        for strict in [
            JudgeFacts {
                is_own_process_expected: true,
                ..relaxed
            },
            JudgeFacts {
                is_launch_route: true,
                ..relaxed
            },
            JudgeFacts {
                has_listener_taken_launched_port: true,
                ..relaxed
            },
        ] {
            assert_eq!(judge(unreported, strict), refused);
        }
        assert_eq!(
            judge(
                IdentityOutcome::Unverifiable(Some(PathComparison::Uncomparable)),
                judge_facts()
            ),
            Decision::Refuse {
                reason: PortOccupiedReason::ProjectNotReported,
                kind: Some(RefusalKind::UncomparablePath)
            }
        );
    }

    #[test]
    fn an_unreachable_handshake_keeps_a_known_editor_and_refuses_the_rest() {
        let known = JudgeFacts {
            has_no_ownership: false,
            ..judge_facts()
        };
        assert_eq!(judge(IdentityOutcome::Unreachable, known), Decision::Keep);
        let unconfirmed = Decision::Refuse {
            reason: PortOccupiedReason::Unconfirmed,
            kind: None,
        };
        assert_eq!(
            judge(IdentityOutcome::Unreachable, judge_facts()),
            unconfirmed
        );
        assert_eq!(
            judge(
                IdentityOutcome::Unreachable,
                JudgeFacts {
                    is_launch_route: true,
                    ..known
                }
            ),
            unconfirmed
        );
    }

    #[test]
    fn a_mismatch_names_whose_configuration_disagrees() {
        let mismatch = |judge_facts: JudgeFacts| match judge(IdentityOutcome::Mismatch, judge_facts)
        {
            Decision::Refuse { reason, kind } => {
                assert_eq!(reason, PortOccupiedReason::ProjectMismatch);
                kind
            }
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(mismatch(judge_facts()), Some(RefusalKind::OtherProject));
        let own = JudgeFacts {
            is_own_listener: true,
            ..judge_facts()
        };
        assert_eq!(mismatch(own), Some(RefusalKind::PathMismatch));
        let proof = JudgeFacts {
            is_proof_mismatch: true,
            ..judge_facts()
        };
        assert_eq!(mismatch(proof), Some(RefusalKind::OtherProject));
        let own_proof = JudgeFacts {
            is_proof_mismatch: true,
            ..own
        };
        assert_eq!(mismatch(own_proof), Some(RefusalKind::ConfigProofMismatch));
    }
}
