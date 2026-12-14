//! The editor lifecycle states, who owns the editor, and the table of allowed transitions.
//!
//! Two axes describe the editor the bridge deals with: the state (seven values) and the
//! ownership (three values). Only the combinations listed in [`is_valid_combination`] exist.
//! Every change goes through [`StateMachine::apply`], which consults [`next_combination`],
//! so an unlisted change is an error instead of a silent write.

use std::fmt;

/// Lifecycle state of the editor as the bridge observed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum EditorState {
    /// The port is down and no editor process is known.
    Stopped,

    /// An editor launch is in progress (or its wait ran out with the editor unverified).
    Starting,

    /// The editor answers and its project identity was verified.
    Running,

    /// The port listens but the ping is not answered, for an editor that was once verified.
    Unresponsive,

    /// Something holds the port and the bridge refuses to treat it as this project's editor.
    PortOccupied,

    /// The port is down for an editor the bridge has a stake in, and it did not exit cleanly.
    Crashed,

    /// An editor restart is in progress.
    Restarting,
}

impl EditorState {
    /// Every state, in declaration order.
    #[cfg(test)]
    pub(crate) const ALL: [EditorState; 7] = [
        EditorState::Stopped,
        EditorState::Starting,
        EditorState::Running,
        EditorState::Unresponsive,
        EditorState::PortOccupied,
        EditorState::Crashed,
        EditorState::Restarting,
    ];

    /// The name the status report shows.
    pub(crate) fn name(self) -> &'static str {
        match self {
            EditorState::Stopped => "STOPPED",
            EditorState::Starting => "STARTING",
            EditorState::Running => "RUNNING",
            EditorState::Unresponsive => "UNRESPONSIVE",
            EditorState::PortOccupied => "PORT_OCCUPIED",
            EditorState::Crashed => "CRASHED",
            EditorState::Restarting => "RESTARTING",
        }
    }

    /// States with an editor session worth addressing a request to. Deliberately not "a
    /// process exists": for `Crashed` and `PortOccupied` the right move is a fresh editor.
    pub(crate) fn is_active_session(self) -> bool {
        matches!(
            self,
            EditorState::Running
                | EditorState::Unresponsive
                | EditorState::Starting
                | EditorState::Restarting
        )
    }
}

impl fmt::Display for EditorState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// Whether the bridge started the editor itself or attached to one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Ownership {
    /// No editor has been launched or attached to.
    None,

    /// The bridge launched the editor process and holds its handle.
    Owned,

    /// The bridge attached to an editor it did not launch.
    Attached,
}

impl Ownership {
    /// Every ownership, in declaration order.
    #[cfg(test)]
    pub(crate) const ALL: [Ownership; 3] = [Ownership::None, Ownership::Owned, Ownership::Attached];

    /// The name the status report shows.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Ownership::None => "NONE",
            Ownership::Owned => "OWNED",
            Ownership::Attached => "ATTACHED",
        }
    }
}

/// Why `PortOccupied` was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PortOccupiedReason {
    /// The process on the port belongs to a different project.
    ProjectMismatch,

    /// The process on the port is a UAIP editor that does not say which project it runs.
    ProjectNotReported,

    /// The holder could not be confirmed as this project's editor.
    Unconfirmed,

    /// The editor the bridge launched did not take the port, and another process did.
    LaunchedEditorLostPort,
}

/// What happened to the bridge's own editor when it was found not to hold the port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LostPortOutcome {
    /// The launched editor was closed by the bridge.
    Closed,

    /// The bridge tried to close the launched editor and could not.
    CloseFailed,

    /// The launched editor was left running because it may hold unsaved work.
    LeftRunning,
}

/// Why a project mismatch was recorded, for choosing the guidance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefusalKind {
    /// The bridge's own editor failed the instance proof.
    ConfigProofMismatch,

    /// The editor reported a project path that differs from the configured one.
    PathMismatch,

    /// The reported path cannot be compared without touching the file system.
    UncomparablePath,

    /// A different project's editor is answering.
    OtherProject,

    /// The editor answered without reporting its project.
    NotReported,
}

