//! The sentences a refusal of the port is reported with.
//!
//! The wording matches the Python bridge, so that a client sees the same guidance from both.
//! No sentence names a process id.

use crate::lifecycle::state::{LostPortOutcome, PortOccupiedReason, RefusalKind};

/// Stands in for the project file when the configuration names none.
const UNAVAILABLE_TEXT: &str = "<unavailable>";

/// Stands in for the check's detail when the refusal is reported after the check ran, from
/// the recorded reason alone.
pub(crate) const DETAIL_IN_LOG_TEXT: &str = "the check that refused it is in the bridge log";

/// Everything the wording of a refusal depends on.
pub(crate) struct PortRefusal<'text> {
    /// The port the bridge is configured to use.
    pub(crate) port: u16,

    /// The project file from the configuration; empty when none is configured.
    pub(crate) uproject: &'text str,

    /// Why the port was refused.
    pub(crate) reason: PortOccupiedReason,

    /// The kind of mismatch, when the reason carries one.
    pub(crate) kind: Option<RefusalKind>,

    /// What happened to the launched editor, for a lost port.
    pub(crate) lost_port_outcome: Option<LostPortOutcome>,

    /// Whether the refusal is about an editor this bridge launched.
    pub(crate) was_launched: bool,

    /// What the check found out about the holder.
    pub(crate) detail: &'text str,
}