/// A fact that moves the lifecycle from one combination to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StateEvent {
    /// A fresh editor is about to be launched.
    LaunchStarted,

    /// The editor is being closed and relaunched.
    RestartStarted,

    /// The wait for the launched editor ran out while it is still unverified.
    LaunchWaitExpired,

    /// The launched process exited before it could be verified.
    LaunchProcessExited,

    /// The identity of the peer on the port was verified.
    PeerVerified,

    /// The ping was answered.
    PingAnswered,

    /// The ping was not answered although the port listens.
    PingSilent,

    /// The port is down and a crash is evident.
    PortDownCrashed,

    /// The port is down but a successor is expected; wait for it.
    PortDownAwaitingSuccessor,

    /// The port is down and the editor is gone.
    PortDownGone,

    /// The peer on the port was refused.
    PortRefused,

    /// The editor was stopped on purpose, or the bridge forgot it.
    Stopped,
}

impl StateEvent {
    /// Events a health poll may conclude. A poll never writes while the launched editor is
    /// unverified, because only the launch path decides about that editor.
    pub(crate) fn is_poll_conclusion(self) -> bool {
        matches!(
            self,
            StateEvent::PingSilent
                | StateEvent::PortDownCrashed
                | StateEvent::PortDownAwaitingSuccessor
                | StateEvent::PortDownGone
                | StateEvent::PortRefused
        )
    }
}

/// Whether a combination of state and ownership can exist at all.
///
/// An editor the bridge knows nothing about can only be absent or refused; a bridge that
/// is launching or restarting owns the process it launches; "stopped but still owning a
/// process" cannot be observed.
pub(crate) fn is_valid_combination(editor_state: EditorState, editor_ownership: Ownership) -> bool {
    match editor_state {
        EditorState::Stopped => editor_ownership == Ownership::None,
        EditorState::PortOccupied => true,
        EditorState::Starting | EditorState::Restarting => editor_ownership == Ownership::Owned,
        EditorState::Running | EditorState::Unresponsive | EditorState::Crashed => {
            editor_ownership != Ownership::None
        }
    }
}

/// The combination an event leads to, or `None` when the event is not allowed there.
pub(crate) fn next_combination(
    editor_state: EditorState,
    editor_ownership: Ownership,
    state_event: StateEvent,
) -> Option<(EditorState, Ownership)> {
    if !is_valid_combination(editor_state, editor_ownership) {
        return None;
    }
    let has_stake = editor_ownership != Ownership::None;
    match state_event {
        StateEvent::LaunchStarted => matches!(
            editor_state,
            EditorState::Stopped | EditorState::Crashed | EditorState::PortOccupied
        )
        .then_some((EditorState::Starting, Ownership::Owned)),
        StateEvent::RestartStarted => matches!(
            editor_state,
            EditorState::Running
                | EditorState::Unresponsive
                | EditorState::Crashed
                | EditorState::Starting
        )
        .then_some((EditorState::Restarting, Ownership::Owned)),
        StateEvent::LaunchWaitExpired => matches!(
            editor_state,
            EditorState::Starting | EditorState::Restarting
        )
        .then_some((EditorState::Starting, Ownership::Owned)),
        StateEvent::LaunchProcessExited => matches!(
            editor_state,
            EditorState::Starting | EditorState::Restarting
        )
        .then_some((EditorState::Crashed, Ownership::Owned)),
        StateEvent::PeerVerified => Some((
            EditorState::Running,
            if editor_ownership == Ownership::None {
                Ownership::Attached
            } else {
                editor_ownership
            },
        )),
        StateEvent::PingAnswered => (matches!(
            editor_state,
            EditorState::Running | EditorState::Unresponsive
        ) && has_stake)
            .then_some((EditorState::Running, editor_ownership)),
        StateEvent::PingSilent => (matches!(
            editor_state,
            EditorState::Running | EditorState::Unresponsive
        ) && has_stake)
            .then_some((EditorState::Unresponsive, editor_ownership)),
        StateEvent::PortDownCrashed => (matches!(
            editor_state,
            EditorState::Running | EditorState::Unresponsive
        ) && has_stake)
            .then_some((EditorState::Crashed, editor_ownership)),
        StateEvent::PortDownAwaitingSuccessor => (matches!(
            editor_state,
            EditorState::Running | EditorState::Unresponsive
        ) && has_stake)
            .then_some((EditorState::Unresponsive, editor_ownership)),
        StateEvent::PortDownGone => matches!(
            editor_state,
            EditorState::Running | EditorState::Unresponsive | EditorState::Crashed
        )
        .then_some((EditorState::Stopped, Ownership::None)),
        StateEvent::PortRefused => Some((EditorState::PortOccupied, editor_ownership)),
        StateEvent::Stopped => Some((EditorState::Stopped, Ownership::None)),
    }
}

/// An event that is not allowed in the current combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TransitionError {
    /// State the event arrived in.
    pub(crate) state: EditorState,

    /// Ownership the event arrived in.
    pub(crate) ownership: Ownership,

    /// The refused event.
    pub(crate) event: StateEvent,
}

impl fmt::Display for TransitionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "event {:?} is not allowed in {} / {}",
            self.event,
            self.state,
            self.ownership.name()
        )
    }
}

impl std::error::Error for TransitionError {}

/// What `apply` did with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Applied {
    /// The combination was written (it may equal the previous one).
    Written,

    /// A poll's conclusion was dropped because the launched editor is unverified.
    SkippedUnverifiedLaunch,
}

/// The editor's state, ownership and the facts that travel with them.
#[derive(Debug, Clone)]
pub(crate) struct StateMachine {
    /// Current lifecycle state.
    state: EditorState,

    /// Current ownership of the editor.
    ownership: Ownership,

    /// Set from the launch until the launched editor is verified.
    is_launch_unverified: bool,

    /// Set when the wait for the launched editor ran out while it was unverified.
    has_launch_wait_expired: bool,

    /// Counts launches; a request that sent before a launch can tell the editor changed.
    launch_generation: u64,

    /// How many polls in a row concluded `Unresponsive`; drives the poll backoff.
    consecutive_unresponsive_polls: u32,

    /// Why `PortOccupied` was recorded, while it is the state.
    port_occupied_reason: Option<PortOccupiedReason>,

    /// The kind of refusal behind a project mismatch.
    refusal_kind: Option<RefusalKind>,

    /// What became of the editor that lost its port.
    lost_port_outcome: Option<LostPortOutcome>,

    /// The extra launch arguments the running editor was actually started with.
    launched_extra_arguments: Option<Vec<String>>,
}

impl StateMachine {
    /// A machine for a bridge that has not seen an editor yet.
    pub(crate) fn new() -> Self {
        Self {
            state: EditorState::Stopped,
            ownership: Ownership::None,
            is_launch_unverified: false,
            has_launch_wait_expired: false,
            launch_generation: 0,
            consecutive_unresponsive_polls: 0,
            port_occupied_reason: None,
            refusal_kind: None,
            lost_port_outcome: None,
            launched_extra_arguments: None,
        }
    }

    /// The current state.
    pub(crate) fn state(&self) -> EditorState {
        self.state
    }

    /// The current ownership.
    pub(crate) fn ownership(&self) -> Ownership {
        self.ownership
    }

    /// Whether the launched editor has not been verified yet.
    pub(crate) fn is_launch_unverified(&self) -> bool {
        self.is_launch_unverified
    }

    /// Whether the launch wait ran out while the editor is unverified.
    pub(crate) fn has_launch_wait_expired(&self) -> bool {
        self.has_launch_wait_expired
    }

    /// How many launches this machine has seen.
    pub(crate) fn launch_generation(&self) -> u64 {
        self.launch_generation
    }

    /// How many polls in a row concluded `Unresponsive`.
    pub(crate) fn consecutive_unresponsive_polls(&self) -> u32 {
        self.consecutive_unresponsive_polls
    }

    /// Why the port is refused, while the state is `PortOccupied`.
    pub(crate) fn port_occupied_reason(&self) -> Option<PortOccupiedReason> {
        self.port_occupied_reason
    }

    /// The kind of refusal behind a project mismatch.
    pub(crate) fn refusal_kind(&self) -> Option<RefusalKind> {
        self.refusal_kind
    }

    /// What became of the editor that lost its port.
    pub(crate) fn lost_port_outcome(&self) -> Option<LostPortOutcome> {
        self.lost_port_outcome
    }

    /// The extra arguments the editor was launched with; only reported while the bridge
    /// owns a live editor (the caller decides that).
    pub(crate) fn launched_extra_arguments(&self) -> Option<&[String]> {
        self.launched_extra_arguments.as_deref()
    }

    /// Record the extra arguments the editor was actually launched with (zero arguments is
    /// an empty list).
    pub(crate) fn record_launched_extra_arguments(&mut self, arguments: Vec<String>) {
        self.launched_extra_arguments = Some(arguments);
    }

    /// Forget the launched arguments: the owned process was discarded, closed on purpose,
    /// or replaced by an attached successor.
    pub(crate) fn clear_launched_extra_arguments(&mut self) {
        self.launched_extra_arguments = None;
    }

    /// Record why a port is refused, together with the optional detail values.
    pub(crate) fn record_refusal(
        &mut self,
        occupied_reason: PortOccupiedReason,
        kind: Option<RefusalKind>,
        lost_port: Option<LostPortOutcome>,
    ) {
        self.port_occupied_reason = Some(occupied_reason);
        self.refusal_kind = kind;
        self.lost_port_outcome = lost_port;
    }