/// Word the error a refusal of the port is raised with. A refusal about an editor this bridge
/// launched is worded as what happened to that editor, and says that it was left running
/// whenever it was, so nobody closes it with unsaved work.
pub(crate) fn describe_port_refusal(port_refusal: &PortRefusal<'_>) -> String {
    let port = port_refusal.port;
    let detail = port_refusal.detail;
    let uproject = if port_refusal.uproject.is_empty() {
        UNAVAILABLE_TEXT
    } else {
        port_refusal.uproject
    };

    if port_refusal.reason == PortOccupiedReason::LaunchedEditorLostPort {
        return match port_refusal.lost_port_outcome {
            Some(LostPortOutcome::Closed) => format!(
                "The editor this bridge launched could not take port {port}; another process is \
                 already listening on it. No command or credential was sent to that process, and \
                 the editor this bridge launched was closed. Close the other editor, or give each \
                 project its own http_port in config.json."
            ),
            Some(LostPortOutcome::CloseFailed) => format!(
                "The editor this bridge launched could not take port {port}; another process is \
                 already listening on it. No command or credential was sent to that process, and \
                 the editor this bridge launched could not be closed; close the editor for \
                 '{uproject}' manually. Then close the other editor, or give each project its own \
                 http_port in config.json."
            ),
            _ => format!(
                "The editor this bridge launched no longer holds port {port}; another process is \
                 listening on it. Nothing was sent to that process. The editor for \
                 '{uproject}' was left running so that unsaved work is not lost; save and close \
                 it, then close the other process or give each project its own http_port in \
                 config.json."
            ),
        };
    }

    if port_refusal.reason == PortOccupiedReason::Unconfirmed {
        if port_refusal.was_launched {
            return format!(
                "The editor this bridge launched answered on port {port}, but it could not be \
                 confirmed as this project's UAIP editor ({detail}). It was left running and \
                 nothing else was launched; retry shortly. If this keeps happening, close the \
                 other process on the port, or change 'http_port' in config.json."
            );
        }
        return format!(
            "Port {port} is open, but whatever holds it could not be confirmed as this \
             project's UAIP editor ({detail}). If this project's editor is running and busy, \
             retry shortly. Otherwise change 'http_port' in config.json, or stop the process \
             that holds the port."
        );
    }

    match port_refusal.kind {
        Some(RefusalKind::ConfigProofMismatch) => {
            return format!(
                "The editor on port {port} is the process this bridge launched, but it failed \
                 this project's instance proof ({detail}). It was left running. Check that the \
                 editor was not started with an argument that moves its Saved folder, then \
                 restart it."
            );
        }
        Some(RefusalKind::PathMismatch) => {
            return format!(
                "The editor on port {port} is the process this bridge launched, but it reports \
                 a different project file ({detail}). It was left running. Check that \
                 'uproject_path' in config.json and the project the editor opened name the same \
                 project."
            );
        }
        Some(RefusalKind::UncomparablePath) => {
            let prefix = if port_refusal.was_launched {
                format!("The editor this bridge launched answered on port {port}, but")
            } else {
                format!("The editor on port {port} answered, but")
            };
            return format!(
                "{prefix} its project could not be compared with this project ({detail}). Open \
                 the project through a drive-letter path."
            );
        }
        _ => {}
    }

    if port_refusal.was_launched {
        if port_refusal.reason == PortOccupiedReason::ProjectNotReported {
            return format!(
                "The editor this bridge launched answered on port {port}, but it did not report \
                 which project it has open ({detail}). It was left running. Update the UAIP \
                 plugin in the project, or enable allow_unverified_attach in config.json for an \
                 editor this bridge did not launch."
            );
        }
        return format!(
            "The editor this bridge launched did not answer on port {port}; a different \
             project's editor is answering instead ({detail}). Close the other editor, or give \
             each project its own http_port in config.json."
        );
    }
    format!(
        "Port {port} is occupied by a process that is not this project's UAIP editor \
         ({detail}). Change 'http_port' in config.json, or stop the process that holds the port."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refusal of the given reason with fixed, neutral values for everything else.
    fn refusal_of(occupied_reason: PortOccupiedReason) -> PortRefusal<'static> {
        PortRefusal {
            port: 8080,
            uproject: "C:/Work/Game.uproject",
            reason: occupied_reason,
            kind: None,
            lost_port_outcome: None,
            was_launched: false,
            detail: "the detail",
        }
    }

    #[test]
    fn an_unconfirmed_holder_is_worded_by_whether_the_bridge_launched_it() {
        let foreign = describe_port_refusal(&refusal_of(PortOccupiedReason::Unconfirmed));
        assert!(foreign.starts_with("Port 8080 is open, but whatever holds it"));
        assert!(foreign.contains("(the detail)"));

        let launched = describe_port_refusal(&PortRefusal {
            was_launched: true,
            ..refusal_of(PortOccupiedReason::Unconfirmed)
        });
        assert!(launched.starts_with("The editor this bridge launched answered on port 8080"));
        assert!(launched.contains("It was left running"));
    }

    #[test]
    fn a_lost_port_says_what_became_of_the_launched_editor() {
        let word = |outcome| {
            describe_port_refusal(&PortRefusal {
                lost_port_outcome: Some(outcome),
                ..refusal_of(PortOccupiedReason::LaunchedEditorLostPort)
            })
        };
        assert!(word(LostPortOutcome::Closed).contains("was closed."));
        assert!(word(LostPortOutcome::CloseFailed)
            .contains("close the editor for 'C:/Work/Game.uproject' manually"));
        assert!(word(LostPortOutcome::LeftRunning).contains("was left running so that unsaved"));
    }

    #[test]
    fn a_missing_project_file_is_shown_as_unavailable() {
        let text = describe_port_refusal(&PortRefusal {
            uproject: "",
            lost_port_outcome: Some(LostPortOutcome::LeftRunning),
            ..refusal_of(PortOccupiedReason::LaunchedEditorLostPort)
        });
        assert!(text.contains("'<unavailable>'"));
    }

    #[test]
    fn each_mismatch_kind_gets_its_own_guidance() {
        let word = |refusal_kind| {
            describe_port_refusal(&PortRefusal {
                kind: Some(refusal_kind),
                ..refusal_of(PortOccupiedReason::ProjectMismatch)
            })
        };
        assert!(
            word(RefusalKind::ConfigProofMismatch).contains("failed this project's instance proof")
        );
        assert!(word(RefusalKind::PathMismatch).contains("reports a different project file"));
        assert!(word(RefusalKind::UncomparablePath)
            .starts_with("The editor on port 8080 answered, but"));
    }

    #[test]
    fn an_editor_that_does_not_report_its_project_is_worded_by_launch() {
        let launched = describe_port_refusal(&PortRefusal {
            kind: Some(RefusalKind::NotReported),
            was_launched: true,
            ..refusal_of(PortOccupiedReason::ProjectNotReported)
        });
        assert!(launched.contains("did not report which project it has open"));
        assert!(launched.contains("allow_unverified_attach"));
    }

    #[test]
    fn another_projects_editor_is_worded_by_launch() {
        let foreign = describe_port_refusal(&PortRefusal {
            kind: Some(RefusalKind::OtherProject),
            ..refusal_of(PortOccupiedReason::ProjectMismatch)
        });
        assert!(
            foreign.starts_with("Port 8080 is occupied by a process that is not this project's")
        );

        let launched = describe_port_refusal(&PortRefusal {
            kind: Some(RefusalKind::OtherProject),
            was_launched: true,
            ..refusal_of(PortOccupiedReason::ProjectMismatch)
        });
        assert!(launched.contains("a different project's editor is answering instead"));
    }
}