    /// Forget the consecutive silent polls without changing the combination. Used while a
    /// running editor stays inside the unresponsive grace period.
    pub(crate) fn reset_unresponsive_polls(&mut self) {
        self.consecutive_unresponsive_polls = 0;
    }

    /// Record that the editor on the port is now an attached one: the process this bridge
    /// launched is gone and a verified peer took its place. Nothing changes when the
    /// combination has no ownership or the attached form is not valid for the state.
    pub(crate) fn readopt_as_attached(&mut self) {
        if self.ownership == Ownership::None {
            return;
        }
        if !is_valid_combination(self.state, Ownership::Attached) {
            return;
        }
        self.ownership = Ownership::Attached;
    }

    /// Apply an event. A health poll's conclusion is dropped (not an error) while the
    /// launched editor is unverified.
    pub(crate) fn apply(&mut self, state_event: StateEvent) -> Result<Applied, TransitionError> {
        if state_event.is_poll_conclusion() && self.is_launch_unverified {
            return Ok(Applied::SkippedUnverifiedLaunch);
        }
        self.apply_decided(state_event).map(|()| Applied::Written)
    }

    /// Apply an state_event decided by the launch path itself, which is the one place that may
    /// write while the launched editor is unverified.
    pub(crate) fn apply_decided(&mut self, state_event: StateEvent) -> Result<(), TransitionError> {
        let Some((editor_state, ownership)) =
            next_combination(self.state, self.ownership, state_event)
        else {
            return Err(TransitionError {
                state: self.state,
                ownership: self.ownership,
                event: state_event,
            });
        };
        debug_assert!(is_valid_combination(editor_state, ownership));
        self.state = editor_state;
        self.ownership = ownership;
        self.follow_up(state_event);
        Ok(())
    }

    /// The values that move with the combination.
    fn follow_up(&mut self, state_event: StateEvent) {
        match state_event {
            StateEvent::LaunchStarted | StateEvent::RestartStarted => {
                self.launch_generation += 1;
                self.is_launch_unverified = true;
                self.has_launch_wait_expired = false;
                self.consecutive_unresponsive_polls = 0;
                self.clear_refusal();
            }
            StateEvent::LaunchWaitExpired => self.has_launch_wait_expired = true,
            StateEvent::LaunchProcessExited => self.clear_launch_mark(),
            StateEvent::PeerVerified => {
                self.clear_launch_mark();
                self.consecutive_unresponsive_polls = 0;
                self.clear_refusal();
            }
            StateEvent::PingAnswered => self.consecutive_unresponsive_polls = 0,
            StateEvent::PingSilent | StateEvent::PortDownAwaitingSuccessor => {
                self.consecutive_unresponsive_polls += 1;
            }
            StateEvent::PortDownCrashed => self.consecutive_unresponsive_polls = 0,
            StateEvent::PortDownGone | StateEvent::Stopped => {
                self.clear_launch_mark();
                self.consecutive_unresponsive_polls = 0;
                self.launched_extra_arguments = None;
                self.clear_refusal();
            }
            StateEvent::PortRefused => self.clear_launch_mark(),
        }
    }

    /// Forget that the launched editor is unverified.
    fn clear_launch_mark(&mut self) {
        self.is_launch_unverified = false;
        self.has_launch_wait_expired = false;
    }

    /// Forget the recorded refusal and its details.
    fn clear_refusal(&mut self) {
        self.port_occupied_reason = None;
        self.refusal_kind = None;
        self.lost_port_outcome = None;
    }
}

impl Default for StateMachine {
    fn default() -> Self {
        Self::new()
    }
}

/// Which gate declined a reload while an editor launch is going on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReloadDeclineKind {
    /// A launch or restart is in progress.
    EditorLaunchInProgress,

    /// The launch wait ran out and the editor is still unverified.
    EditorLaunchUnverified,
}

impl ReloadDeclineKind {
    /// The error code the envelope carries (`TooManyRequests` while launching, so that a
    /// later retry passes; `NotAllowed` when nothing changes by waiting).
    pub(crate) fn error_code(self) -> &'static str {
        match self {
            ReloadDeclineKind::EditorLaunchInProgress => "TooManyRequests",
            ReloadDeclineKind::EditorLaunchUnverified => "NotAllowed",
        }
    }

    /// The dedicated `Result.DeclineReason` value that tells this refusal apart from the
    /// reload gates' refusals.
    pub(crate) fn name(self) -> &'static str {
        match self {
            ReloadDeclineKind::EditorLaunchInProgress => "EditorLaunchInProgress",
            ReloadDeclineKind::EditorLaunchUnverified => "EditorLaunchUnverified",
        }
    }

    /// Fixed refusal text. It never carries the editor's launch arguments.
    pub(crate) fn message(self) -> &'static str {
        match self {
            ReloadDeclineKind::EditorLaunchInProgress => {
                "The configuration was not reloaded because an editor launch is in progress. \
                 Try again after the launch has finished."
            }
            ReloadDeclineKind::EditorLaunchUnverified => {
                "The configuration was not reloaded because the editor this bridge launched has \
                 not been verified yet. Wait for it to answer, or close it, then try again."
            }
        }
    }
}

/// Decide from the state alone whether a reload must be declined. Evaluated before the
/// lifecycle is reserved and, together with the launch generation, once more after.
pub(crate) fn reload_decline(state_machine: &StateMachine) -> Option<ReloadDeclineKind> {
    match state_machine.state() {
        EditorState::Starting if state_machine.has_launch_wait_expired() => {
            Some(ReloadDeclineKind::EditorLaunchUnverified)
        }
        EditorState::Starting | EditorState::Restarting => {
            Some(ReloadDeclineKind::EditorLaunchInProgress)
        }
        _ => None,
    }
}

/// What a configuration reload found out about the editor it is about to leave behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigReloadAssessment {
    /// The editor is expected to replace itself; the reload waits for that.
    SelfRestartPending,

    /// A replacement of the editor was seen and not verified since.
    PeerReplacementUnverified,

    /// A guest bridge let go of the editor it was attached to.
    GuestDetached,

    /// A guest bridge has no editor to stop; only the configuration changes.
    GuestConfigOnly,

    /// The editor this bridge launched was asked to exit and did.
    EditorStopped,

    /// The editor refused to exit; nothing was changed.
    EditorRefused,

    /// Nothing listens on the port, so there is nothing to stop.
    NothingToStop,

    /// An editor the bridge does not own answers badly.
    NotOwnedUnresponsive,

    /// An editor the bridge does not own answers.
    NotOwnedResponsive,

    /// Something listens on the port that this bridge has no record of.
    UntrackedListener,
}

impl ConfigReloadAssessment {
    /// Whether the new configuration may be applied after this assessment.
    pub(crate) fn should_proceed(self) -> bool {
        matches!(
            self,
            ConfigReloadAssessment::GuestDetached
                | ConfigReloadAssessment::GuestConfigOnly
                | ConfigReloadAssessment::EditorStopped
                | ConfigReloadAssessment::NothingToStop
        )
    }

    /// The value that goes into the result.
    #[cfg(test)]
    pub(crate) fn name(self) -> &'static str {
        match self {
            ConfigReloadAssessment::SelfRestartPending => "SELF_RESTART_PENDING",
            ConfigReloadAssessment::PeerReplacementUnverified => "PEER_REPLACEMENT_UNVERIFIED",
            ConfigReloadAssessment::GuestDetached => "GUEST_DETACHED",
            ConfigReloadAssessment::GuestConfigOnly => "GUEST_CONFIG_ONLY",
            ConfigReloadAssessment::EditorStopped => "EDITOR_STOPPED",
            ConfigReloadAssessment::EditorRefused => "EDITOR_REFUSED",
            ConfigReloadAssessment::NothingToStop => "NOTHING_TO_STOP",
            ConfigReloadAssessment::NotOwnedUnresponsive => "NOT_OWNED_UNRESPONSIVE",
            ConfigReloadAssessment::NotOwnedResponsive => "NOT_OWNED_RESPONSIVE",
            ConfigReloadAssessment::UntrackedListener => "UNTRACKED_LISTENER",
        }
    }
}

/// What the first part of the assessment looks at.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReloadFacts {
    /// A self-restart note is valid right now.
    pub(crate) is_self_restart_expected: bool,

    /// The peer was replaced since the last verification.
    pub(crate) is_peer_replacement_unverified: bool,

    /// This bridge is a guest (attach only).
    pub(crate) is_guest: bool,

    /// The state is one of an active editor session.
    pub(crate) has_active_session: bool,

    /// The bridge holds a live process of its own.
    pub(crate) is_owned_alive: bool,
}

/// The part of the assessment that needs no look at the port. `None` means the bridge owns a
/// live editor and has to ask it to exit before it can say more.
pub(crate) fn assess_without_port(reload_facts: ReloadFacts) -> Option<ConfigReloadAssessment> {
    if reload_facts.is_self_restart_expected {
        return Some(ConfigReloadAssessment::SelfRestartPending);
    }
    if reload_facts.is_peer_replacement_unverified {
        return Some(ConfigReloadAssessment::PeerReplacementUnverified);
    }
    if reload_facts.is_guest {
        return Some(if reload_facts.has_active_session {
            ConfigReloadAssessment::GuestDetached
        } else {
            ConfigReloadAssessment::GuestConfigOnly
        });
    }
    // A live owned editor must be asked to exit; without one the port has to be looked at.
    None
}

/// The rest of the assessment for a bridge that owns no live editor, after looking at the
/// port. A port that cannot be probed counts as listening.
pub(crate) fn assess_with_port(
    is_port_listening: bool,
    editor_state: EditorState,
) -> ConfigReloadAssessment {
    if !is_port_listening {
        ConfigReloadAssessment::NothingToStop
    } else if editor_state == EditorState::Unresponsive {
        ConfigReloadAssessment::NotOwnedUnresponsive
    } else if editor_state.is_active_session() {
        ConfigReloadAssessment::NotOwnedResponsive
    } else {
        ConfigReloadAssessment::UntrackedListener
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reload_facts() -> ReloadFacts {
        ReloadFacts {
            is_self_restart_expected: false,
            is_peer_replacement_unverified: false,
            is_guest: false,
            has_active_session: false,
            is_owned_alive: false,
        }
    }

    #[test]
    fn the_checks_run_in_the_documented_order() {
        let all = ReloadFacts {
            is_self_restart_expected: true,
            is_peer_replacement_unverified: true,
            is_guest: true,
            has_active_session: true,
            is_owned_alive: true,
        };
        assert_eq!(
            assess_without_port(all),
            Some(ConfigReloadAssessment::SelfRestartPending)
        );
        let without_note = ReloadFacts {
            is_self_restart_expected: false,
            ..all
        };
        assert_eq!(
            assess_without_port(without_note),
            Some(ConfigReloadAssessment::PeerReplacementUnverified)
        );
        let guest = ReloadFacts {
            is_peer_replacement_unverified: false,
            ..without_note
        };
        assert_eq!(
            assess_without_port(guest),
            Some(ConfigReloadAssessment::GuestDetached)
        );
        let idle_guest = ReloadFacts {
            has_active_session: false,
            ..guest
        };
        assert_eq!(
            assess_without_port(idle_guest),
            Some(ConfigReloadAssessment::GuestConfigOnly)
        );
    }

    #[test]
    fn an_owned_live_editor_has_to_be_asked_to_exit() {
        let owned = ReloadFacts {
            is_owned_alive: true,
            ..reload_facts()
        };
        assert_eq!(assess_without_port(owned), None);
        assert_eq!(assess_without_port(reload_facts()), None);
    }

    #[test]
    fn the_port_decides_the_rest() {
        assert_eq!(
            assess_with_port(false, EditorState::Running),
            ConfigReloadAssessment::NothingToStop
        );
        assert_eq!(
            assess_with_port(true, EditorState::Unresponsive),
            ConfigReloadAssessment::NotOwnedUnresponsive
        );
        assert_eq!(
            assess_with_port(true, EditorState::Running),
            ConfigReloadAssessment::NotOwnedResponsive
        );
        assert_eq!(
            assess_with_port(true, EditorState::Stopped),
            ConfigReloadAssessment::UntrackedListener
        );
    }

    #[test]
    fn only_four_assessments_let_the_reload_proceed() {
        let proceeding = [
            ConfigReloadAssessment::GuestDetached,
            ConfigReloadAssessment::GuestConfigOnly,
            ConfigReloadAssessment::EditorStopped,
            ConfigReloadAssessment::NothingToStop,
        ];
        for assessment in proceeding {
            assert!(assessment.should_proceed(), "{}", assessment.name());
        }
        for assessment in [
            ConfigReloadAssessment::SelfRestartPending,
            ConfigReloadAssessment::PeerReplacementUnverified,
            ConfigReloadAssessment::EditorRefused,
            ConfigReloadAssessment::NotOwnedUnresponsive,
            ConfigReloadAssessment::NotOwnedResponsive,
            ConfigReloadAssessment::UntrackedListener,
        ] {
            assert!(!assessment.should_proceed(), "{}", assessment.name());
        }
    }

    const STATE_EVENTS: [StateEvent; 12] = [
        StateEvent::LaunchStarted,
        StateEvent::RestartStarted,
        StateEvent::LaunchWaitExpired,
        StateEvent::LaunchProcessExited,
        StateEvent::PeerVerified,
        StateEvent::PingAnswered,
        StateEvent::PingSilent,
        StateEvent::PortDownCrashed,
        StateEvent::PortDownAwaitingSuccessor,
        StateEvent::PortDownGone,
        StateEvent::PortRefused,
        StateEvent::Stopped,
    ];

    #[test]
    fn exactly_the_documented_combinations_exist() {
        let mut valid = 0;
        for editor_state in EditorState::ALL {
            for ownership in Ownership::ALL {
                if is_valid_combination(editor_state, ownership) {
                    valid += 1;
                }
            }
        }
        // STOPPED 1, PORT_OCCUPIED 3, STARTING 1, RESTARTING 1, RUNNING 2, UNRESPONSIVE 2,
        // CRASHED 2.
        assert_eq!(valid, 12);
    }

    #[test]
    fn every_transition_of_the_table_lands_on_a_valid_combination() {
        for editor_state in EditorState::ALL {
            for ownership in Ownership::ALL {
                for state_event in STATE_EVENTS {
                    if let Some((next_state, next_ownership)) =
                        next_combination(editor_state, ownership, state_event)
                    {
                        assert!(
                            is_valid_combination(next_state, next_ownership),
                            "{editor_state}/{ownership:?} --{state_event:?}--> \
                                {next_state}/{next_ownership:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn invalid_combinations_accept_no_event() {
        for editor_state in EditorState::ALL {
            for ownership in Ownership::ALL {
                if is_valid_combination(editor_state, ownership) {
                    continue;
                }
                for state_event in STATE_EVENTS {
                    assert_eq!(next_combination(editor_state, ownership, state_event), None);
                }
            }
        }
    }

    #[test]
    fn stopped_and_gone_drop_ownership() {
        for ownership in [Ownership::Owned, Ownership::Attached] {
            assert_eq!(
                next_combination(EditorState::Running, ownership, StateEvent::Stopped),
                Some((EditorState::Stopped, Ownership::None))
            );
            assert_eq!(
                next_combination(EditorState::Crashed, ownership, StateEvent::PortDownGone),
                Some((EditorState::Stopped, Ownership::None))
            );
        }
    }

    #[test]
    fn a_verified_peer_without_an_owner_becomes_attached() {
        assert_eq!(
            next_combination(
                EditorState::Stopped,
                Ownership::None,
                StateEvent::PeerVerified
            ),
            Some((EditorState::Running, Ownership::Attached))
        );
        assert_eq!(
            next_combination(
                EditorState::Starting,
                Ownership::Owned,
                StateEvent::PeerVerified
            ),
            Some((EditorState::Running, Ownership::Owned))
        );
    }

    #[test]
    fn silence_needs_a_stake_in_the_editor() {
        assert_eq!(
            next_combination(
                EditorState::PortOccupied,
                Ownership::None,
                StateEvent::PingSilent
            ),
            None
        );
        assert_eq!(
            next_combination(
                EditorState::Running,
                Ownership::Attached,
                StateEvent::PingSilent
            ),
            Some((EditorState::Unresponsive, Ownership::Attached))
        );
    }

    #[test]
    fn launches_come_only_from_resting_states_and_always_own() {
        for editor_state in EditorState::ALL {
            for ownership in Ownership::ALL {
                let next = next_combination(editor_state, ownership, StateEvent::LaunchStarted);
                let allowed = matches!(
                    editor_state,
                    EditorState::Stopped | EditorState::Crashed | EditorState::PortOccupied
                ) && is_valid_combination(editor_state, ownership);
                assert_eq!(next.is_some(), allowed, "{editor_state} {ownership:?}");
                if let Some((next_state, next_ownership)) = next {
                    assert_eq!(next_state, EditorState::Starting);
                    assert_eq!(next_ownership, Ownership::Owned);
                }
            }
        }
    }

    #[test]
    fn a_poll_never_writes_while_the_launch_is_unverified() {
        let mut state_machine = StateMachine::new();
        state_machine.apply(StateEvent::LaunchStarted).unwrap();
        assert!(state_machine.is_launch_unverified());
        assert_eq!(
            state_machine.apply(StateEvent::PortDownGone),
            Ok(Applied::SkippedUnverifiedLaunch)
        );
        assert_eq!(state_machine.state(), EditorState::Starting);
        state_machine.apply(StateEvent::PeerVerified).unwrap();
        assert!(!state_machine.is_launch_unverified());
        assert_eq!(state_machine.state(), EditorState::Running);
    }

    #[test]
    fn an_unlisted_event_is_an_error_and_changes_nothing() {
        let mut state_machine = StateMachine::new();
        let transition_error = state_machine.apply(StateEvent::PingAnswered).unwrap_err();
        assert_eq!(transition_error.state, EditorState::Stopped);
        assert_eq!(state_machine.state(), EditorState::Stopped);
    }

    #[test]
    fn the_unresponsive_streak_counts_and_resets() {
        let mut state_machine = StateMachine::new();
        state_machine.apply(StateEvent::PeerVerified).unwrap();
        state_machine.apply(StateEvent::PingSilent).unwrap();
        state_machine.apply(StateEvent::PingSilent).unwrap();
        assert_eq!(state_machine.consecutive_unresponsive_polls(), 2);
        state_machine.apply(StateEvent::PingAnswered).unwrap();
        assert_eq!(state_machine.consecutive_unresponsive_polls(), 0);
    }

    #[test]
    fn resetting_the_unresponsive_streak_keeps_the_combination() {
        let mut state_machine = StateMachine::new();
        state_machine.apply(StateEvent::LaunchStarted).unwrap();
        state_machine.apply(StateEvent::PeerVerified).unwrap();
        state_machine.apply(StateEvent::PingSilent).unwrap();
        assert_eq!(state_machine.consecutive_unresponsive_polls(), 1);
        state_machine.reset_unresponsive_polls();
        assert_eq!(state_machine.consecutive_unresponsive_polls(), 0);
        assert_eq!(state_machine.state(), EditorState::Unresponsive);
        assert_eq!(state_machine.ownership(), Ownership::Owned);
    }

    #[test]
    fn readopting_turns_an_owned_editor_into_an_attached_one() {
        let mut state_machine = StateMachine::new();
        state_machine.apply(StateEvent::LaunchStarted).unwrap();
        state_machine.apply(StateEvent::PeerVerified).unwrap();
        assert_eq!(state_machine.ownership(), Ownership::Owned);
        state_machine.readopt_as_attached();
        assert_eq!(state_machine.ownership(), Ownership::Attached);
        assert_eq!(state_machine.state(), EditorState::Running);
    }

    #[test]
    fn readopting_changes_nothing_without_ownership() {
        let mut state_machine = StateMachine::new();
        state_machine.readopt_as_attached();
        assert_eq!(state_machine.ownership(), Ownership::None);
    }

    #[test]
    fn launched_arguments_are_cleared_when_the_editor_is_forgotten() {
        let mut state_machine = StateMachine::new();
        state_machine.apply(StateEvent::LaunchStarted).unwrap();
        assert_eq!(
            ReloadDeclineKind::EditorLaunchInProgress.name(),
            "EditorLaunchInProgress"
        );
        assert_eq!(
            ReloadDeclineKind::EditorLaunchUnverified.name(),
            "EditorLaunchUnverified"
        );
        state_machine.record_launched_extra_arguments(vec!["-A".to_owned()]);
        assert!(state_machine.launched_extra_arguments().is_some());
        state_machine.apply(StateEvent::Stopped).unwrap();
        assert!(state_machine.launched_extra_arguments().is_none());
    }

    #[test]
    fn a_reload_is_declined_while_launching_by_route() {
        let mut state_machine = StateMachine::new();
        assert_eq!(reload_decline(&state_machine), None);
        state_machine.apply(StateEvent::LaunchStarted).unwrap();
        let decline_kind = reload_decline(&state_machine).unwrap();
        assert_eq!(decline_kind, ReloadDeclineKind::EditorLaunchInProgress);
        assert_eq!(decline_kind.error_code(), "TooManyRequests");
        state_machine.apply(StateEvent::LaunchWaitExpired).unwrap();
        let decline_kind = reload_decline(&state_machine).unwrap();
        assert_eq!(decline_kind, ReloadDeclineKind::EditorLaunchUnverified);
        assert_eq!(decline_kind.error_code(), "NotAllowed");
    }

    #[test]
    fn decline_messages_carry_no_argument_values() {
        for decline_kind in [
            ReloadDeclineKind::EditorLaunchInProgress,
            ReloadDeclineKind::EditorLaunchUnverified,
        ] {
            assert!(!decline_kind.message().contains("-"));
        }
    }
}
