//! The lifecycle actor: one task that owns the editor's state, the project lock, the
//! launched process and the survivors file. Everything else talks to it through a
//! [`LifecycleHandle`]. Long waits (the wait for a launched editor to answer, the wait for a
//! port to free) run in child tasks that report back as commands, so the actor never blocks
//! on them; a panic in a handler is caught and answered as an internal error.

use std::future::Future;
use std::net::Ipv4Addr;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};

use crate::config::load::Config;
use crate::http::client::{Credentials, HttpClient};
use crate::http::instance_proof::{
    instance_secret_path, verify_instance, InstanceProofError, InstanceProofFailure, EXPECTED_MODE,
};
use crate::http::probe::EditorProbe;
use crate::log;
use crate::log::untrusted::describe_untrusted_text;
use crate::platform::{
    current_filetime, describe_utc_time, CurrentFileLock as PlatformFileLock,
    CurrentLauncher as PlatformLauncher, CurrentPortOwner as PlatformPortOwner,
    CurrentProcesses as PlatformProcesses, DescendantQuery, FileLock, LaunchScriptHold,
    LaunchedProcess, PortOwnerBackend, ProcessIdentity, ProcessLauncher, ProcessQuery,
};

use super::crash_diagnostics::{delete_crash_marker, diagnostics_log_message, has_crash_marker};
use super::crash_dialog::{editor_descendant_names, CrashDialogSweeper, SweepTarget};
use super::guest_port::read_endpoint_descriptor_port;
use super::identity::{
    classify_own_listener, find_sole_listener, judge, outcome_from_reported_path,
    ConfiguredProjectPath, Decision, IdentityOutcome, JudgeFacts, ListenerFinding,
    OwnListenerVerdict, HEALTH_CHECK_PROJECT_FILE_PATH_KEY, LOST_PORT_DETAIL,
};
use super::launch::{
    build_launch_request, hold_configured_launch_script, LaunchError, LaunchErrorKind,
    LaunchRefusalReason,
};
use super::lock_record::{lock_path, parse_lock_record, Acquired, LockHolder, BRIDGE_PID_KEY};
use super::monitor::{
    conclude_poll, health_reference_time, is_verified_listener_unchanged,
    is_within_unresponsive_grace, poll_interval, suppression_limit, InFlightTracker,
    LiftNoticeState, ListenerSnapshot, PollObservation, RestartRateLimiter, RestartRecordOutcome,
};
use super::port_refusal::{describe_port_refusal, PortRefusal, DETAIL_IN_LOG_TEXT};
use super::restart_wait::{PeerReplacementCounter, SelfRestartNote};
use super::state::{
    assess_with_port, assess_without_port, reload_decline, ConfigReloadAssessment, EditorState,
    LostPortOutcome, Ownership, PortOccupiedReason, RefusalKind, ReloadDeclineKind, ReloadFacts,
    StateEvent, StateMachine,
};
use super::survivors::{
    is_record_live, read as read_survivors, remove as remove_survivors, survivors_path, take_over,
    write_atomically, SurvivorFileState, SurvivorKind, SurvivorRecord,
};

/// Name under which every log line of the lifecycle is written.
const LOGGER: &str = "uaip.lifecycle";

/// How often the actor looks at its launched process and at the poll schedule.
const TICK: Duration = Duration::from_secs(1);

/// How long the port may take to free after the editor was closed for a restart.
const PORT_FREE_TIMEOUT: Duration = Duration::from_secs(30);

/// Gap between two looks at the port while waiting for it to free or to answer.
const WAIT_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The shortest gap between two looks of the lock release watch.
const LOCK_RELEASE_WATCH_MIN_INTERVAL: Duration = Duration::from_secs(2);

/// How a refusal describes a holder of the port that failed the UAIP ping.
const SILENT_PING_PHRASE: &str = "did not answer a UAIP ping";

/// How a refusal describes a holder of the port that failed the identity handshake.
const INCOMPLETE_HANDSHAKE_PHRASE: &str = "did not complete the identity handshake";

/// The name the log gives to a port refused because its holder could not be confirmed.
const UNCONFIRMED_REASON_NAME: &str = "UNCONFIRMED";

/// Added to the log line about an explicit instance-proof mismatch: the one way this
/// project's own editor can fail its proof is a secret file left behind by an editor that
/// crashed while the current one writes its secret somewhere else.
const STALE_SECRET_HINT: &str = "If this is this project's editor, its secret file may be \
     stale, and restarting the editor rewrites it";

/// The value of the shared guest port cell while no guest port was chosen. Port 0 is never a
/// valid editor port, so it cannot be mistaken for one.
const NO_GUEST_PORT: u16 = 0;

/// Glob patterns of the editor processes that run below the launched process.
const EDITOR_PROCESS_PATTERNS: [&str; 2] = ["unrealeditor*.exe", "crashreportclient*.exe"];

/// How deep below the launched process the editor processes are looked for.
const EDITOR_PROCESS_MAX_DEPTH: usize = 8;

/// The client name the lifecycle sends with its identity health check.
const HEALTH_CHECK_CLIENT_NAME: &str = "uaip-bridge-lifecycle";

/// The shift that places the launch generation above the peer generation in the editor epoch.
const EDITOR_EPOCH_LAUNCH_SHIFT: u32 = 32;

/// The mask that keeps the low half of the peer generation in the editor epoch.
const EDITOR_EPOCH_PEER_MASK: u64 = 0xFFFF_FFFF;

/// The status codes that mean the ping was rejected before it reached the command layer.
const REJECTED_PING_STATUS_RANGE: std::ops::Range<u16> = 400..500;

/// How long to wait before looking a second time at a listener that is not the bridge's own.
const LISTENER_RECHECK_DELAY: Duration = Duration::from_millis(500);

/// The name the log gives to a port lost by an editor this bridge launched.
const LOST_PORT_REASON_NAME: &str = "LAUNCHED_EDITOR_LOST_PORT";

/// What `ensure_editor` found or made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EnsureOutcome {
    /// The state after the call.
    pub(crate) state: EditorState,

    /// The ownership after the call.
    pub(crate) ownership: Ownership,

    /// Whether this call launched an editor.
    pub(crate) has_launched: bool,
}

/// A snapshot of the lifecycle for status reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LifecycleStatus {
    /// Current state.
    pub(crate) state: EditorState,

    /// Current ownership.
    pub(crate) ownership: Ownership,

    /// Why the port is refused, in `PortOccupied`.
    pub(crate) port_occupied_reason: Option<PortOccupiedReason>,

    /// Kind of the refusal.
    pub(crate) refusal_kind: Option<RefusalKind>,

    /// What became of an editor that lost its port.
    pub(crate) lost_port_outcome: Option<LostPortOutcome>,

    /// Whether the launched editor has not been verified yet.
    pub(crate) is_launch_unverified: bool,

    /// Count of launches so far.
    pub(crate) launch_generation: u64,

    /// The HTTP port in use.
    pub(crate) http_port: u16,

    /// How many times a different process took over the port, plus how many times the
    /// version check was reset because the editor behind the port may have changed; a cached
    /// verdict about the previous peer no longer applies once this changes.
    pub(crate) peer_generation: u64,

    /// Whether the wait for the launched editor ran past its deadline while it kept running.
    pub(crate) has_launch_wait_expired: bool,

    /// Why the last launch was turned down before any process existed, until a launch starts.
    pub(crate) launch_refusal: Option<LaunchRefusalReason>,

    /// Whether this bridge holds the handle of an editor it launched and that process runs.
    pub(crate) has_live_owned_process: bool,

    /// What the records of launched editors say about processes that may still run.
    pub(crate) survivors: SurvivorStatus,

    /// The extra arguments the editor was actually launched with. Present only while this
    /// bridge holds the handle of a live editor it launched.
    pub(crate) launched_extra_arguments: Option<Vec<String>>,
}

/// Whether editors a bridge launched earlier may still run, for the status answer. No process
/// id is part of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SurvivorStatus {
    /// Whether an editor this bridge launched, or took over from an earlier bridge, may run.
    pub(crate) is_any_running: bool,

    /// Whether one of those could not be judged, so it counts as running.
    pub(crate) has_unconfirmed: bool,

    /// Whether an editor that another bridge, holding the project lock, recorded may run.
    pub(crate) is_another_bridges_running: bool,

    /// Path of the record of launched editors.
    pub(crate) record_file_path: String,
}

impl LifecycleStatus {
    /// One number that changes whenever a different editor may be behind the port: a new
    /// launch or a replaced peer. The version check cache is keyed on it.
    pub(crate) fn editor_epoch(&self) -> u64 {
        (self.launch_generation << EDITOR_EPOCH_LAUNCH_SHIFT)
            | (self.peer_generation & EDITOR_EPOCH_PEER_MASK)
    }
}

/// What a reload check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReloadCheck {
    /// The reload may go on.
    Allowed,

    /// The reload must be declined.
    Declined(ReloadDeclineKind),
}

/// What the first step of a configuration reload found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReloadPreparation {
    /// The reload must be declined (a launch is going on).
    Declined(ReloadDeclineKind),

    /// The assessment is complete.
    Assessed(ConfigReloadAssessment),

    /// The bridge owns a live editor: the caller asks it to exit and then reports the answer
    /// with [`LifecycleHandle::finish_reload_exit`].
    NeedsEditorExit,
}

/// The channel on which a caller of `ensure_editor` or `restart_editor` gets its answer.
type EnsureReply = oneshot::Sender<Result<EnsureOutcome, LaunchError>>;

/// A message to the lifecycle actor: a call from a handle or a report from a child task.
enum Command {
    /// Make sure an editor that answers exists.
    Ensure(EnsureReply),

    /// Close the launched editor and launch a new one.
    Restart(EnsureReply),

    /// Report the current status.
    Status(oneshot::Sender<LifecycleStatus>),

    /// Check whether a configuration reload must be declined.
    ReloadCheck(oneshot::Sender<ReloadCheck>),

    /// Take the first step of a configuration reload.
    PrepareReload(oneshot::Sender<ReloadPreparation>),

    /// Take the second step of a configuration reload, after the editor was asked to exit.
    FinishReloadExit {
        /// Whether the exit request was refused.
        is_refused: bool,

        /// Where the assessment is sent.
        reply: oneshot::Sender<ConfigReloadAssessment>,
    },

    /// The new configuration is in place.
    ReloadApplied(Box<Config>),

    /// The reload did not happen after a proceeding assessment.
    AbandonReload,

    /// A request to the editor started.
    RequestStarted,

    /// A request to the editor finished.
    RequestFinished,

    /// A request failed at the transport level.
    RequestFailed {
        /// The launch generation at the time of the failure.
        launch_generation: u64,

        /// Where the verdict on retrying is sent.
        reply: oneshot::Sender<Result<(), LaunchError>>,
    },

    /// The editor is expected to replace itself within the given window.
    ExpectSelfRestart(Duration),

    /// Push the self-restart deadline out by the given window.
    ExtendSelfRestart(Duration),

    /// Withdraw the self-restart note.
    CancelSelfRestart,

    /// A different process answered where the previous one did.
    PeerReplaced,

    /// The editor was closed on purpose.
    IntentionalShutdown,

    /// Terminate the launched editor and settle into the stopped state.
    Stop(oneshot::Sender<()>),

    /// The bridge is exiting; end the launched editor and release the lock.
    ShutdownForExit(oneshot::Sender<()>),

    /// Report from a child task: the wait for the successor of a restarting editor ended.
    SuccessorWaitFinished {
        /// Whether the successor answered.
        has_responded: bool,
    },

    /// Report from a child task: the wait for a launched editor ended.
    LaunchWaitFinished {
        /// The launch generation the wait belongs to.
        generation: u64,

        /// How the wait ended.
        outcome: WaitOutcome,
    },

    /// Report from a child task: the port was freed after a close for a restart.
    PortFreed {
        /// The launch generation the wait belongs to.
        generation: u64,
    },

    /// A child task panicked, so the message it would have sent will never arrive.
    ChildTaskPanicked,
}

/// Spawn a child task whose panic is reported to the actor instead of being dropped.
///
/// A child task that panics never sends its report, so whoever waits for it would wait forever.
/// A second task watches the child and, when it ended in a panic, tells the actor, which then
/// treats the lifecycle as faulted.
fn spawn_supervised<T>(command_sender: mpsc::UnboundedSender<Command>, task: T)
where
    T: Future<Output = ()> + Send + 'static,
{
    let join_handle = tokio::spawn(task);
    tokio::spawn(async move {
        match join_handle.await {
            Err(join_error) if join_error.is_panic() => {
                // The actor may already be gone, in which case nobody waits for the report.
                let _ = command_sender.send(Command::ChildTaskPanicked);
            }
            _ => {}
        }
    });
}

/// Send `value` on a reply channel. A caller that stopped waiting has dropped its end.
fn answer<T>(reply: oneshot::Sender<T>, value: T) {
    // A caller that gave up (for example after a timeout) is no longer there to be told.
    let _ = reply.send(value);
}

/// How the wait for a launched editor to answer ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WaitOutcome {
    /// The editor answered and was verified.
    Verified {
        /// The sole listener of the port, when one was named.
        listener_pid: Option<u32>,
    },

    /// The peer is refused; the last field says why when the check found out.
    Refused(PortOccupiedReason, Option<RefusalKind>, Option<String>),

    /// The editor lost its port while the wait ran.
    LostPort {
        /// The sole listener of the port, when one was named.
        listener_pid: Option<u32>,
    },

    /// The wait ran past its deadline.
    TimedOut,
}

/// How the rest of the bridge talks to the lifecycle actor. Cloneable; every call is a
/// message to the actor, so none of them blocks on a long wait except those that return the
/// result of one (`ensure_editor`, `restart_editor`).
#[derive(Clone)]
pub(crate) struct LifecycleHandle {
    /// Where the commands to the actor are sent.
    sender: mpsc::UnboundedSender<Command>,

    /// The editor port the actor took from the endpoint descriptor in guest mode, or
    /// `NO_GUEST_PORT` while none was taken.
    guest_port: Arc<AtomicU16>,
}

/// While alive, the lifecycle may be holding launches back for a reload. Dropping it lets them
/// go on, so a call cancelled between the assessment and the new configuration leaves nothing
/// held. After an applied reload the message changes nothing.
pub(crate) struct LaunchHold<'a> {
    /// The lifecycle whose launches may be held back.
    lifecycle: &'a LifecycleHandle,
}

impl Drop for LaunchHold<'_> {
    fn drop(&mut self) {
        self.lifecycle.abandon_config_reload();
    }
}

impl LifecycleHandle {
    /// The error a caller gets when the actor is gone, faulted or dropped its reply.
    fn internal_error() -> LaunchError {
        LaunchError::new(
            LaunchErrorKind::Internal,
            "The editor lifecycle could not handle the request.",
        )
    }

    /// Send a command that expects no answer.
    fn notify(&self, lifecycle_command: Command) {
        // The actor may already be gone, in which case nobody is left to act on the message.
        let _ = self.sender.send(lifecycle_command);
    }

    /// Send the command built from a reply channel and wait for the answer. `None` when the
    /// actor is gone or dropped the reply.
    async fn ask<T>(&self, build: impl FnOnce(oneshot::Sender<T>) -> Command) -> Option<T> {
        let (reply, receive) = oneshot::channel();
        self.sender.send(build(reply)).ok()?;
        receive.await.ok()
    }

    /// The port the actor chose for the editor in guest mode, or `None` while the configured
    /// port is the one in use. Requests are sent here rather than to the configured port.
    pub(crate) fn guest_port(&self) -> Option<u16> {
        match self.guest_port.load(Ordering::Relaxed) {
            NO_GUEST_PORT => None,
            port => Some(port),
        }
    }

    /// Make sure an editor that answers exists, launching one when none does. Resolves when
    /// the editor is verified or the attempt failed.
    pub(crate) async fn ensure_editor(&self) -> Result<EnsureOutcome, LaunchError> {
        self.ask(Command::Ensure)
            .await
            .unwrap_or_else(|| Err(Self::internal_error()))
    }

    /// Close the editor this bridge launched and launch a new one.
    pub(crate) async fn restart_editor(&self) -> Result<EnsureOutcome, LaunchError> {
        self.ask(Command::Restart)
            .await
            .unwrap_or_else(|| Err(Self::internal_error()))
    }

    /// The current state, ownership and refusal details.
    pub(crate) async fn status(&self) -> Option<LifecycleStatus> {
        self.ask(Command::Status).await
    }

    /// Whether a configuration reload must be declined right now.
    pub(crate) async fn check_reload(&self) -> Option<ReloadCheck> {
        self.ask(Command::ReloadCheck).await
    }

    /// First step of a configuration reload: decline it, assess the editor, or say that the
    /// owned editor has to be asked to exit. A reload that may proceed marks the lifecycle
    /// so that no editor is launched until [`reload_applied`] or [`abandon_config_reload`].
    ///
    /// [`reload_applied`]: LifecycleHandle::reload_applied
    /// [`abandon_config_reload`]: LifecycleHandle::abandon_config_reload
    pub(crate) async fn prepare_config_reload(&self) -> Option<ReloadPreparation> {
        self.ask(Command::PrepareReload).await
    }

    /// Second step after [`ReloadPreparation::NeedsEditorExit`]: whether the exit request was
    /// refused.
    pub(crate) async fn finish_reload_exit(
        &self,
        is_refused: bool,
    ) -> Option<ConfigReloadAssessment> {
        self.ask(|reply| Command::FinishReloadExit { is_refused, reply })
            .await
    }

    /// The new configuration is in place; launching is allowed again, with the new values.
    pub(crate) fn reload_applied(&self, reloaded_config: Config) {
        self.notify(Command::ReloadApplied(Box::new(reloaded_config)));
    }

    /// A guard that lets launches go on however the reload ends, a cancelled call included.
    pub(crate) fn release_launches_on_drop(&self) -> LaunchHold<'_> {
        LaunchHold { lifecycle: self }
    }

    /// The reload did not happen after a proceeding assessment; launching is allowed again.
    pub(crate) fn abandon_config_reload(&self) {
        self.notify(Command::AbandonReload);
    }

    /// A request to the editor started; polling is suppressed while any is in flight.
    pub(crate) fn request_started(&self) {
        self.notify(Command::RequestStarted);
    }

    /// A request to the editor finished.
    pub(crate) fn request_finished(&self) {
        self.notify(Command::RequestFinished);
    }

    /// A request failed at the transport level while the launch generation was
    /// `launch_generation`; the actor looks at the editor soon and decides whether the request
    /// may be retried. An error means the editor must be left alone and the request must not
    /// be retried: its port is refused, or something holds the port without answering.
    pub(crate) async fn request_failed(&self, launch_generation: u64) -> Result<(), LaunchError> {
        self.ask(|reply| Command::RequestFailed {
            launch_generation,
            reply,
        })
        .await
        .unwrap_or_else(|| Err(Self::internal_error()))
    }

    /// The editor is expected to replace itself within `window`.
    pub(crate) fn expect_self_restart(&self, window: Duration) {
        self.notify(Command::ExpectSelfRestart(window));
    }

    /// Push the self-restart deadline out (only a valid note is extended).
    pub(crate) fn extend_self_restart(&self, window: Duration) {
        self.notify(Command::ExtendSelfRestart(window));
    }

    /// Withdraw the self-restart note.
    pub(crate) fn cancel_self_restart(&self) {
        self.notify(Command::CancelSelfRestart);
    }

    /// A different process answered where the previous one did.
    pub(crate) fn peer_replaced(&self) {
        self.notify(Command::PeerReplaced);
    }

    /// The editor was closed on purpose (a shutdown request that succeeded).
    pub(crate) fn note_intentional_shutdown(&self) {
        self.notify(Command::IntentionalShutdown);
    }

    /// Terminate the editor this bridge launched, in any mode, and settle into the stopped
    /// state. Does nothing to an editor the bridge did not launch.
    pub(crate) async fn stop(&self) {
        // The answer carries nothing; no answer means the actor is gone and nothing runs.
        let _ = self.ask(Command::Stop).await;
    }

    /// The bridge is exiting: end the editor it launched (unless it is a guest), keep the
    /// survivors record of whatever still runs for the next bridge, and release the lock.
    pub(crate) async fn shutdown_for_exit(&self) {
        // The answer carries nothing; no answer means the actor is gone and nothing runs.
        let _ = self.ask(Command::ShutdownForExit).await;
    }
}

/// Runs the wrapped future, turning a panic into `None`.
struct CatchUnwind<F>(
    /// The future being polled.
    Pin<Box<F>>,
);

impl<F: Future> Future for CatchUnwind<F> {
    type Output = Option<F::Output>;

    fn poll(mut self: Pin<&mut Self>, task_context: &mut Context<'_>) -> Poll<Self::Output> {
        match catch_unwind(AssertUnwindSafe(|| self.0.as_mut().poll(task_context))) {
            Ok(Poll::Ready(value)) => Poll::Ready(Some(value)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(_) => Poll::Ready(None),
        }
    }
}

/// The actor. Create with [`LifecycleActor::new`], then run it with [`spawn_local`]
/// (inside a `LocalSet`) or `run`.
///
/// The platform pieces are type parameters so that the decisions the actor makes about
/// processes, survivors and the lock can be tested with fakes; the defaults are the
/// current platform's.
///
/// [`spawn_local`]: LifecycleActor::spawn_local
pub(crate) struct LifecycleActor<
    Q = PlatformProcesses,
    L: ProcessLauncher = PlatformLauncher,
    F: FileLock = PlatformFileLock,
> {
    /// The configuration in force.
    config: Config,

    /// The state machine of the editor lifecycle.
    machine: StateMachine,

    /// Looks at the editor's HTTP port.
    probe: EditorProbe,

    /// Where commands from the handles and the child tasks arrive.
    receiver: mpsc::UnboundedReceiver<Command>,

    /// Lets child tasks send their reports back to the actor.
    sender: mpsc::UnboundedSender<Command>,

    /// Answers questions about processes.
    processes: Q,

    /// Starts the editor process.
    launcher: L,

    /// The hold on the configured launch script, taken when its path was configured. It stays
    /// open so that nothing can change what a later launch runs.
    script_hold: Option<L::ScriptHold>,

    /// The project lock, while this bridge holds it.
    lock: Option<LockHolder<F>>,

    /// The handle of the editor this bridge launched, while it is kept.
    owned: Option<L::Process>,

    /// Closes the crash dialogs of the editor's processes.
    sweeper: CrashDialogSweeper,

    /// The note that the editor is about to replace itself.
    note: SelfRestartNote,

    /// Counts the times a different process took over the port.
    peers: PeerReplacementCounter,

    /// Tracks the requests to the editor that are in flight.
    in_flight: InFlightTracker,

    /// Limits how often the editor may be restarted.
    limiter: RestartRateLimiter,

    /// Callers waiting for a launched editor to answer.
    waiting: Vec<EnsureReply>,

    /// Callers waiting for the successor of an editor that was asked to restart itself. The
    /// wait is running while this is not empty.
    successor_waiters: Vec<EnsureReply>,

    /// When the editor was last seen healthy.
    last_healthy_at: Option<Instant>,

    /// When the next poll of the editor is due.
    next_poll_at: Instant,

    /// The peer replacement count at the last verification of the peer.
    verified_peer_generation: u64,

    /// The sole listener of the port when the peer was last verified, if one was named.
    verified_listener_pid: Option<u32>,

    /// How many times the version check was reset without a peer replacement being reported.
    /// It is folded into the peer generation of the status, which keys the version check cache.
    version_resets: u64,

    /// Whether the lock release watch runs: the lock is held only because something this
    /// bridge launched may still run, and is given back once that is no longer so.
    is_lock_release_watch_active: bool,

    /// When the lock release watch looks again.
    next_lock_watch_at: Instant,

    /// Looks up the listeners of a port; replaceable so the poll can be tested.
    listener_lookup: Box<dyn Fn(u16) -> ListenerSnapshot>,

    /// A reload that proceeded is waiting for its configuration; nothing is launched meanwhile.
    is_config_apply_pending: bool,

    /// Why the last launch was refused before any process existed.
    launch_refusal: Option<LaunchRefusalReason>,

    /// The guest port cell shared with the handle, so the tools send requests to the port the
    /// actor chose.
    guest_port: Arc<AtomicU16>,

    /// Whether a handler or a tick panicked. The state may be half written from then on, so
    /// requests are refused and only the exit path, which relies on `owned`, still runs.
    is_faulted: bool,
}

impl LifecycleActor {
    /// Create the actor and the handle that reaches it.
    pub(crate) fn new(initial_config: Config) -> (Self, LifecycleHandle) {
        Self::with_platform(initial_config, PlatformProcesses, PlatformLauncher)
    }

    /// Put the actor into the state of an attached editor that stopped answering, and keep its
    /// poll from running, so that a test of the tools sees only the requests it sends itself.
    #[cfg(test)]
    pub(crate) fn hold_as_unresponsive_attached_editor(&mut self) {
        self.machine
            .apply_decided(StateEvent::PeerVerified)
            .expect("a verified peer is accepted from the start");
        self.machine
            .apply_decided(StateEvent::PingSilent)
            .expect("a silent ping is accepted from a running editor");
        self.next_poll_at = Instant::now() + Duration::from_secs(3600);
    }
}

impl<Q, L, F> LifecycleActor<Q, L, F>
where
    Q: ProcessQuery + 'static,
    L: ProcessLauncher + 'static,
    F: FileLock + 'static,
{
    /// Create the actor on the given process query and launcher.
    pub(crate) fn with_platform(
        initial_config: Config,
        processes: Q,
        launcher: L,
    ) -> (Self, LifecycleHandle) {
        let (command_sender, command_receiver) = mpsc::unbounded_channel();
        let editor_probe = EditorProbe::new(
            initial_config.http_port,
            Duration::from_secs_f64(initial_config.probe_tcp_timeout_seconds),
            Duration::from_secs_f64(initial_config.probe_ping_timeout_seconds),
        );
        let guest_port = Arc::new(AtomicU16::new(NO_GUEST_PORT));
        let lifecycle_handle = LifecycleHandle {
            sender: command_sender.clone(),
            guest_port: Arc::clone(&guest_port),
        };
        let script_hold = hold_configured_launch_script(&launcher, &initial_config.editor_path);
        let lifecycle_actor = Self {
            config: initial_config,
            machine: StateMachine::new(),
            probe: editor_probe,
            receiver: command_receiver,
            sender: command_sender,
            processes,
            launcher,
            script_hold,
            lock: None,
            owned: None,
            sweeper: CrashDialogSweeper::new(),
            note: SelfRestartNote::new(),
            peers: PeerReplacementCounter::default(),
            in_flight: InFlightTracker::new(),
            limiter: RestartRateLimiter::default(),
            waiting: Vec::new(),
            successor_waiters: Vec::new(),
            last_healthy_at: None,
            next_poll_at: Instant::now(),
            verified_peer_generation: 0,
            verified_listener_pid: None,
            version_resets: 0,
            is_lock_release_watch_active: false,
            next_lock_watch_at: Instant::now(),
            listener_lookup: Box::new(platform_listener_snapshot),
            is_config_apply_pending: false,
            launch_refusal: None,
            guest_port,
            is_faulted: false,
        };
        (lifecycle_actor, lifecycle_handle)
    }

    /// Run the actor on the current `LocalSet`. The process handle it keeps is not `Send`.
    pub(crate) fn spawn_local(self) -> tokio::task::JoinHandle<()> {
        tokio::task::spawn_local(self.run())
    }

    /// Handle commands and ticks until every handle is dropped.
    pub(crate) async fn run(mut self) {
        let mut ticker = tokio::time::interval(TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                command = self.receiver.recv() => {
                    let Some(command) = command else { break };
                    self.dispatch(command).await;
                }
                _ = ticker.tick() => {
                    self.guarded_tick().await;
                }
            }
        }
        self.stop_at_exit();
    }

    /// Handle one command. A panic in the handler puts the actor into the faulted state, and a
    /// faulted actor refuses everything except the ways out.
    async fn dispatch(&mut self, lifecycle_command: Command) {
        if self.is_faulted {
            self.refuse_while_faulted(lifecycle_command);
            return;
        }
        let guarded = CatchUnwind(Box::pin(self.handle(lifecycle_command)));
        if guarded.await.is_none() {
            log::error(
                LOGGER,
                "A lifecycle handler panicked; the lifecycle is faulted and answers every later \
                 request as an internal error.",
            );
            self.enter_fault();
        }
    }

    /// One tick of the schedule, skipped while faulted. A panic faults the actor.
    async fn guarded_tick(&mut self) {
        if self.is_faulted {
            return;
        }
        let guarded = CatchUnwind(Box::pin(self.tick()));
        if guarded.await.is_none() {
            log::error(
                LOGGER,
                "The lifecycle tick panicked; the lifecycle is faulted and answers every later \
                 request as an internal error.",
            );
            self.enter_fault();
        }
    }

    /// Stop trusting the state after a panic: it may be half written. Callers that wait for a
    /// launch are told at once; later requests are refused in `refuse_while_faulted`.
    fn enter_fault(&mut self) {
        self.is_faulted = true;
        let waiters = std::mem::take(&mut self.waiting)
            .into_iter()
            .chain(std::mem::take(&mut self.successor_waiters));
        for waiter in waiters {
            answer(waiter, Err(LifecycleHandle::internal_error()));
        }
    }

    /// Answer a command received after a panic. Requests get an internal error (a dropped
    /// reply reaches the handle as one). Stopping and leaving still end the editor this bridge
    /// launched, judged by the process handle alone and not by the state.
    fn refuse_while_faulted(&mut self, lifecycle_command: Command) {
        match lifecycle_command {
            Command::Ensure(reply) | Command::Restart(reply) => {
                answer(reply, Err(LifecycleHandle::internal_error()));
            }
            Command::RequestFailed { reply, .. } => {
                answer(reply, Err(LifecycleHandle::internal_error()));
            }
            Command::Stop(reply) | Command::ShutdownForExit(reply) => {
                // A second panic here must not stop the reply; the exit path finishes either way.
                let _ = catch_unwind(AssertUnwindSafe(|| self.stop_at_exit()));
                answer(reply, ());
            }
            // Every other command is dropped with its reply, which the handle reports as an
            // internal error (or as no answer for a status query).
            _ => {}
        }
    }

    /// The directory of the project file.
    fn project_dir(&self) -> PathBuf {
        Path::new(&self.config.uproject_path)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    /// The path of the project lock file.
    fn lock_file_path(&self) -> PathBuf {
        lock_path(&self.project_dir())
    }

    /// Apply a state event the actor decided itself. A transition the table does not allow
    /// leaves the state unchanged, which is the intended outcome of these best-effort events.
    fn apply_if_allowed(&mut self, state_event: StateEvent) {
        // Nothing is left to do when the table refuses the event: the state stays as it is.
        let _ = self.machine.apply_decided(state_event);
    }

    /// What the survivors file says about processes that may still run. Records are this
    /// bridge's own while it holds the project lock; otherwise they count as another
    /// bridge's only when the lock file names a different bridge.
    fn survivor_status(&self) -> SurvivorStatus {
        let survivors_file_path = survivors_path(&self.lock_file_path());
        let mut survivor_report = SurvivorStatus {
            record_file_path: survivors_file_path.display().to_string(),
            ..SurvivorStatus::default()
        };
        let SurvivorFileState::Valid(file) = read_survivors(&survivors_file_path) else {
            return survivor_report;
        };
        let held: Option<ProcessIdentity> = self
            .owned
            .as_ref()
            .map(|launched_process| launched_process.identity().clone());
        let taken = take_over(
            &self.processes,
            file.records,
            held.as_ref(),
            std::process::id(),
        );
        // `None` is a process that could not be judged; it counts as running.
        let judged: Vec<Option<bool>> = taken
            .iter()
            .map(|record| self.processes.is_alive(&record.identity()).ok())
            .collect();
        let is_running = |outcome: &Option<bool>| *outcome != Some(false);
        if self.lock.is_some() {
            survivor_report.is_any_running = judged.iter().any(is_running);
            survivor_report.has_unconfirmed = judged.iter().any(Option::is_none);
        } else if self.is_lock_recorded_by_another_bridge() {
            survivor_report.is_another_bridges_running = judged.iter().any(is_running);
        }
        survivor_report
    }

    /// Whether the lock file names a bridge other than this one.
    fn is_lock_recorded_by_another_bridge(&self) -> bool {
        std::fs::read(self.lock_file_path())
            .ok()
            .and_then(|bytes| parse_lock_record(&bytes))
            .and_then(|record| {
                record
                    .get(BRIDGE_PID_KEY)
                    .and_then(serde_json::Value::as_u64)
            })
            .is_some_and(|bridge_process_id| bridge_process_id != u64::from(std::process::id()))
    }

    /// Collect the status report from the state machine and the survivors file.
    fn status(&mut self) -> LifecycleStatus {
        let has_live_owned_process = self.is_owned_alive();
        let survivors = self.survivor_status();
        LifecycleStatus {
            state: self.machine.state(),
            ownership: self.machine.ownership(),
            port_occupied_reason: self.machine.port_occupied_reason(),
            refusal_kind: self.machine.refusal_kind(),
            lost_port_outcome: self.machine.lost_port_outcome(),
            is_launch_unverified: self.machine.is_launch_unverified(),
            launch_generation: self.machine.launch_generation(),
            http_port: self.config.http_port,
            peer_generation: self.peers.generation() + self.version_resets,
            has_launch_wait_expired: self.machine.has_launch_wait_expired(),
            launch_refusal: self.launch_refusal,
            has_live_owned_process,
            survivors,
            launched_extra_arguments: self
                .machine
                .launched_extra_arguments()
                .filter(|_| has_live_owned_process)
                .map(<[String]>::to_vec),
        }
    }

    /// Terminate the editor this bridge launched and forget it, whatever the mode (a guest
    /// stops the process it launched too), then settle into the stopped state.
    fn stop(&mut self) {
        self.close_owned_process();
        self.discard_owned();
        self.apply_if_allowed(StateEvent::Stopped);
        self.note.cancel();
        self.last_healthy_at = None;
        self.release_lock_unless_needed();
    }

    /// The outcome reported to a caller of `ensure_editor` or `restart_editor`.
    fn outcome(&self, has_launched: bool) -> EnsureOutcome {
        EnsureOutcome {
            state: self.machine.state(),
            ownership: self.machine.ownership(),
            has_launched,
        }
    }

    /// Handle one command.
    async fn handle(&mut self, lifecycle_command: Command) {
        crate::lifecycle::panic_injection::panic_if_armed();
        match lifecycle_command {
            Command::Ensure(reply) => self.ensure(reply).await,
            Command::Restart(reply) => self.restart(reply).await,
            Command::Status(reply) => {
                answer(reply, self.status());
            }
            Command::ReloadCheck(reply) => {
                let check = match reload_decline(&self.machine) {
                    Some(kind) => ReloadCheck::Declined(kind),
                    None => ReloadCheck::Allowed,
                };
                answer(reply, check);
            }
            Command::PrepareReload(reply) => {
                let preparation = self.prepare_reload().await;
                answer(reply, preparation);
            }
            Command::FinishReloadExit { is_refused, reply } => {
                answer(reply, self.finish_reload_exit(is_refused));
            }
            Command::ReloadApplied(config) => self.on_reload_applied(*config),
            Command::AbandonReload => self.is_config_apply_pending = false,
            Command::RequestStarted => self.in_flight.request_started(Instant::now()),
            Command::RequestFinished => self.in_flight.request_finished(),
            Command::RequestFailed {
                launch_generation,
                reply,
            } => {
                let verdict = self.on_request_failed(launch_generation).await;
                answer(reply, verdict);
            }
            Command::ExpectSelfRestart(window) => self.note.expect(Instant::now(), window),
            Command::ExtendSelfRestart(window) => self.note.extend(Instant::now(), window),
            Command::CancelSelfRestart => self.note.cancel(),
            Command::PeerReplaced => self.peers.on_peer_replaced(),
            Command::IntentionalShutdown => self.on_intentional_shutdown(),
            Command::Stop(reply) => {
                self.stop();
                answer(reply, ());
            }
            Command::ShutdownForExit(reply) => {
                self.stop_at_exit();
                answer(reply, ());
            }
            Command::SuccessorWaitFinished { has_responded } => {
                self.on_successor_wait_finished(has_responded).await;
            }
            Command::LaunchWaitFinished {
                generation,
                outcome,
            } => self.on_launch_wait_finished(generation, outcome),
            Command::PortFreed { generation } => {
                if generation == self.machine.launch_generation() {
                    self.relaunch_after_port_freed();
                }
            }
            Command::ChildTaskPanicked => {
                log::error(
                    LOGGER,
                    "A lifecycle child task panicked; the lifecycle is faulted and answers every \
                     later request as an internal error.",
                );
                self.enter_fault();
            }
        }
    }

    // ----- ensure ---------------------------------------------------------------------

    /// Make sure an editor that answers exists, and answer `reply` when that is settled.
    async fn ensure(&mut self, ensure_reply: EnsureReply) {
        if !self.successor_waiters.is_empty() {
            // The same wait settles every caller that arrives while it runs.
            self.successor_waiters.push(ensure_reply);
            return;
        }
        if matches!(
            self.machine.state(),
            EditorState::Starting | EditorState::Restarting
        ) {
            if self.machine.has_launch_wait_expired() {
                self.dismiss_crash_dialogs("waiting again for the editor this bridge launched");
                self.spawn_launch_wait();
            }
            self.waiting.push(ensure_reply);
            return;
        }

        // An editor recorded as not answering is looked at like any other: the port decides.
        // A port that is down is handled by the launch path below (which never launches over
        // a process this bridge still has), and a port that is held is checked for identity
        // and forwarded to only when the conditions in `describe_passthrough_refusal` hold.
        // The editor is never terminated here.
        self.resolve_guest_port().await;
        let observed = self.probe.observe().await;
        if observed.is_port_listening {
            let ensure_outcome = if observed.is_ping_ok {
                let result = self.verify_peer().await;
                self.settle_peer(result)
            } else {
                // A port that listens but does not answer the ping is not asked anything: the
                // handshake would only wait for its own time-out. The process table decides.
                self.settle_silent_port().await
            };
            answer(ensure_reply, ensure_outcome);
            return;
        }

        if self.begin_successor_wait() == SuccessorWaitOutcome::Started {
            self.successor_waiters.push(ensure_reply);
            return;
        }

        if self.config.is_attach_only {
            answer(ensure_reply, Err(LaunchError::new(
                LaunchErrorKind::GuestMode,
                "No editor answers and this bridge runs in guest mode, so it does not launch one.",
            )));
            return;
        }
        if self.is_config_apply_pending {
            answer(
                ensure_reply,
                Err(LaunchError::new(
                    LaunchErrorKind::ReloadInProgress,
                    "A configuration reload is in progress; no editor is launched until it ends.",
                )),
            );
            return;
        }
        self.note_port_down_before_launch();
        match self.begin_launch(false) {
            Ok(()) => {
                self.spawn_launch_wait();
                self.waiting.push(ensure_reply);
            }
            Err(error) => {
                answer(ensure_reply, Err(error));
            }
        }
    }

    /// A request failed at the transport level. A failure of an earlier launch generation says
    /// nothing about the editor now running. Otherwise the editor is looked at right away: a
    /// refused port and a port held by a process that does not answer end the request, while an
    /// editor that answers again or a port nobody listens on lets the request be retried, where
    /// the ensure step settles what to do.
    async fn on_request_failed(&mut self, launch_generation: u64) -> Result<(), LaunchError> {
        if launch_generation != self.machine.launch_generation() {
            return Ok(());
        }
        // Look at the editor on the next tick instead of waiting out the backoff.
        self.next_poll_at = Instant::now();

        match self.machine.state() {
            EditorState::PortOccupied => return Err(self.recorded_port_refusal()),
            EditorState::Running | EditorState::Unresponsive => {}
            _ => return Ok(()),
        }
        if self.note.is_expected(Instant::now()) {
            // The editor was asked to replace itself: the failure is the restart.
            return Ok(());
        }

        let port = self.config.http_port;
        let observed = self.probe.observe().await;
        if !observed.is_port_listening {
            log::info(
                LOGGER,
                &format!(
                    "Nothing listens on port {port} any more; treating the connection error as a \
                     crash."
                ),
            );
            return Ok(());
        }
        if !observed.is_ping_ok {
            log::warning(
                LOGGER,
                &format!(
                    "The connection to the editor broke, but port {port} is still held by a \
                     process that does not answer the health ping; not restarting it \
                     automatically."
                ),
            );
            return Err(LaunchError::new(
                LaunchErrorKind::UnresponsiveEditor,
                format!(
                    "The connection to the editor on port {port} was lost, but the port is still \
                     held by a process that does not answer. The editor may be busy or \
                     stuck, so \
                     it was not restarted automatically. Retry once it answers again, or restart \
                     it explicitly."
                ),
            ));
        }

        if self.should_check_peer_identity() {
            let result = self.verify_peer().await;
            self.settle_peer(result)?;
        }
        log::info(
            LOGGER,
            "The editor answers the health ping again by the time the connection error was \
             handled; skipping the restart.",
        );
        Ok(())
    }

    /// Take the self-restart note: reading and clearing are one step, because the note
    /// answers a single port-down observation. Tells whether it was still valid.
    fn consume_self_restart_note(&mut self) -> SelfRestartNoteState {
        let is_valid = self.note.is_expected(Instant::now());
        self.note.cancel();
        if is_valid {
            SelfRestartNoteState::Valid
        } else {
            SelfRestartNoteState::Stale
        }
    }

    /// The port is down. When the editor was asked to replace itself, start waiting for its
    /// successor instead of launching a second editor onto the port the successor is about to
    /// bind. Returns whether the wait was started; `NotStarted` means the ordinary port-down
    /// handling applies (nothing was expected, or the editor left a crash marker and died
    /// instead).
    fn begin_successor_wait(&mut self) -> SuccessorWaitOutcome {
        if self.consume_self_restart_note() == SelfRestartNoteState::Stale {
            return SuccessorWaitOutcome::NotStarted;
        }
        if has_crash_marker(&self.project_dir()) {
            log::warning(
                LOGGER,
                "The editor was asked to replace itself but left a crash marker behind; treating \
                 it as a crash.",
            );
            return SuccessorWaitOutcome::NotStarted;
        }
        log::info(
            LOGGER,
            &format!(
                "Nothing is listening on port {} and the editor was asked to replace itself; \
                 waiting for its successor instead of launching a second editor.",
                self.config.http_port
            ),
        );
        let command_sender = self.sender.clone();
        let deadline = Duration::from_secs(self.config.http_startup_timeout_seconds);
        let editor_probe = EditorProbe::new(
            self.config.http_port,
            Duration::from_secs_f64(self.config.probe_tcp_timeout_seconds),
            Duration::from_secs_f64(self.config.probe_ping_timeout_seconds),
        );
        spawn_supervised(self.sender.clone(), async move {
            let start = Instant::now();
            let has_responded = loop {
                let observed = editor_probe.observe().await;
                if observed.is_port_listening && observed.is_ping_ok {
                    break true;
                }
                if start.elapsed() >= deadline {
                    break false;
                }
                tokio::time::sleep(WAIT_POLL_INTERVAL).await;
            };
            // The actor may already be gone, in which case nobody waits for the report.
            let _ = command_sender.send(Command::SuccessorWaitFinished { has_responded });
        });
        // Registered by the caller together with its reply; marks the wait as running.
        SuccessorWaitOutcome::Started
    }

    /// The wait for the successor ended. A successor that answered is let go through the
    /// ordinary checks again as an editor nobody owns, so its identity is proven before it is
    /// adopted; one that never answered is a crash.
    async fn on_successor_wait_finished(&mut self, has_responded: bool) {
        let waiters: Vec<EnsureReply> = std::mem::take(&mut self.successor_waiters);
        if !has_responded {
            self.apply_if_allowed(StateEvent::PortDownCrashed);
            let launch_error = LaunchError::new(
                LaunchErrorKind::StartupTimeout,
                format!(
                    "Editor did not become ready within {}s: the editor was asked to replace \
                     itself, and no successor answered on port {}.",
                    self.config.http_startup_timeout_seconds, self.config.http_port
                ),
            );
            for waiter in waiters {
                answer(waiter, Err(launch_error.clone()));
            }
            return;
        }
        // The handle held for the departed editor belongs to a process that is gone; a
        // departing process that still runs is remembered as a survivor.
        self.discard_owned();
        self.apply_if_allowed(StateEvent::Stopped);
        for waiter in waiters {
            self.ensure(waiter).await;
        }
    }

    /// The port is down and a launch is about to happen: write what became of the old
    /// editor, if there was one.
    fn note_port_down_before_launch(&mut self) {
        if matches!(
            self.machine.state(),
            EditorState::Running | EditorState::Unresponsive
        ) {
            let has_crashed = self.machine.ownership() != Ownership::None
                && has_crash_marker(&self.project_dir());
            let state_event = if has_crashed {
                StateEvent::PortDownCrashed
            } else {
                StateEvent::PortDownGone
            };
            // An event the table refuses leaves the state unchanged; the log below says what was
            // seen.
            let _ = self.machine.apply(state_event);
            if has_crashed {
                self.log_crash_evidence("the previous editor died");
            } else {
                self.discard_owned();
            }
        }
    }

    /// Apply the result of the identity check and answer with the editor that results.
    fn settle_peer(&mut self, result: PeerCheck) -> Result<EnsureOutcome, LaunchError> {
        match result {
            PeerCheck::Verified {
                is_unverified,
                listener_pid,
            } => {
                if is_unverified {
                    log::warning(
                        LOGGER,
                        "Attached to an editor that did not report its project (allowed by \
                         configuration).",
                    );
                }
                // A launch that failed leaves the ownership without a handle, so the process is
                // looked at and not only a handle that went stale.
                let has_lost_process =
                    self.machine.ownership() == Ownership::Owned && !self.is_owned_alive();
                self.apply_if_allowed(StateEvent::PeerVerified);
                self.last_healthy_at = Some(Instant::now());
                self.verified_peer_generation = self.peers.generation();
                self.verified_listener_pid = listener_pid;
                if has_lost_process {
                    self.readopt_peer();
                }
                Ok(self.outcome(false))
            }
            PeerCheck::Keep => self.settle_kept_peer(INCOMPLETE_HANDSHAKE_PHRASE),
            PeerCheck::Refused(occupied_reason, refusal_kind, detail) => {
                self.refuse_port(occupied_reason, refusal_kind, detail)
            }
            PeerCheck::LostPort { listener_pid } => {
                let was_launched = self.machine.is_launch_unverified();
                self.settle_lost_port(listener_pid);
                Err(self.port_refused_error(
                    PortOccupiedReason::LaunchedEditorLostPort,
                    was_launched,
                    Some(LOST_PORT_DETAIL),
                ))
            }
        }
    }

    /// Decide what a port that listens but does not answer the ping means for a request.
    /// Nothing is sent to it and no handshake is tried: whether the request may go on is read
    /// from the process table and from what this bridge already knows about the editor.
    /// A port with no editor behind it that this bridge knows is refused; the editor this
    /// bridge launched is looked at first; then the conditions for passing a request through
    /// to an unproven peer decide; and the editor is recorded as not answering only when it
    /// has been silent for the unresponsive time-out.
    async fn settle_silent_port(&mut self) -> Result<EnsureOutcome, LaunchError> {
        if self.machine.ownership() == Ownership::None {
            return self.refuse_port(PortOccupiedReason::Unconfirmed, None, None);
        }

        let peer_context = self.peer_context(false);
        if let Some(expected_pid) = peer_context.expected_pid {
            let finding = classify_own_listener_with_recheck(
                &PlatformPortOwner,
                &PlatformProcesses,
                self.config.http_port,
                expected_pid,
            )
            .await;
            match finding.verdict {
                OwnListenerVerdict::NotOurs => {
                    return self.settle_peer(PeerCheck::LostPort {
                        listener_pid: finding.sole_listener,
                    });
                }
                OwnListenerVerdict::Unknown if !self.config.is_unverified_port_owner_allowed => {
                    return self.refuse_port(PortOccupiedReason::Unconfirmed, None, None);
                }
                _ => {}
            }
        }

        self.settle_kept_peer(SILENT_PING_PHRASE)?;

        let now = Instant::now();
        let reference = health_reference_time(
            self.last_healthy_at,
            self.in_flight.suppression_expired_at(),
        );
        let threshold = Duration::from_secs(self.config.unresponsive_timeout_seconds);
        let is_silent_within_grace = is_within_unresponsive_grace(now, reference, threshold);
        if !is_silent_within_grace && self.machine.state() == EditorState::Running {
            log::warning(
                LOGGER,
                &format!(
                    "The editor on port {} has not answered for the unresponsive time-out - \
                     state: UNRESPONSIVE. Not launching another editor: the port is still held.",
                    self.config.http_port
                ),
            );
            self.apply_if_allowed(StateEvent::PingSilent);
        }
        Ok(self.outcome(false))
    }

    /// A peer that could not be proven right now: the editor this bridge already uses is kept,
    /// but only while nothing suggests that the port changed hands. Anything else holding the
    /// port is refused, with the reason written to the log.
    fn settle_kept_peer(&mut self, silence: &str) -> Result<EnsureOutcome, LaunchError> {
        let Some(detail) = self.describe_passthrough_refusal(silence) else {
            return Ok(self.outcome(false));
        };
        log::error(
            LOGGER,
            &format!(
                "Port {} is not usable ({UNCONFIRMED_REASON_NAME}): {detail}.",
                self.config.http_port
            ),
        );
        self.refuse_port(PortOccupiedReason::Unconfirmed, None, Some(detail))
    }

    /// Why a silent holder of the port must not be passed through as the editor this bridge
    /// uses, or `None` when it may be. `silence` says how the holder failed the check.
    fn describe_passthrough_refusal(&mut self, silence: &str) -> Option<String> {
        let editor_state = self.machine.state();
        let is_usable = matches!(
            editor_state,
            EditorState::Running | EditorState::Unresponsive
        ) && self.machine.ownership() != Ownership::None;
        if !is_usable {
            return Some(format!(
                "this bridge was not using the editor on the port (state {editor_state}), \
                    and whatever \
                 holds the port {silence}"
            ));
        }
        if self.machine.is_launch_unverified() {
            return Some(format!(
                "the editor this bridge launched has not been confirmed yet, and whatever holds \
                 the port {silence}"
            ));
        }
        if self.is_owned_handle_stale() {
            return Some(format!(
                "the editor this bridge launched has exited, and whatever still holds the port \
                 {silence}"
            ));
        }
        if self.peers.generation() != self.verified_peer_generation {
            return Some(format!(
                "the editor this bridge was talking to has been replaced, and whatever now holds \
                 the port {silence}"
            ));
        }
        let confirmed_pid = self.verified_listener_pid?;
        let listener = (self.listener_lookup)(self.config.http_port);
        if listener.is_lookup_successful && listener.sole_listener == Some(confirmed_pid) {
            return None;
        }
        Some(format!(
            "the process listening on the port is no longer the one confirmed earlier, or \
                could \
             not be determined, and it {silence}"
        ))
    }

    /// Whether the handle this bridge holds belongs to a process that has already exited
    /// while the combination still says that the bridge launched the editor.
    fn is_owned_handle_stale(&mut self) -> bool {
        self.machine.ownership() == Ownership::Owned
            && self.owned.is_some()
            && !self.is_owned_alive()
    }

    /// A verified peer holds the port although the process this bridge launched has exited,
    /// most likely because the editor replaced itself: adopt it as an attached editor and drop
    /// the handle of the process that is gone.
    fn readopt_peer(&mut self) {
        log::info(
            LOGGER,
            &format!(
                "The editor this bridge launched has been replaced by another process \
                    confirmed \
                 as this project's editor on port {}; adopting it and dropping the handle of the \
                 process that exited.",
                self.config.http_port
            ),
        );
        self.machine.readopt_as_attached();
        self.reset_version_check();
        self.note.cancel();
        self.discard_owned();
    }

    /// The error a refused port is reported with, worded by the reason, the kind and the
    /// outcome recorded for the refusal. `detail` says why the holder was refused when the
    /// check found out.
    fn port_refused_error(
        &self,
        occupied_reason: PortOccupiedReason,
        was_launched: bool,
        detail: Option<&str>,
    ) -> LaunchError {
        let message = describe_port_refusal(&PortRefusal {
            port: self.config.http_port,
            uproject: &self.config.uproject_path,
            reason: occupied_reason,
            kind: self.machine.refusal_kind(),
            lost_port_outcome: self.machine.lost_port_outcome(),
            was_launched,
            detail: detail.unwrap_or(DETAIL_IN_LOG_TEXT),
        });
        LaunchError::new(LaunchErrorKind::PortRefused, message)
    }

    /// The error for a request that meets a port refused earlier: the recorded reason is
    /// worded again, with nothing known about whether the refusal was made in this call.
    fn recorded_port_refusal(&self) -> LaunchError {
        let occupied_reason = self
            .machine
            .port_occupied_reason()
            .unwrap_or(PortOccupiedReason::Unconfirmed);
        self.port_refused_error(occupied_reason, false, None)
    }

    /// Record that the port is refused and build the error for it.
    fn refuse_port(
        &mut self,
        occupied_reason: PortOccupiedReason,
        refusal_kind: Option<RefusalKind>,
        detail: Option<String>,
    ) -> Result<EnsureOutcome, LaunchError> {
        let was_launched = self.machine.is_launch_unverified();
        self.apply_if_allowed(StateEvent::PortRefused);
        self.machine
            .record_refusal(occupied_reason, refusal_kind, None);
        Err(self.port_refused_error(occupied_reason, was_launched, detail.as_deref()))
    }

    /// The editor this bridge launched is not the one holding the port. When the launch is
    /// still unverified the bridge closes its own process (nothing was ever shown to the
    /// user); a verified one is left running because it may hold unsaved work.
    fn settle_lost_port(&mut self, listener_pid: Option<u32>) {
        if let Some(pid) = listener_pid {
            log::warning(
                LOGGER,
                &format!("Process {pid}, not the launched editor, listens on the port."),
            );
        }
        let mut is_closed = false;
        let lost_port_outcome = if self.machine.is_launch_unverified() && self.owned.is_some() {
            let close_outcome = self.close_owned_process();
            // A process that cannot be closed, or that leaves editor processes behind, is
            // reported as not closed; what remains is recorded for the next look.
            if close_outcome == CloseOutcome::Failed
                || self.discard_owned() == DiscardOutcome::SurvivorsRemain
            {
                LostPortOutcome::CloseFailed
            } else {
                is_closed = true;
                LostPortOutcome::Closed
            }
        } else {
            LostPortOutcome::LeftRunning
        };
        if is_closed {
            self.apply_if_allowed(StateEvent::Stopped);
        }
        log::error(
            LOGGER,
            &format!(
                "Port {} is not usable ({LOST_PORT_REASON_NAME}): {LOST_PORT_DETAIL}.",
                self.config.http_port
            ),
        );
        self.apply_if_allowed(StateEvent::PortRefused);
        self.machine.record_refusal(
            PortOccupiedReason::LaunchedEditorLostPort,
            None,
            Some(lost_port_outcome),
        );
    }

    /// The facts about the bridge's own process that the identity check needs.
    fn peer_context(&mut self, is_launch_route: bool) -> PeerContext {
        PeerContext {
            expected_pid: if self.is_owned_alive() {
                self.owned
                    .as_ref()
                    .map(|launched_process| launched_process.identity().process_id)
            } else {
                None
            },
            is_launch_route,
            has_no_ownership: self.machine.ownership() == Ownership::None,
        }
    }

    /// Check who answers on the port, with the facts about the launched process.
    async fn verify_peer(&mut self) -> PeerCheck {
        let peer_context = self.peer_context(false);
        verify_peer_with(&self.config, peer_context).await
    }

    // ----- launch ---------------------------------------------------------------------

    /// Everything up to and including the process creation. On success the state is
    /// STARTING (or RESTARTING) and the editor is unverified.
    fn begin_launch(&mut self, is_restart: bool) -> Result<(), LaunchError> {
        let result = self.begin_launch_inner(is_restart);
        match &result {
            Ok(()) => self.launch_refusal = None,
            Err(error) => {
                if let Some(refusal) = error.refusal {
                    self.launch_refusal = Some(refusal);
                }
            }
        }
        result
    }

    /// The launch steps behind `begin_launch`, without the bookkeeping of the refusal.
    fn begin_launch_inner(&mut self, is_restart: bool) -> Result<(), LaunchError> {
        if self.config.is_attach_only {
            return Err(LaunchError::new(
                LaunchErrorKind::GuestMode,
                "This bridge runs in guest mode and never launches an editor.",
            ));
        }
        if self.is_owned_alive() {
            return Err(LaunchError::new(
                LaunchErrorKind::PreviousLaunchStillRunning,
                "An editor launched by this bridge is still running.",
            ));
        }
        // A dialog left over from the previous editor must not hold the new one back.
        self.dismiss_crash_dialogs("preparing a fresh launch");
        let launch_request = build_launch_request(&self.config)?;
        self.acquire_lock()?;
        self.check_survivors()?;

        let records_path = survivors_path(&self.lock_file_path());
        // The announcement names this bridge by its real identity so that a later bridge can
        // tell whether it still runs. Without a readable identity nothing is announced.
        let announcements: Vec<SurvivorRecord> = match self.processes.identity(std::process::id()) {
            Ok(Some(own)) => vec![SurvivorRecord {
                kind: SurvivorKind::Launching,
                process_id: own.process_id,
                creation_time: own.creation_time,
                executable_name: own.executable_name,
                announced_at: Some(current_filetime()),
            }],
            _ => Vec::new(),
        };
        if write_atomically(&records_path, &self.config.uproject_path, &announcements).is_err() {
            self.release_lock_if_held();
            return Err(LaunchError::new(
                LaunchErrorKind::RecordUnwritable,
                "The launch record cannot be written, so no editor was launched.",
            ));
        }

        let state_event = if is_restart {
            StateEvent::RestartStarted
        } else {
            StateEvent::LaunchStarted
        };
        if self.machine.state() != EditorState::Restarting
            && self.machine.apply_decided(state_event).is_err()
        {
            self.apply_if_allowed(StateEvent::Stopped);
            self.apply_if_allowed(state_event);
        }
        delete_crash_marker(&self.project_dir());
        match self
            .launcher
            .launch_editor(&launch_request, self.script_hold.as_ref())
            .map_err(LaunchError::from)
        {
            Ok(launched_process) => {
                let process_identity = launched_process.identity().clone();
                let launched = SurvivorRecord {
                    kind: SurvivorKind::Launched,
                    process_id: process_identity.process_id,
                    creation_time: process_identity.creation_time,
                    executable_name: process_identity.executable_name,
                    announced_at: None,
                };
                if write_atomically(&records_path, &self.config.uproject_path, &[launched]).is_err()
                {
                    log::warning(
                        LOGGER,
                        "The survivors record could not be updated after the launch.",
                    );
                }
                self.machine
                    .record_launched_extra_arguments(self.config.editor_extra_arguments.clone());
                self.owned = Some(launched_process);
                self.note.cancel();
                Ok(())
            }
            Err(error) => {
                self.apply_if_allowed(StateEvent::Stopped);
                remove_survivors(&records_path);
                self.release_lock_if_held();
                Err(error)
            }
        }
    }

    /// Take the project lock unless it is already held.
    fn acquire_lock(&mut self) -> Result<(), LaunchError> {
        if self.lock.is_some() {
            return Ok(());
        }
        let lock_file_path = self.lock_file_path();
        match LockHolder::<F>::acquire(
            &lock_file_path,
            &self.config.uproject_path,
            self.config.http_port,
        ) {
            Ok(Acquired::Held(holder)) => {
                self.lock = Some(holder);
                Ok(())
            }
            Ok(Acquired::HeldByAnother) => Err(LaunchError::new(
                LaunchErrorKind::ProjectLockedByAnotherBridge,
                "Another mcp_proxy instance is already driving this project.",
            )),
            Ok(Acquired::Unavailable(error)) => {
                log::warning(
                    LOGGER,
                    &format!("The project lock is unavailable ({error}); continuing without it."),
                );
                Ok(())
            }
            Err(error) => Err(LaunchError::new(
                LaunchErrorKind::Os,
                format!("The project lock file could not be prepared: {error}"),
            )),
        }
    }

    /// Refuse to launch on top of a process a previous bridge left behind.
    fn check_survivors(&self) -> Result<(), LaunchError> {
        let survivors_file_path = survivors_path(&self.lock_file_path());
        let SurvivorFileState::Valid(file) = read_survivors(&survivors_file_path) else {
            return Ok(());
        };
        let held: Option<ProcessIdentity> = self
            .owned
            .as_ref()
            .map(|launched_process| launched_process.identity().clone());
        let taken = take_over(
            &self.processes,
            file.records,
            held.as_ref(),
            std::process::id(),
        );
        // An undecidable answer counts as alive: do not launch on top of it.
        if taken
            .iter()
            .any(|record| is_record_live(&self.processes, record))
        {
            return Err(LaunchError::new(
                LaunchErrorKind::PreviousLaunchStillRunning,
                "A process launched by an earlier bridge for this project is still running.",
            ));
        }
        Ok(())
    }

    /// Forcibly end the launched process and wait for it to be gone, so that what follows
    /// (`discard_owned` reads whether it still runs) never takes a process this call just
    /// ended for a survivor. A kill only signals; the wait is bounded by the configured
    /// process exit wait. Returns `Failed` when the process could not be ended or did not go
    /// away in time; `Closed` too when none is held.
    fn close_owned_process(&mut self) -> CloseOutcome {
        let wait = Duration::from_secs(self.config.process_exit_wait_seconds);
        let Some(launched_process) = self.owned.as_mut() else {
            return CloseOutcome::Closed;
        };
        if let Err(error) = launched_process.kill() {
            log::warning(
                LOGGER,
                &format!("The launched editor could not be closed: {error}"),
            );
            return CloseOutcome::Failed;
        }
        match launched_process.wait_timeout(wait) {
            Ok(Some(_)) => CloseOutcome::Closed,
            Ok(None) => {
                log::warning(
                    LOGGER,
                    &format!(
                        "The editor process did not exit within {}s of being closed.",
                        wait.as_secs()
                    ),
                );
                CloseOutcome::Failed
            }
            Err(error) => {
                log::warning(
                    LOGGER,
                    &format!("The editor process could not be waited for: {error}"),
                );
                CloseOutcome::Failed
            }
        }
    }

    /// Whether the process this bridge launched is held and still runs.
    fn is_owned_alive(&mut self) -> bool {
        match self.owned.as_mut() {
            None => false,
            Some(launched_process) => !matches!(launched_process.try_exit_code(), Ok(Some(_))),
        }
    }

    /// The editor processes still running below the process the bridge launched, found by
    /// the launched process's identity so that a reused process id is not followed.
    fn live_descendants_of(
        &self,
        process_identity: &ProcessIdentity,
    ) -> Result<Vec<ProcessIdentity>, ()> {
        let patterns = EDITOR_PROCESS_PATTERNS.map(str::to_owned);
        let descendant_query = DescendantQuery {
            ancestor_process_id: process_identity.process_id,
            name_patterns: &patterns,
            ancestor_creation_time: Some(process_identity.creation_time),
            created_after: None,
            max_depth: EDITOR_PROCESS_MAX_DEPTH,
        };
        self.processes
            .find_live_descendants(&descendant_query)
            .map_err(|_| ())
    }

    /// Forget the process the bridge launched. What still runs (the process itself and the
    /// editor processes below it) is written to the survivors file and the lock is kept for
    /// it; when nothing runs the file is removed and the lock released. Returns whether
    /// anything survives. A descendant list that cannot be read counts as a survivor.
    fn discard_owned(&mut self) -> DiscardOutcome {
        let mut launched_process = self.owned.take();
        self.machine.clear_launched_extra_arguments();
        let mut records = Vec::new();
        let mut is_undecidable = false;
        if let Some(launched_process) = launched_process.as_mut() {
            let process_identity = launched_process.identity().clone();
            if !matches!(launched_process.try_exit_code(), Ok(Some(_))) {
                records.push(SurvivorRecord::launched(process_identity.clone()));
            }
            match self.live_descendants_of(&process_identity) {
                Ok(found) => {
                    records.extend(found.into_iter().map(SurvivorRecord::editor_descendant))
                }
                Err(()) => is_undecidable = true,
            }
        }
        let survivors_file_path = survivors_path(&self.lock_file_path());
        if records.is_empty() && !is_undecidable {
            remove_survivors(&survivors_file_path);
            self.release_lock_if_held();
            return DiscardOutcome::NothingSurvives;
        }
        if !records.is_empty()
            && write_atomically(&survivors_file_path, &self.config.uproject_path, &records).is_err()
        {
            log::warning(LOGGER, "The survivors record could not be written.");
        }
        DiscardOutcome::SurvivorsRemain
    }

    /// Release the project lock when nothing the bridge launched still runs: no live owned
    /// process and no live process in the survivors file.
    /// Returns whether the lock was released. When it has to be kept, the release watch starts
    /// so it is given back once nothing needs it any more.
    fn release_lock_unless_needed(&mut self) -> LockReleaseOutcome {
        if self.lock.is_none() {
            return LockReleaseOutcome::NotReleased;
        }
        if self.is_owned_alive() {
            self.start_lock_release_watch();
            return LockReleaseOutcome::NotReleased;
        }
        self.owned = None;
        let survivors_file_path = survivors_path(&self.lock_file_path());
        if let SurvivorFileState::Valid(file) = read_survivors(&survivors_file_path) {
            let is_any_live = file
                .records
                .iter()
                .filter(|record| record.kind != SurvivorKind::Launching)
                .any(|record| is_record_live(&self.processes, record));
            if is_any_live {
                self.start_lock_release_watch();
                return LockReleaseOutcome::NotReleased;
            }
        }
        remove_survivors(&survivors_file_path);
        self.release_lock_if_held();
        LockReleaseOutcome::Released
    }

    /// Start the lock release watch unless it already runs. It spawns nothing, terminates
    /// nothing and writes no state.
    fn start_lock_release_watch(&mut self) {
        if self.is_lock_release_watch_active {
            return;
        }
        self.is_lock_release_watch_active = true;
        self.next_lock_watch_at = Instant::now() + self.lock_release_watch_interval();
    }

    /// The gap between two looks of the lock release watch.
    fn lock_release_watch_interval(&self) -> Duration {
        Duration::from_secs(self.config.process_exit_wait_seconds)
            .max(LOCK_RELEASE_WATCH_MIN_INTERVAL)
    }

    /// One look of the lock release watch: give the lock back once nothing this bridge
    /// launched runs any more. The watch ends when the lock was released or is not held.
    fn run_lock_release_watch(&mut self, now: Instant) {
        if !self.is_lock_release_watch_active || now < self.next_lock_watch_at {
            return;
        }
        if self.lock.is_none() {
            self.is_lock_release_watch_active = false;
            return;
        }
        self.next_lock_watch_at = now + self.lock_release_watch_interval();
        if self.release_lock_unless_needed() == LockReleaseOutcome::Released {
            self.is_lock_release_watch_active = false;
            log::info(
                LOGGER,
                "Nothing this bridge launched is running any more - project lock released.",
            );
        }
    }

    /// Forget the cached outcome of the version check: the editor behind the port may be a
    /// different one from here on.
    fn reset_version_check(&mut self) {
        self.version_resets += 1;
    }

    /// The bridge is ending: close the editor it launched (never one it merely attached
    /// to, and never anything in guest mode), record what still runs for the next bridge
    /// and let go of the lock. After a panic the state may be half written, so only the
    /// process handle, which is set only for an editor this bridge launched, decides what is
    /// closed.
    fn stop_at_exit(&mut self) {
        let may_close = self.is_faulted || self.machine.ownership() != Ownership::Attached;
        if !self.config.is_attach_only && may_close {
            self.close_owned_process();
        }
        self.discard_owned();
        self.release_lock_if_held();
        if let Some(mut script_hold) = self.script_hold.take() {
            script_hold.close();
        }
    }

    /// Give the project lock back when it is held.
    fn release_lock_if_held(&mut self) {
        if let Some(holder) = self.lock.take() {
            holder.release();
        }
    }

    /// In guest mode, take the editor's port from the endpoint descriptor when something
    /// answers a TCP connection there, and fall back to the configured port otherwise. The
    /// editor that owns the project may listen on another port than the configured one, and
    /// the descriptor is only a hint: nothing is trusted before the identity check.
    async fn resolve_guest_port(&mut self) {
        if !self.config.is_attach_only {
            return;
        }
        let configured_project =
            ConfiguredProjectPath::from_config_value(&self.config.uproject_path);
        let descriptor_file = self.config.endpoint_descriptor_file();
        let Some(descriptor_port) =
            read_endpoint_descriptor_port(&descriptor_file, &configured_project)
        else {
            return;
        };
        if self.is_port_listening(descriptor_port).await {
            self.use_guest_port(descriptor_port);
            return;
        }

        let configured_port = self.config.configured_http_port;
        if self.is_port_listening(configured_port).await {
            log::info(
                LOGGER,
                &format!(
                    "Endpoint descriptor names port {descriptor_port} for this project, but \
                     nothing answers a TCP connection there. Falling back to the configured \
                     port {configured_port}, which is listening."
                ),
            );
        } else {
            log::warning(
                LOGGER,
                &format!(
                    "Endpoint descriptor names port {descriptor_port} for this project, but \
                     neither that port nor the configured port {configured_port} answers a TCP \
                     connection."
                ),
            );
        }
        self.use_guest_port(configured_port);
    }

    /// Whether a TCP connection to `port` is accepted. Only the connection is tried, so no
    /// request reaches whatever listens there.
    async fn is_port_listening(&self, port: u16) -> bool {
        let editor_probe = EditorProbe::new(
            port,
            Duration::from_secs_f64(self.config.probe_tcp_timeout_seconds),
            Duration::from_secs_f64(self.config.probe_ping_timeout_seconds),
        );
        editor_probe.is_tcp_connectable().await
    }

    /// Use `port` for the editor from now on. A port that differs from the one used so far
    /// belongs to another editor process, so what was learned about the previous one is
    /// dropped.
    fn use_guest_port(&mut self, port: u16) {
        if port != self.config.http_port {
            self.reset_version_check();
        }
        self.config.http_port = port;
        self.probe.set_port(port);
        self.guest_port.store(port, Ordering::Relaxed);
    }

    /// Start the child task that waits for the launched editor to answer.
    fn spawn_launch_wait(&mut self) {
        let generation = self.machine.launch_generation();
        let peer_context = self.peer_context(true);
        let bridge_config = self.config.clone();
        let command_sender = self.sender.clone();
        let deadline = Duration::from_secs(self.config.http_startup_timeout_seconds);
        spawn_supervised(self.sender.clone(), async move {
            let start = Instant::now();
            let editor_probe = EditorProbe::new(
                bridge_config.http_port,
                Duration::from_secs_f64(bridge_config.probe_tcp_timeout_seconds),
                Duration::from_secs_f64(bridge_config.probe_ping_timeout_seconds),
            );
            let ping_timeout = Duration::from_secs_f64(bridge_config.probe_ping_timeout_seconds);
            let wait_outcome = loop {
                // The ping may take up to the time left, never less than the usual budget, so it
                // is not abandoned while a starting editor is still busy and the editor never
                // writes its answer to a connection this bridge already closed.
                let remaining = deadline.saturating_sub(start.elapsed());
                let observed = editor_probe
                    .with_ping_timeout(ping_timeout.max(remaining))
                    .observe()
                    .await;
                if observed.is_port_listening && observed.is_ping_ok {
                    break match verify_peer_with(&bridge_config, peer_context).await {
                        PeerCheck::Verified { listener_pid, .. } => {
                            WaitOutcome::Verified { listener_pid }
                        }
                        PeerCheck::Refused(occupied_reason, refusal_kind, detail) => {
                            WaitOutcome::Refused(occupied_reason, refusal_kind, detail)
                        }
                        PeerCheck::LostPort { listener_pid } => {
                            WaitOutcome::LostPort { listener_pid }
                        }
                        // The launch route never keeps: an unconfirmed peer is a refusal.
                        PeerCheck::Keep => {
                            WaitOutcome::Refused(PortOccupiedReason::Unconfirmed, None, None)
                        }
                    };
                }
                if start.elapsed() >= deadline {
                    break WaitOutcome::TimedOut;
                }
                tokio::time::sleep(WAIT_POLL_INTERVAL).await;
            };
            // The actor may already be gone, in which case nobody waits for the report.
            let _ = command_sender.send(Command::LaunchWaitFinished {
                generation,
                outcome: wait_outcome,
            });
        });
    }

    /// The wait for the launched editor ended: settle the state and answer the waiting callers.
    fn on_launch_wait_finished(&mut self, generation: u64, wait_outcome: WaitOutcome) {
        if generation != self.machine.launch_generation()
            || !matches!(
                self.machine.state(),
                EditorState::Starting | EditorState::Restarting
            )
        {
            return;
        }
        let result = match wait_outcome {
            WaitOutcome::Verified { listener_pid } => self
                .settle_peer(PeerCheck::Verified {
                    is_unverified: false,
                    listener_pid,
                })
                .map(|mut found| {
                    found.has_launched = true;
                    found
                }),
            WaitOutcome::Refused(occupied_reason, refusal_kind, detail) => {
                self.settle_peer(PeerCheck::Refused(occupied_reason, refusal_kind, detail))
            }
            WaitOutcome::LostPort { listener_pid } => {
                self.settle_peer(PeerCheck::LostPort { listener_pid })
            }
            WaitOutcome::TimedOut => {
                self.apply_if_allowed(StateEvent::LaunchWaitExpired);
                Err(LaunchError::new(
                    LaunchErrorKind::StartupTimeout,
                    "The editor did not answer within the startup timeout.",
                ))
            }
        };
        for waiter in self.waiting.drain(..) {
            answer(waiter, result.clone());
        }
    }

    // ----- restart --------------------------------------------------------------------

    /// Close the launched editor and start waiting for its port to free.
    async fn restart(&mut self, ensure_reply: EnsureReply) {
        if self.config.is_attach_only || self.machine.ownership() != Ownership::Owned {
            answer(
                ensure_reply,
                Err(LaunchError::new(
                    LaunchErrorKind::GuestMode,
                    "Only an editor this bridge launched can be restarted by it.",
                )),
            );
            return;
        }
        if self.limiter.try_record(Instant::now()) == RestartRecordOutcome::LimitReached {
            answer(
                ensure_reply,
                Err(LaunchError::new(
                    LaunchErrorKind::RestartRateLimited,
                    "At most three restarts are allowed per minute.",
                )),
            );
            return;
        }
        // The editors the launched process started are listed before it is closed: once it is
        // gone they could no longer be traced, so an unreadable listing means nothing is
        // closed (the process is then remembered by `discard_owned` and the launch refused).
        let can_close = match self
            .owned
            .as_ref()
            .map(|launched_process| launched_process.identity().clone())
        {
            Some(process_identity) => self.live_descendants_of(&process_identity).is_ok(),
            None => true,
        };
        if !can_close {
            log::warning(
                LOGGER,
                "Not closing the launched editor for a restart: the editors it started could not \
                 be listed.",
            );
        } else if self.close_owned_process() == CloseOutcome::Failed {
            answer(
                ensure_reply,
                Err(LaunchError::new(
                    LaunchErrorKind::Os,
                    "The running editor could not be closed.",
                )),
            );
            return;
        }
        // Whatever still runs is written to the survivors file before the handle is let go.
        let discard_outcome = self.discard_owned();
        if self
            .machine
            .apply_decided(StateEvent::RestartStarted)
            .is_err()
        {
            answer(ensure_reply, Err(Self::illegal_state()));
            return;
        }
        if discard_outcome == DiscardOutcome::SurvivorsRemain {
            // The replacement would be refused beside them; end the restart as a crash.
            self.apply_if_allowed(StateEvent::LaunchProcessExited);
            answer(ensure_reply, Err(LaunchError::new(
                LaunchErrorKind::PreviousLaunchStillRunning,
                "A process launched by this bridge for this project is still running, so no new \
                 editor was launched.",
            )));
            return;
        }
        self.waiting.push(ensure_reply);
        self.spawn_port_free_wait();
    }

    /// The error for a request the current state does not allow.
    fn illegal_state() -> LaunchError {
        LaunchError::new(
            LaunchErrorKind::Internal,
            "The editor lifecycle is in a state that does not allow this request.",
        )
    }

    /// Start the child task that waits for the port to free after a close for a restart.
    fn spawn_port_free_wait(&self) {
        let generation = self.machine.launch_generation();
        let command_sender = self.sender.clone();
        let editor_probe = EditorProbe::new(
            self.config.http_port,
            Duration::from_secs_f64(self.config.probe_tcp_timeout_seconds),
            Duration::from_secs_f64(self.config.probe_ping_timeout_seconds),
        );
        spawn_supervised(self.sender.clone(), async move {
            let start = Instant::now();
            while editor_probe.observe().await.is_port_listening
                && start.elapsed() < PORT_FREE_TIMEOUT
            {
                tokio::time::sleep(WAIT_POLL_INTERVAL).await;
            }
            // The actor may already be gone, in which case nobody waits for the report.
            let _ = command_sender.send(Command::PortFreed { generation });
        });
    }

    /// The port is free: launch the replacement editor.
    fn relaunch_after_port_freed(&mut self) {
        match self.begin_launch(true) {
            Ok(()) => self.spawn_launch_wait(),
            Err(error) => {
                // A restart that cannot launch leaves a crash behind, never a restart that
                // nothing will ever finish.
                if self.machine.state() == EditorState::Restarting {
                    self.apply_if_allowed(StateEvent::LaunchProcessExited);
                }
                for waiter in self.waiting.drain(..) {
                    answer(waiter, Err(error.clone()));
                }
            }
        }
    }

    // ----- monitoring -----------------------------------------------------------------

    /// The editor was closed on purpose. The process the bridge launched may still be
    /// closing, so it is kept (no second editor is launched beside it) and the lock is
    /// released only once nothing the bridge launched runs any more.
    fn on_intentional_shutdown(&mut self) {
        self.apply_if_allowed(StateEvent::Stopped);
        self.note.cancel();
        self.last_healthy_at = None;
        self.release_lock_unless_needed();
    }

    // ----- configuration reload -------------------------------------------------------

    /// Assess what a configuration reload has to do about the running editor.
    async fn prepare_reload(&mut self) -> ReloadPreparation {
        if let Some(kind) = reload_decline(&self.machine) {
            return ReloadPreparation::Declined(kind);
        }
        let reload_facts = ReloadFacts {
            is_self_restart_expected: self.note.is_expected(Instant::now()),
            is_peer_replacement_unverified: self.peers.generation()
                != self.verified_peer_generation,
            is_guest: self.config.is_attach_only,
            has_active_session: self.machine.state().is_active_session(),
            is_owned_alive: self.is_owned_alive(),
        };
        if let Some(reload_assessment) = assess_without_port(reload_facts) {
            if reload_assessment == ConfigReloadAssessment::GuestDetached {
                self.on_intentional_shutdown();
            }
            self.is_config_apply_pending = reload_assessment.should_proceed();
            return ReloadPreparation::Assessed(reload_assessment);
        }
        if reload_facts.is_owned_alive {
            return ReloadPreparation::NeedsEditorExit;
        }
        // A probe that cannot reach the port still reports it as listening.
        let observed = self.probe.observe().await;
        let reload_assessment = assess_with_port(observed.is_port_listening, self.machine.state());
        if reload_assessment == ConfigReloadAssessment::NothingToStop {
            self.on_intentional_shutdown();
        }
        self.is_config_apply_pending = reload_assessment.should_proceed();
        ReloadPreparation::Assessed(reload_assessment)
    }

    /// Settle the reload after the owned editor was asked to exit.
    fn finish_reload_exit(&mut self, is_refused: bool) -> ConfigReloadAssessment {
        if is_refused {
            return ConfigReloadAssessment::EditorRefused;
        }
        self.on_intentional_shutdown();
        self.is_config_apply_pending = true;
        ConfigReloadAssessment::EditorStopped
    }

    /// Take the reloaded configuration into use.
    fn on_reload_applied(&mut self, new_config: Config) {
        if self.lock_path_for(&new_config) != self.lock_file_path() {
            // The old project's lock goes as soon as nothing launched for it still runs.
            self.release_lock_unless_needed();
        }
        self.probe = EditorProbe::new(
            new_config.http_port,
            Duration::from_secs_f64(new_config.probe_tcp_timeout_seconds),
            Duration::from_secs_f64(new_config.probe_ping_timeout_seconds),
        );
        if self.config.editor_path != new_config.editor_path {
            // A different editor_path is a different launch script; the refusal recorded for
            // the previous one no longer applies. The new script is held before the old one
            // is let go.
            self.launch_refusal = None;
            let new_hold = hold_configured_launch_script(&self.launcher, &new_config.editor_path);
            let old_hold = std::mem::replace(&mut self.script_hold, new_hold);
            if let Some(mut old_hold) = old_hold {
                old_hold.close();
            }
        }
        self.config = new_config;
        self.is_config_apply_pending = false;
        // The reloaded configuration names the port again; guest mode looks it up anew.
        self.guest_port.store(NO_GUEST_PORT, Ordering::Relaxed);
    }

    /// The path of the project lock file for the project a configuration names.
    fn lock_path_for(&self, target_config: &Config) -> PathBuf {
        let directory = Path::new(&target_config.uproject_path)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        lock_path(&directory)
    }

    /// Write what the crash diagnostics found and dismiss the crash dialogs.
    fn log_crash_evidence(&mut self, reason: &str) {
        if let Some(message) = diagnostics_log_message(&self.project_dir()) {
            log::error(LOGGER, &message);
        }
        self.dismiss_crash_dialogs(reason);
    }

    /// Terminate the crash dialogs shown over the editor this bridge launched. Nothing is
    /// done for an editor that was started outside this bridge.
    fn dismiss_crash_dialogs(&mut self, reason: &str) {
        let patterns = editor_descendant_names(&self.config.editor_path);
        let launched = self
            .owned
            .as_ref()
            .map(|launched_process| launched_process.identity().clone());
        let sweep_target = SweepTarget {
            launched: launched.as_ref(),
            is_attached: self.machine.ownership() == Ownership::Attached,
            editor_patterns: &patterns,
        };
        self.sweeper.sweep(&self.processes, &sweep_target, reason);
    }

    /// One tick of the schedule: watch the launched process and the poll interval.
    async fn tick(&mut self) {
        if self.machine.state() == EditorState::Stopped {
            self.release_lock_unless_needed();
        }
        self.run_lock_release_watch(Instant::now());
        // The launched process exiting before it was verified ends the launch at once.
        if matches!(
            self.machine.state(),
            EditorState::Starting | EditorState::Restarting
        ) {
            // Every poll of a startup or restart wait looks for dialogs holding the editor.
            let reason = if self.machine.state() == EditorState::Starting {
                "waiting for the editor to start"
            } else {
                "waiting for the editor to restart"
            };
            self.dismiss_crash_dialogs(reason);
            if let Some(launched_process) = self.owned.as_mut() {
                if matches!(launched_process.try_exit_code(), Ok(Some(_))) {
                    self.apply_if_allowed(StateEvent::LaunchProcessExited);
                    self.log_crash_evidence("the launched editor exited");
                    self.owned = None;
                    let launch_error = LaunchError::new(
                        LaunchErrorKind::ProcessExited,
                        "The launched editor exited before it could be verified.",
                    );
                    for waiter in self.waiting.drain(..) {
                        answer(waiter, Err(launch_error.clone()));
                    }
                }
            }
            return;
        }
        // A crashed editor or an occupied port is polled too: a ping that is answered again
        // brings the state back once the peer's identity is confirmed.
        if !matches!(
            self.machine.state(),
            EditorState::Running
                | EditorState::Unresponsive
                | EditorState::Crashed
                | EditorState::PortOccupied
        ) || !self.successor_waiters.is_empty()
        {
            // While the successor is awaited the port being down is expected.
            return;
        }
        let now = Instant::now();
        if now < self.next_poll_at {
            return;
        }
        let limit = suppression_limit(
            Duration::from_secs(self.config.scenario_timeout_seconds),
            Duration::from_secs(self.config.inflight_suppression_max_seconds()),
        );
        if self.in_flight.is_suppressing(now, limit) {
            return;
        }
        if self.in_flight.take_lift_notice() == LiftNoticeState::Due {
            log::warning(
                LOGGER,
                &format!(
                    "A tool call has been in flight for more than {:.0}s; resuming health polling. \
                     The suppressed interval counts as neither healthy nor unresponsive.",
                    limit.as_secs_f64()
                ),
            );
        }
        self.poll_once(now).await;
    }

    /// Say what a poll concluded, in the words the earlier bridge used.
    fn log_poll_conclusion(
        &self,
        state_event: StateEvent,
        poll_observation: &PollObservation,
        now: Instant,
        reference: Option<Instant>,
    ) {
        let port = self.config.http_port;
        let message = match state_event {
            StateEvent::PingSilent => {
                let elapsed = reference
                    .map(|reference| now.saturating_duration_since(reference).as_secs_f64())
                    .unwrap_or(0.0);
                format!(
                    "The editor on port {port} has not answered a health ping for {elapsed:.0}s - \
                     state: UNRESPONSIVE. Not restarting and not launching: the port is still \
                     held, so the game thread is most likely busy with a long-running operation."
                )
            }
            StateEvent::PortDownCrashed if poll_observation.has_crash_marker => format!(
                "Nothing is listening on port {port} and a crash marker is present - state: \
                 CRASHED."
            ),
            StateEvent::PortDownCrashed => format!(
                "Nothing is listening on port {port}, but the editor this bridge launched is still \
                 running - state: CRASHED. The next request dismisses any crash dialog before \
                 deciding what to do."
            ),
            StateEvent::PortDownAwaitingSuccessor
                if poll_observation.is_attached && !poll_observation.is_self_restart_expected =>
            {
                format!(
                    "The externally started editor on port {port} is no longer listening and no \
                 self-restart of ours is pending - lock released unless something this bridge \
                 launched is still running. Leaving the decision to launch a replacement to the \
                 next explicit request rather than doing it here."
                )
            }
            StateEvent::PortDownAwaitingSuccessor => format!(
                "Nothing is listening on port {port}, but a self-restart this bridge requested is \
                 still expected to bind it - keeping the lock so a stranger cannot launch a second \
                 editor into the gap."
            ),
            StateEvent::PortDownGone => format!(
                "Editor is not reachable (nothing listening on port {port}) - marking as stopped."
            ),
            _ => return,
        };
        log::warning(LOGGER, &message);
    }

    /// Look at the editor once and apply what the poll concluded.
    async fn poll_once(&mut self, now: Instant) {
        let observed = self.probe.observe().await;
        log_unexpected_ping_status(self.config.http_port, &observed);
        let ownership = self.machine.ownership();
        let is_port_down = !observed.is_port_listening;
        let reference = health_reference_time(
            self.last_healthy_at,
            self.in_flight.suppression_expired_at(),
        );
        let threshold = Duration::from_secs(self.config.unresponsive_timeout_seconds);
        if observed.is_ping_ok && self.should_check_peer_identity() {
            self.recheck_peer_after_ping(now).await;
            self.schedule_next_poll(now);
            return;
        }
        if matches!(
            self.machine.state(),
            EditorState::Crashed | EditorState::PortOccupied
        ) {
            // These states react to an answered ping and to nothing else.
            self.schedule_next_poll(now);
            return;
        }
        let is_silent_within_grace = observed.is_port_listening
            && !observed.is_ping_ok
            && is_within_unresponsive_grace(now, reference, threshold);
        if is_silent_within_grace && self.machine.state() == EditorState::Running {
            // A running editor that is silent only briefly is not counted as silent yet, so
            // earlier silent polls do not add up across answered stretches.
            self.machine.reset_unresponsive_polls();
        }
        let poll_observation = PollObservation {
            is_port_listening: observed.is_port_listening,
            is_ping_ok: observed.is_ping_ok,
            has_crash_marker: is_port_down
                && ownership != Ownership::None
                && has_crash_marker(&self.project_dir()),
            is_self_restart_expected: self.note.is_expected(now),
            is_owned_process_alive: self.is_owned_alive(),
            has_no_ownership: ownership == Ownership::None,
            is_attached: ownership == Ownership::Attached,
            is_unresponsive: self.machine.state() == EditorState::Unresponsive,
            is_within_unresponsive_grace: is_within_unresponsive_grace(now, reference, threshold),
        };
        if let Some(state_event) = conclude_poll(poll_observation) {
            match self.machine.apply(state_event) {
                Ok(_) => {
                    if poll_observation.is_ping_ok {
                        self.last_healthy_at = Some(now);
                        self.in_flight.clear_suppression_expiry();
                    }
                    self.log_poll_conclusion(state_event, &poll_observation, now, reference);
                    match state_event {
                        StateEvent::PortDownCrashed => {
                            self.reset_version_check();
                            self.log_crash_evidence("the editor stopped accepting connections")
                        }
                        StateEvent::PortDownAwaitingSuccessor
                            if poll_observation.is_attached
                                && !poll_observation.is_self_restart_expected =>
                        {
                            // Nobody drives this project through this bridge any more, so the
                            // lock goes back unless something this bridge launched still runs.
                            self.release_lock_unless_needed();
                        }
                        StateEvent::PortDownGone => {
                            self.discard_owned();
                            self.reset_version_check();
                            self.release_lock_unless_needed();
                        }
                        _ => {}
                    }
                }
                Err(error) => {
                    log::warning(LOGGER, &format!("A poll result was not applied: {error}"))
                }
            }
        }
        self.schedule_next_poll(now);
    }

    /// Decide when the next poll is due.
    fn schedule_next_poll(&mut self, now: Instant) {
        let interval = poll_interval(
            Duration::from_secs(self.config.health_poll_interval_seconds),
            self.machine.consecutive_unresponsive_polls(),
        );
        self.next_poll_at = now + interval;
    }

    /// Whether a ping that was just answered must be followed by an identity check. An
    /// editor that was not answering may have been replaced by a process that answers; a
    /// running one is trusted while the process table still names the listener that was
    /// verified.
    fn should_check_peer_identity(&mut self) -> bool {
        match self.machine.state() {
            EditorState::Unresponsive | EditorState::Crashed | EditorState::PortOccupied => true,
            EditorState::Running => {
                let own_process_expected = self.peer_context(false).expected_pid.is_some();
                let port = self.config.http_port;
                let current = (self.listener_lookup)(port);
                if is_verified_listener_unchanged(
                    self.verified_listener_pid,
                    current,
                    own_process_expected,
                ) {
                    return false;
                }
                log::debug(
                    LOGGER,
                    &format!(
                        "The process table no longer confirms the listener on port {port} \
                            that was \
                         verified earlier; checking the peer's identity again."
                    ),
                );
                true
            }
            _ => false,
        }
    }

    /// Check the identity of the peer that answers the poll's ping and write what that means.
    async fn recheck_peer_after_ping(&mut self, now: Instant) {
        let previous = self.machine.state();
        let port = self.config.http_port;
        let peer_context = self.peer_context(false);
        let peer_check = verify_peer_with(&self.config, peer_context).await;
        self.settle_polled_peer(peer_check, previous, port, now);
    }

    /// Apply the result of the poll's identity check and say what it did.
    fn settle_polled_peer(
        &mut self,
        peer_check: PeerCheck,
        previous: EditorState,
        port: u16,
        now: Instant,
    ) {
        let name = previous.name();
        match peer_check {
            PeerCheck::Verified { .. } => {
                // The process now answering may not be the one whose version was checked.
                self.reset_version_check();
                // The state and the log line below carry the verdict; the result is not needed.
                let _ = self.settle_peer(peer_check);
                self.last_healthy_at = Some(now);
                self.in_flight.clear_suppression_expiry();
                if previous == EditorState::Running {
                    log::info(
                        LOGGER,
                        &format!(
                            "The process listening on port {port} changed and was \
                                confirmed as \
                             this project's editor - staying RUNNING."
                        ),
                    );
                } else {
                    log::info(
                        LOGGER,
                        &format!("The editor on port {port} responded again - state: RUNNING."),
                    );
                }
            }
            PeerCheck::Keep => {
                // The transport answers but the command layer does not: the busy-editor
                // case, not a stranger on the port. The poll writes nothing for it, whatever
                // the state is; the next poll looks again.
                log::warning(
                    LOGGER,
                    &format!(
                        "The editor on port {port} answers the ping but not the identity \
                         handshake; leaving the state as {name}."
                    ),
                );
            }
            PeerCheck::Refused(occupied_reason, ..) => {
                // The state and the log line below carry the verdict; the result is not needed.
                let _ = self.settle_peer(peer_check);
                let what = if occupied_reason == PortOccupiedReason::Unconfirmed {
                    "could not be confirmed as this project's editor"
                } else {
                    "is not this project's editor"
                };
                log::error(
                    LOGGER,
                    &format!(
                        "The process now answering on port {port} {what} - state: \
                            PORT_OCCUPIED. \
                         No editor will be launched while the port is held."
                    ),
                );
            }
            PeerCheck::LostPort { .. } => {
                // The state and the log line below carry the verdict; the result is not needed.
                let _ = self.settle_peer(peer_check);
                log::error(
                    LOGGER,
                    &format!(
                        "The process now answering on port {port} is not the editor this \
                            bridge \
                         launched - state: PORT_OCCUPIED. No editor will be launched while the \
                         port is held."
                    ),
                );
            }
        }
    }
}

/// Look up the listeners of a port on the loopback address.
fn platform_listener_snapshot(port: u16) -> ListenerSnapshot {
    match PlatformPortOwner.listening_process_ids(Ipv4Addr::LOCALHOST, port) {
        Ok(mut pids) => {
            pids.sort_unstable();
            pids.dedup();
            ListenerSnapshot {
                is_lookup_successful: true,
                sole_listener: (pids.len() == 1).then(|| pids[0]),
            }
        }
        Err(_) => ListenerSnapshot {
            is_lookup_successful: false,
            sole_listener: None,
        },
    }
}

/// Result of forcibly ending the editor process the bridge launched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseOutcome {
    /// The process is gone, or none was held.
    Closed,

    /// The process could not be ended or did not go away in time.
    Failed,
}

/// Result of forgetting the editor process the bridge launched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscardOutcome {
    /// Nothing the bridge launched still runs; the lock was released.
    NothingSurvives,

    /// Something still runs, or the descendants could not be listed; the lock is kept.
    SurvivorsRemain,
}

/// Result of consuming the self-restart note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
enum SelfRestartNoteState {
    /// The note was still valid when it was consumed.
    Valid,

    /// The note had expired or was never set.
    Stale,
}

/// Result of trying to start waiting for the editor's successor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
enum SuccessorWaitOutcome {
    /// The wait was started.
    Started,

    /// The wait was not started; the ordinary port-down handling applies.
    NotStarted,
}

/// Result of trying to release the project lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockReleaseOutcome {
    /// The lock was released by this call.
    Released,

    /// No lock was released: none was held, or something the bridge launched may still run.
    NotReleased,
}

/// Result of checking who answers on the port.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PeerCheck {
    /// The peer is this project's editor. `is_unverified` is set when it was accepted without
    /// reporting its project.
    Verified {
        /// Whether the peer was accepted without reporting its project.
        is_unverified: bool,

        /// The sole listener of the port after the check, when the process table named one.
        listener_pid: Option<u32>,
    },

    /// The handshake failed with an editor that is already known: leave the state alone.
    Keep,

    /// The peer is refused; the last field says why when the check found out.
    Refused(PortOccupiedReason, Option<RefusalKind>, Option<String>),

    /// Another process holds the port of the editor the bridge launched.
    LostPort {
        /// The sole listener of the port, when the process table named one.
        listener_pid: Option<u32>,
    },
}

/// What the identity check knows about the bridge's own process and the way it got here.
#[derive(Debug, Clone, Copy)]
struct PeerContext {
    /// Process id of the live process the bridge launched, when there is one.
    expected_pid: Option<u32>,

    /// The check settles a launch that has not been verified yet.
    is_launch_route: bool,

    /// The bridge has no editor recorded.
    has_no_ownership: bool,
}

/// Report a ping that was answered with an unexpected status code.
fn log_unexpected_ping_status(port: u16, observed: &crate::http::probe::TransportProbeResult) {
    let Some(status) = observed.ping_status_code else {
        return;
    };
    if observed.is_ping_ok {
        return;
    }
    if REJECTED_PING_STATUS_RANGE.contains(&status) {
        log::error(
            LOGGER,
            &format!(
                "Health ping to port {port} was rejected with HTTP {status} - the request never \
                 reached the command layer. Check the transport and authorisation settings."
            ),
        );
    } else {
        log::warning(
            LOGGER,
            &format!("Health ping to port {port} answered with HTTP {status}."),
        );
    }
}

/// Say how the process on the port failed the instance proof, for the refusal that is shown
/// to the caller. `secret_path` is the file the proof was checked against.
fn describe_instance_proof_mismatch(
    proof_error: &InstanceProofError,
    secret_path: &Path,
) -> String {
    let kind = match proof_error.failure {
        InstanceProofFailure::PortMismatch => "port mismatch",
        _ => "signature mismatch",
    };
    format!(
        "the process answering on this port failed this project's instance proof with a \
            {kind}, \
         checked against the secret file '{}' last written {}. {STALE_SECRET_HINT}",
        secret_path.display(),
        describe_utc_time(proof_error.secret_mtime),
    )
}

/// Decide whether the peer on the port is this project's editor.
///
/// While the bridge holds a live process of its own, the listener is attributed first: a
/// foreign listener means the launched editor lost the port. Then the instance proof is
/// asked; when it cannot decide, the HealthCheck's project path is compared with the
/// configured one. The listener is looked up again after the handshake so that a peer
/// swapped in between is not accepted.
async fn verify_peer_with(bridge_config: &Config, peer_context: PeerContext) -> PeerCheck {
    let port = bridge_config.http_port;
    let owner = PlatformPortOwner;
    let processes = PlatformProcesses;
    let mut is_own_listener = false;
    let mut first_listener = None;
    if let Some(expected_pid) = peer_context.expected_pid {
        let finding =
            classify_own_listener_with_recheck(&owner, &processes, port, expected_pid).await;
        match finding.verdict {
            OwnListenerVerdict::NotOurs => {
                return PeerCheck::LostPort {
                    listener_pid: finding.sole_listener,
                };
            }
            OwnListenerVerdict::Unknown if !bridge_config.is_unverified_port_owner_allowed => {
                return PeerCheck::Refused(PortOccupiedReason::Unconfirmed, None, None);
            }
            OwnListenerVerdict::Ours => {
                is_own_listener = true;
                first_listener = finding.sole_listener;
            }
            _ => {}
        }
    }

    let project_dir = Path::new(&bridge_config.uproject_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let timeout = Duration::from_secs(bridge_config.handshake_timeout_seconds);
    let mut is_proof_mismatch = false;
    let mut mismatch_detail = None;
    let identity_outcome = match verify_instance(port, &project_dir, EXPECTED_MODE, timeout).await {
        Ok(_) => IdentityOutcome::Match,
        Err(error) if error.failure.is_explicit_mismatch() => {
            log::warning(
                LOGGER,
                &format!(
                    "The process on port {port} failed this project's instance proof ({}: \
                        {}); \
                     secret file '{}', last written {}. {STALE_SECRET_HINT}.",
                    error.failure.name(),
                    describe_untrusted_text(&error.reason),
                    instance_secret_path(&project_dir, port).display(),
                    describe_utc_time(error.secret_mtime),
                ),
            );
            is_proof_mismatch = true;
            mismatch_detail = Some(describe_instance_proof_mismatch(
                &error,
                &instance_secret_path(&project_dir, port),
            ));
            IdentityOutcome::Mismatch
        }
        Err(_) => health_check_outcome(bridge_config, timeout).await,
    };

    let listener_after = find_sole_listener(&owner, port);
    if first_listener.is_some() && listener_after != first_listener {
        return PeerCheck::Refused(PortOccupiedReason::Unconfirmed, None, None);
    }

    let judge_facts = JudgeFacts {
        is_own_process_expected: peer_context.expected_pid.is_some(),
        is_own_listener,
        is_launch_route: peer_context.is_launch_route,
        has_no_ownership: peer_context.has_no_ownership,
        is_proof_mismatch,
        is_unverified_attach_allowed: bridge_config.is_unverified_attach_allowed,
        // A foreign listener returned above, so none took a launched editor's port here.
        has_listener_taken_launched_port: false,
    };
    match judge(identity_outcome, judge_facts) {
        Decision::Adopt {
            is_unverified_accepted,
        } => PeerCheck::Verified {
            is_unverified: is_unverified_accepted,
            listener_pid: listener_after,
        },
        Decision::Keep => PeerCheck::Keep,
        Decision::Refuse { reason, kind } => PeerCheck::Refused(reason, kind, mismatch_detail),
    }
}

/// Attribute the listener on the port to the bridge's own process. A listener that looks
/// foreign is looked at once more, because a moving process tree can look foreign for an
/// instant.
async fn classify_own_listener_with_recheck<O: PortOwnerBackend, Q: ProcessQuery>(
    owner: &O,
    processes: &Q,
    port: u16,
    expected_process_id: u32,
) -> ListenerFinding {
    let finding = classify_own_listener(owner, processes, port, expected_process_id);
    if finding.verdict != OwnListenerVerdict::NotOurs {
        return finding;
    }
    tokio::time::sleep(LISTENER_RECHECK_DELAY).await;
    classify_own_listener(owner, processes, port, expected_process_id)
}

/// Ask the peer which project it has open and compare that with the configured one.
async fn health_check_outcome(bridge_config: &Config, timeout: Duration) -> IdentityOutcome {
    let http_client = HttpClient::new(bridge_config.http_port, HEALTH_CHECK_CLIENT_NAME);
    let Ok(result) = http_client
        .health_check_result(Credentials::Anonymous, timeout)
        .await
    else {
        return IdentityOutcome::Unreachable;
    };
    let reported = result
        .get(HEALTH_CHECK_PROJECT_FILE_PATH_KEY)
        .and_then(serde_json::Value::as_str);
    let configured = ConfiguredProjectPath::from_config_value(&bridge_config.uproject_path);
    outcome_from_reported_path(
        reported,
        &configured,
        !bridge_config.uproject_path.is_empty(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::fs::File;
    use std::path::Path;
    use std::rc::Rc;

    use crate::config::load::load_config;
    use crate::platform::{EditorLaunchRequest, LaunchRefusal, LaunchRefusalKind, PlatformError};

    // ----- fakes ----------------------------------------------------------------------

    /// What the fake operating system knows. A kill only signals: the process is seen as
    /// ended after `wait_timeout`, which is how a real kill behaves.
    #[derive(Default)]
    struct World {
        /// Process ids that are running.
        alive: HashSet<u32>,

        /// Process ids that have been waited for and are gone.
        exited: HashSet<u32>,

        /// Process ids that were signalled and exit at the next wait.
        pending_exit: HashSet<u32>,

        /// A killed process never goes away.
        is_stubborn: bool,

        /// Whether a kill request fails with an operating system error.
        should_fail_kill: bool,

        /// Process ids a kill request was accepted for.
        kills: Vec<u32>,

        /// Process ids reported as descendants of the launched editor.
        descendants: Vec<u32>,

        /// Whether the descendant search fails as undecidable.
        should_fail_descendants: bool,

        /// The process id the next launch receives.
        next_pid: u32,

        /// Whether the editor path counts as a launch script.
        is_launch_script: bool,

        /// The scripts the bridge holds open, by file name.
        held_scripts: Vec<String>,
    }

    /// The fake operating system shared between the fakes of one test.
    type Shared = Rc<RefCell<World>>;

    /// Builds the identity the fakes report for a process id.
    fn make_identity(process_id: u32) -> ProcessIdentity {
        ProcessIdentity {
            process_id,
            creation_time: 1000 + u64::from(process_id),
            executable_name: "unrealeditor.exe".to_owned(),
        }
    }

    /// A process table backed by the shared fake world.
    struct FakeProcesses(Shared);

    impl ProcessQuery for FakeProcesses {
        fn identity(&self, process_id: u32) -> Result<Option<ProcessIdentity>, PlatformError> {
            Ok(Some(make_identity(process_id)))
        }

        fn is_alive(&self, process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(self.0.borrow().alive.contains(&process_identity.process_id))
        }

        fn is_descendant(&self, _pid: u32, _ancestor_pid: u32) -> Result<bool, PlatformError> {
            Ok(false)
        }

        fn find_live_descendants(
            &self,
            _query: &DescendantQuery<'_>,
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            let world = self.0.borrow();
            if world.should_fail_descendants {
                return Err(PlatformError::Undecidable("test"));
            }
            Ok(world
                .descendants
                .iter()
                .filter(|pid| world.alive.contains(pid))
                .map(|pid| make_identity(*pid))
                .collect())
        }

        fn find_live_processes(
            &self,
            _name_patterns: &[String],
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            Ok(Vec::new())
        }

        fn read_command_line(
            &self,
            _identity: &ProcessIdentity,
        ) -> Result<Option<String>, PlatformError> {
            Ok(None)
        }

        fn terminate(&self, _identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(false)
        }
    }

    /// A launched process whose lifetime is decided by the shared fake world.
    struct FakeProcess {
        /// The identity reported for this process.
        identity: ProcessIdentity,

        /// The fake world the process lives in.
        world: Shared,
    }

    impl LaunchedProcess for FakeProcess {
        fn identity(&self) -> &ProcessIdentity {
            &self.identity
        }

        fn try_exit_code(&mut self) -> Result<Option<u32>, PlatformError> {
            Ok(self
                .world
                .borrow()
                .exited
                .contains(&self.identity.process_id)
                .then_some(0))
        }

        fn kill(&mut self) -> Result<(), PlatformError> {
            let mut world = self.world.borrow_mut();
            if world.exited.contains(&self.identity.process_id) {
                return Ok(());
            }
            if world.should_fail_kill {
                return Err(PlatformError::Os(5));
            }
            world.kills.push(self.identity.process_id);
            if !world.is_stubborn {
                world.pending_exit.insert(self.identity.process_id);
            }
            Ok(())
        }

        fn wait_timeout(&mut self, _timeout: Duration) -> Result<Option<u32>, PlatformError> {
            let mut world = self.world.borrow_mut();
            let pid = self.identity.process_id;
            if world.pending_exit.remove(&pid) {
                world.exited.insert(pid);
                world.alive.remove(&pid);
            }
            Ok(world.exited.contains(&pid).then_some(0))
        }
    }

    /// A hold on a launch script, listed in the shared world until it is closed.
    struct FakeHold {
        /// The file name of the held script.
        name: String,

        /// The fake world the hold is listed in.
        world: Shared,
    }

    impl LaunchScriptHold for FakeHold {
        fn close(&mut self) {
            let mut world = self.world.borrow_mut();
            world.held_scripts.retain(|held| held != &self.name);
        }
    }

    /// A launcher that starts fake processes in the shared world.
    struct FakeLauncher(Shared);

    impl ProcessLauncher for FakeLauncher {
        type Process = FakeProcess;
        type ScriptHold = FakeHold;

        fn should_hold_launch_script(&self, _configured: &str, _resolved: &Path) -> bool {
            self.0.borrow().is_launch_script
        }

        fn hold_launch_script(&self, editor_path: &Path) -> Result<FakeHold, LaunchRefusal> {
            let name = editor_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            self.0.borrow_mut().held_scripts.push(name.clone());
            Ok(FakeHold {
                name,
                world: Rc::clone(&self.0),
            })
        }

        fn launch_editor(
            &self,
            _request: &EditorLaunchRequest,
            script_hold: Option<&FakeHold>,
        ) -> Result<FakeProcess, LaunchRefusal> {
            let mut world = self.0.borrow_mut();
            if world.is_launch_script && script_hold.is_none() {
                return Err(LaunchRefusal {
                    kind: LaunchRefusalKind::ScriptUnheld,
                    message: "the script is not held".to_owned(),
                });
            }
            let pid = world.next_pid;
            world.next_pid += 1;
            world.alive.insert(pid);
            Ok(FakeProcess {
                identity: make_identity(pid),
                world: Rc::clone(&self.0),
            })
        }
    }

    /// A lock that is always granted, on a real file so that the record can be written.
    struct FakeLock {
        /// The file the lock record is written to.
        file: File,
    }

    impl FileLock for FakeLock {
        fn try_acquire(lock_file_path: &Path) -> Result<Option<Self>, PlatformError> {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(lock_file_path)?;
            Ok(Some(Self { file }))
        }

        fn file(&mut self) -> &mut File {
            &mut self.file
        }
    }

    /// The actor under test, wired to the fakes.
    type TestActor = LifecycleActor<FakeProcesses, FakeLauncher, FakeLock>;

    /// A scratch project directory that is removed when the test ends.
    struct TempProject {
        /// The scratch directory that holds the project.
        root: PathBuf,
    }

    impl TempProject {
        /// Creates a fresh scratch project directory named after the test.
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("uaip_actor_{}_{}", name, std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("Proj")).unwrap();
            Self { root }
        }

        /// The path of the project file inside the scratch directory.
        fn uproject(&self) -> String {
            self.root
                .join("Proj")
                .join("Proj.uproject")
                .to_string_lossy()
                .into_owned()
        }
    }

    impl Drop for TempProject {
        /// Removes the scratch directory.
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Builds a configuration that points at the scratch project.
    fn test_config(temp_project: &TempProject) -> Config {
        let mut bridge_config = load_config(Path::new("no-such-config-file.json"), &|_: &str| None)
            .unwrap()
            .config;
        bridge_config.uproject_path = temp_project.uproject();
        bridge_config.editor_path = "UnrealEditor.exe".to_owned();
        bridge_config
    }

    /// Creates an empty fake world whose process ids start at 4000.
    fn new_world() -> Shared {
        Rc::new(RefCell::new(World {
            next_pid: 4000,
            ..World::default()
        }))
    }

    /// Creates an actor that has not launched anything yet.
    fn new_actor(world: &Shared, temp_project: &TempProject) -> TestActor {
        let (test_actor, _handle) = LifecycleActor::with_platform(
            test_config(temp_project),
            FakeProcesses(Rc::clone(world)),
            FakeLauncher(Rc::clone(world)),
        );
        test_actor
    }

    /// An actor that launched an editor and verified it.
    fn running_actor(world: &Shared, temp_project: &TempProject) -> TestActor {
        let mut test_actor = new_actor(world, temp_project);
        test_actor.begin_launch(false).unwrap();
        test_actor
            .machine
            .apply_decided(StateEvent::PeerVerified)
            .unwrap();
        test_actor
    }

    /// The process id of the editor the actor launched.
    fn owned_pid(test_actor: &TestActor) -> u32 {
        test_actor.owned.as_ref().unwrap().identity().process_id
    }

    /// The recorded survivors as kind and process id pairs.
    fn survivor_entries(test_actor: &TestActor) -> Vec<(&'static str, u32)> {
        match read_survivors(&survivors_path(&test_actor.lock_file_path())) {
            SurvivorFileState::Valid(file) => file
                .records
                .iter()
                .map(|record| (record.kind.as_str(), record.process_id))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Writes a survivors file next to the actor's lock file.
    fn write_survivors(test_actor: &TestActor, records: &[SurvivorRecord]) {
        let path = survivors_path(&test_actor.lock_file_path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let _ = write_atomically(&path, &test_actor.config.uproject_path, records);
    }

    /// A current-thread runtime for driving async actor calls.
    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    // ----- closing and discarding the launched process --------------------------------

    #[test]
    fn a_kill_alone_is_not_seen_as_an_exit_until_the_process_is_waited_for() {
        let world = new_world();
        let temp_project = TempProject::new("kill_race");
        let mut test_actor = running_actor(&world, &temp_project);
        let pid = owned_pid(&test_actor);

        test_actor.owned.as_mut().unwrap().kill().unwrap();
        // The signal has been sent but the exit is not observable yet.
        assert!(test_actor.is_owned_alive());
        assert_eq!(test_actor.discard_owned(), DiscardOutcome::SurvivorsRemain);
        assert_eq!(survivor_entries(&test_actor), vec![("LAUNCHED", pid)]);
    }

    #[test]
    fn closing_the_process_before_discarding_it_leaves_no_survivor() {
        let world = new_world();
        let temp_project = TempProject::new("close_then_discard");
        let mut test_actor = running_actor(&world, &temp_project);
        let pid = owned_pid(&test_actor);

        assert_eq!(test_actor.close_owned_process(), CloseOutcome::Closed);
        assert_eq!(world.borrow().kills, vec![pid]);
        assert_eq!(test_actor.discard_owned(), DiscardOutcome::NothingSurvives);
        assert!(survivor_entries(&test_actor).is_empty());
        assert!(test_actor.lock.is_none());
        assert!(test_actor.owned.is_none());
    }

    #[test]
    fn a_process_that_does_not_go_away_is_reported_and_stays_recorded() {
        let world = new_world();
        world.borrow_mut().is_stubborn = true;
        let temp_project = TempProject::new("stubborn");
        let mut test_actor = running_actor(&world, &temp_project);
        let pid = owned_pid(&test_actor);

        assert_eq!(test_actor.close_owned_process(), CloseOutcome::Failed);
        assert_eq!(test_actor.discard_owned(), DiscardOutcome::SurvivorsRemain);
        assert_eq!(survivor_entries(&test_actor), vec![("LAUNCHED", pid)]);
        assert!(test_actor.lock.is_some());
    }

    #[test]
    fn a_failing_kill_is_reported() {
        let world = new_world();
        let temp_project = TempProject::new("kill_error");
        let mut test_actor = running_actor(&world, &temp_project);
        world.borrow_mut().should_fail_kill = true;
        assert_eq!(test_actor.close_owned_process(), CloseOutcome::Failed);
    }

    #[test]
    fn an_unlistable_descendant_set_counts_as_a_survivor() {
        let world = new_world();
        let temp_project = TempProject::new("undecidable");
        let mut test_actor = running_actor(&world, &temp_project);
        assert_eq!(test_actor.close_owned_process(), CloseOutcome::Closed);
        world.borrow_mut().should_fail_descendants = true;
        assert_eq!(test_actor.discard_owned(), DiscardOutcome::SurvivorsRemain);
        assert!(test_actor.lock.is_some());
    }

    #[test]
    fn a_descendant_that_outlives_its_parent_is_recorded_and_keeps_the_lock() {
        let world = new_world();
        let temp_project = TempProject::new("descendant");
        let mut test_actor = running_actor(&world, &temp_project);
        {
            let mut world = world.borrow_mut();
            world.descendants.push(5000);
            world.alive.insert(5000);
        }
        assert_eq!(test_actor.close_owned_process(), CloseOutcome::Closed);
        assert_eq!(test_actor.discard_owned(), DiscardOutcome::SurvivorsRemain);
        assert_eq!(
            survivor_entries(&test_actor),
            vec![("EDITOR_DESCENDANT", 5000)]
        );
        assert!(test_actor.lock.is_some());
    }

    // ----- restart --------------------------------------------------------------------

    #[test]
    fn a_restart_closes_the_editor_waits_for_it_and_lets_go_of_the_handle() {
        let world = new_world();
        let temp_project = TempProject::new("restart_ok");
        let mut test_actor = running_actor(&world, &temp_project);
        let pid = owned_pid(&test_actor);
        let generation = test_actor.machine.launch_generation();

        let (reply_sender, mut reply_receiver) = oneshot::channel();
        runtime().block_on(test_actor.restart(reply_sender));

        assert_eq!(world.borrow().kills, vec![pid]);
        assert!(test_actor.owned.is_none());
        assert_eq!(test_actor.machine.state(), EditorState::Restarting);
        assert!(test_actor.machine.launch_generation() >= generation);
        assert!(survivor_entries(&test_actor).is_empty());
        assert!(test_actor.lock.is_none());
        // The caller is still waiting for the replacement.
        assert_eq!(test_actor.waiting.len(), 1);
        assert!(reply_receiver.try_recv().is_err());
    }

    #[test]
    fn a_cancelled_restart_wait_leaves_the_state_it_found() {
        let world = new_world();
        // Each actor needs its own project: a second launch in the same project is refused
        // while the first actor's editor still runs.
        let cancelled_project = TempProject::new("restart_cancelled");
        let kept_project = TempProject::new("restart_kept");
        let mut cancelled = running_actor(&world, &cancelled_project);
        let mut kept = running_actor(&world, &kept_project);

        // The caller of the first restart gives up before the replacement is ready.
        let (cancelled_sender, cancelled_receiver) = oneshot::channel();
        drop(cancelled_receiver);
        runtime().block_on(cancelled.restart(cancelled_sender));
        let (kept_sender, mut kept_receiver) = oneshot::channel();
        runtime().block_on(kept.restart(kept_sender));
        let generation = cancelled.machine.launch_generation();
        cancelled.on_launch_wait_finished(generation, WaitOutcome::TimedOut);
        kept.on_launch_wait_finished(generation, WaitOutcome::TimedOut);

        assert!(cancelled.waiting.is_empty());
        assert_ne!(cancelled.machine.state(), EditorState::Restarting);
        assert_eq!(cancelled.machine.state(), kept.machine.state());
        assert_eq!(
            cancelled.machine.launch_generation(),
            kept.machine.launch_generation()
        );
        assert!(kept_receiver.try_recv().unwrap().is_err());
    }

    #[test]
    fn a_restart_beside_a_surviving_descendant_ends_as_a_crash_with_a_refusal() {
        let world = new_world();
        let temp_project = TempProject::new("restart_descendant");
        let mut test_actor = running_actor(&world, &temp_project);
        {
            let mut world = world.borrow_mut();
            world.descendants.push(5000);
            world.alive.insert(5000);
        }

        let (reply_sender, mut reply_receiver) = oneshot::channel();
        runtime().block_on(test_actor.restart(reply_sender));

        let launch_error = reply_receiver.try_recv().unwrap().unwrap_err();
        assert_eq!(
            launch_error.kind,
            LaunchErrorKind::PreviousLaunchStillRunning
        );
        assert_eq!(test_actor.machine.state(), EditorState::Crashed);
        assert!(test_actor.owned.is_none());
        assert_eq!(
            survivor_entries(&test_actor),
            vec![("EDITOR_DESCENDANT", 5000)]
        );
        assert!(test_actor.lock.is_some());
        assert!(test_actor.waiting.is_empty());
    }

    #[test]
    fn a_restart_does_not_close_an_editor_whose_descendants_cannot_be_listed() {
        let world = new_world();
        let temp_project = TempProject::new("restart_unlistable");
        let mut test_actor = running_actor(&world, &temp_project);
        let pid = owned_pid(&test_actor);
        world.borrow_mut().should_fail_descendants = true;

        let (reply_sender, mut reply_receiver) = oneshot::channel();
        runtime().block_on(test_actor.restart(reply_sender));

        assert!(world.borrow().kills.is_empty());
        let launch_error = reply_receiver.try_recv().unwrap().unwrap_err();
        assert_eq!(
            launch_error.kind,
            LaunchErrorKind::PreviousLaunchStillRunning
        );
        assert_eq!(survivor_entries(&test_actor), vec![("LAUNCHED", pid)]);
        assert_eq!(test_actor.machine.state(), EditorState::Crashed);
    }

    #[test]
    fn a_restart_reports_an_editor_that_cannot_be_closed_and_changes_nothing() {
        let world = new_world();
        world.borrow_mut().is_stubborn = true;
        let temp_project = TempProject::new("restart_stubborn");
        let mut test_actor = running_actor(&world, &temp_project);

        let (reply_sender, mut reply_receiver) = oneshot::channel();
        runtime().block_on(test_actor.restart(reply_sender));

        let launch_error = reply_receiver.try_recv().unwrap().unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::Os);
        assert!(test_actor.owned.is_some());
        assert_eq!(test_actor.machine.state(), EditorState::Running);
    }

    #[test]
    fn only_an_editor_the_bridge_launched_can_be_restarted() {
        let world = new_world();
        let temp_project = TempProject::new("restart_not_owned");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor
            .machine
            .apply_decided(StateEvent::PeerVerified)
            .unwrap();

        let (reply_sender, mut reply_receiver) = oneshot::channel();
        runtime().block_on(test_actor.restart(reply_sender));

        let launch_error = reply_receiver.try_recv().unwrap().unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::GuestMode);
        assert_eq!(test_actor.machine.state(), EditorState::Running);
    }

    #[test]
    fn a_restart_that_cannot_launch_leaves_a_crash_and_answers_the_waiters() {
        let world = new_world();
        let temp_project = TempProject::new("restart_relaunch_refused");
        let mut test_actor = running_actor(&world, &temp_project);
        // The old process still runs, so the replacement is refused.
        test_actor
            .machine
            .apply_decided(StateEvent::RestartStarted)
            .unwrap();
        let (reply_sender, mut reply_receiver) = oneshot::channel();
        test_actor.waiting.push(reply_sender);

        test_actor.relaunch_after_port_freed();

        let launch_error = reply_receiver.try_recv().unwrap().unwrap_err();
        assert_eq!(
            launch_error.kind,
            LaunchErrorKind::PreviousLaunchStillRunning
        );
        assert_eq!(test_actor.machine.state(), EditorState::Crashed);
    }

    // ----- survivors of an earlier bridge ---------------------------------------------

    #[test]
    fn a_live_process_from_an_earlier_bridge_refuses_the_launch() {
        let world = new_world();
        let temp_project = TempProject::new("survivor_live");
        let test_actor = new_actor(&world, &temp_project);
        world.borrow_mut().alive.insert(7000);
        write_survivors(
            &test_actor,
            &[SurvivorRecord::launched(make_identity(7000))],
        );

        let launch_error = test_actor.check_survivors().unwrap_err();
        assert_eq!(
            launch_error.kind,
            LaunchErrorKind::PreviousLaunchStillRunning
        );
    }

    #[test]
    fn a_process_that_has_exited_does_not_refuse_the_launch() {
        let world = new_world();
        let temp_project = TempProject::new("survivor_dead");
        let test_actor = new_actor(&world, &temp_project);
        write_survivors(
            &test_actor,
            &[SurvivorRecord::launched(make_identity(7000))],
        );
        assert!(test_actor.check_survivors().is_ok());
    }

    #[test]
    fn a_missing_survivors_file_does_not_refuse_the_launch() {
        let world = new_world();
        let temp_project = TempProject::new("survivor_missing");
        let test_actor = new_actor(&world, &temp_project);
        assert!(test_actor.check_survivors().is_ok());
    }

    #[test]
    fn a_begun_launch_announces_itself_and_records_the_process() {
        let world = new_world();
        let temp_project = TempProject::new("launch_records");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.begin_launch(false).unwrap();
        let pid = owned_pid(&test_actor);
        assert_eq!(survivor_entries(&test_actor), vec![("LAUNCHED", pid)]);
        assert_eq!(test_actor.machine.state(), EditorState::Starting);
        assert!(test_actor.machine.is_launch_unverified());
    }

    #[test]
    fn a_second_launch_is_refused_while_the_first_process_runs() {
        let world = new_world();
        let temp_project = TempProject::new("launch_twice");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.begin_launch(false).unwrap();
        let launch_error = test_actor.begin_launch(false).unwrap_err();
        assert_eq!(
            launch_error.kind,
            LaunchErrorKind::PreviousLaunchStillRunning
        );
    }

    #[test]
    fn a_guest_never_launches() {
        let world = new_world();
        let temp_project = TempProject::new("guest_launch");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.config.is_attach_only = true;
        let launch_error = test_actor.begin_launch(false).unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::GuestMode);
        assert!(test_actor.owned.is_none());
    }

    // ----- guest-mode port discovery --------------------------------------------------

    /// A guest actor whose configured port is `configured_port`, with its handle.
    fn guest_actor(
        world: &Shared,
        temp_project: &TempProject,
        configured_port: u16,
    ) -> (TestActor, LifecycleHandle) {
        let mut bridge_config = test_config(temp_project);
        bridge_config.is_attach_only = true;
        bridge_config.http_port = configured_port;
        bridge_config.configured_http_port = configured_port;
        LifecycleActor::with_platform(
            bridge_config,
            FakeProcesses(Rc::clone(world)),
            FakeLauncher(Rc::clone(world)),
        )
    }

    /// Write an endpoint descriptor of the actor's project that names `port`.
    fn write_descriptor(test_actor: &TestActor, port: u16) {
        let path = test_actor.config.endpoint_descriptor_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let descriptor = serde_json::json!({
            "Mode": "MCPOnly",
            "ProjectFilePath": test_actor.config.uproject_path,
            "Port": port,
        });
        std::fs::write(path, descriptor.to_string()).unwrap();
    }

    /// A port that nothing listens on.
    fn unused_port() -> u16 {
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        tcp_listener.local_addr().unwrap().port()
    }

    #[test]
    fn a_guest_takes_the_descriptor_port_when_it_accepts_a_connection() {
        let world = new_world();
        let temp_project = TempProject::new("guest_port_listening");
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let descriptor_port = tcp_listener.local_addr().unwrap().port();
        let configured_port = unused_port();
        let (mut test_actor, lifecycle_handle) =
            guest_actor(&world, &temp_project, configured_port);
        write_descriptor(&test_actor, descriptor_port);

        runtime().block_on(test_actor.resolve_guest_port());

        assert_eq!(test_actor.config.http_port, descriptor_port);
        assert_eq!(test_actor.config.configured_http_port, configured_port);
        assert_eq!(lifecycle_handle.guest_port(), Some(descriptor_port));
    }

    #[test]
    fn a_guest_falls_back_to_the_configured_port_when_the_descriptor_port_is_silent() {
        let world = new_world();
        let temp_project = TempProject::new("guest_port_fallback");
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let configured_port = tcp_listener.local_addr().unwrap().port();
        let (mut test_actor, lifecycle_handle) =
            guest_actor(&world, &temp_project, configured_port);
        write_descriptor(&test_actor, unused_port());

        runtime().block_on(test_actor.resolve_guest_port());

        assert_eq!(test_actor.config.http_port, configured_port);
        assert_eq!(lifecycle_handle.guest_port(), Some(configured_port));
    }

    #[test]
    fn a_guest_keeps_the_configured_port_when_there_is_no_usable_descriptor() {
        let world = new_world();
        let temp_project = TempProject::new("guest_port_no_descriptor");
        let configured_port = unused_port();
        let (mut test_actor, lifecycle_handle) =
            guest_actor(&world, &temp_project, configured_port);

        runtime().block_on(test_actor.resolve_guest_port());

        assert_eq!(test_actor.config.http_port, configured_port);
        assert_eq!(lifecycle_handle.guest_port(), None);
    }

    #[test]
    fn a_bridge_that_launches_its_own_editor_ignores_the_descriptor() {
        let world = new_world();
        let temp_project = TempProject::new("guest_port_not_guest");
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let descriptor_port = tcp_listener.local_addr().unwrap().port();
        let configured_port = unused_port();
        let (mut test_actor, lifecycle_handle) =
            guest_actor(&world, &temp_project, configured_port);
        test_actor.config.is_attach_only = false;
        write_descriptor(&test_actor, descriptor_port);

        runtime().block_on(test_actor.resolve_guest_port());

        assert_eq!(test_actor.config.http_port, configured_port);
        assert_eq!(lifecycle_handle.guest_port(), None);
    }

    #[test]
    fn a_reload_clears_the_port_a_guest_took_from_the_descriptor() {
        let world = new_world();
        let temp_project = TempProject::new("guest_port_reload");
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let descriptor_port = tcp_listener.local_addr().unwrap().port();
        let configured_port = unused_port();
        let (mut test_actor, lifecycle_handle) =
            guest_actor(&world, &temp_project, configured_port);
        write_descriptor(&test_actor, descriptor_port);
        runtime().block_on(test_actor.resolve_guest_port());
        assert_eq!(lifecycle_handle.guest_port(), Some(descriptor_port));

        let reloaded = test_actor.config.clone();
        test_actor.on_reload_applied(reloaded);

        assert_eq!(lifecycle_handle.guest_port(), None);
    }

    // ----- the reason a port was refused ----------------------------------------------

    #[test]
    fn a_refusal_detail_is_part_of_the_refusal_message() {
        let world = new_world();
        let temp_project = TempProject::new("refusal_detail");
        let mut test_actor = new_actor(&world, &temp_project);

        let with_detail = test_actor
            .settle_peer(PeerCheck::Refused(
                PortOccupiedReason::ProjectMismatch,
                None,
                Some("failed the proof".to_owned()),
            ))
            .unwrap_err();
        let without_detail = test_actor
            .settle_peer(PeerCheck::Refused(
                PortOccupiedReason::Unconfirmed,
                None,
                None,
            ))
            .unwrap_err();

        assert_eq!(with_detail.kind, LaunchErrorKind::PortRefused);
        assert!(with_detail.message.contains("(failed the proof)"));
        assert!(without_detail.message.contains(DETAIL_IN_LOG_TEXT));
    }

    #[test]
    fn a_refusal_is_worded_by_its_reason_and_kind() {
        let world = new_world();
        let temp_project = TempProject::new("refusal_wording");
        let mut test_actor = new_actor(&world, &temp_project);

        let launch_error = test_actor
            .settle_peer(PeerCheck::Refused(
                PortOccupiedReason::ProjectMismatch,
                Some(RefusalKind::PathMismatch),
                Some("other.uproject".to_owned()),
            ))
            .unwrap_err();

        assert!(launch_error
            .message
            .contains("reports a different project file (other.uproject)"));
        assert!(!launch_error.message.contains("pid"));
    }

    #[test]
    fn a_request_that_meets_a_refused_port_gets_the_recorded_wording() {
        let world = new_world();
        let temp_project = TempProject::new("refusal_recorded");
        let mut test_actor = new_actor(&world, &temp_project);
        let _ = test_actor.settle_peer(PeerCheck::Refused(
            PortOccupiedReason::Unconfirmed,
            None,
            Some("silent".to_owned()),
        ));

        let launch_error = test_actor.recorded_port_refusal();

        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
        assert!(launch_error
            .message
            .contains("whatever holds it could not be confirmed"));
    }

    #[test]
    fn an_instance_proof_mismatch_is_described_with_its_kind_and_the_secret_file() {
        let proof_error = InstanceProofError {
            failure: InstanceProofFailure::PortMismatch,
            reason: "wrong port".to_owned(),
            secret_mtime: None,
        };

        let detail = describe_instance_proof_mismatch(&proof_error, Path::new("secret.json"));

        assert!(detail.contains("with a port mismatch"));
        assert!(detail.contains("'secret.json'"));
        assert!(detail.ends_with(STALE_SECRET_HINT));
    }

    // ----- identity of the peer -------------------------------------------------------

    #[test]
    fn the_expected_listener_is_the_live_process_only() {
        let world = new_world();
        let temp_project = TempProject::new("peer_context");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.begin_launch(false).unwrap();
        let pid = owned_pid(&test_actor);

        let context = test_actor.peer_context(true);
        assert_eq!(context.expected_pid, Some(pid));
        assert!(context.is_launch_route);
        assert!(!context.has_no_ownership);

        world.borrow_mut().exited.insert(pid);
        assert_eq!(test_actor.peer_context(false).expected_pid, None);
    }

    #[test]
    fn a_verified_peer_is_adopted_and_ends_the_unverified_launch() {
        let world = new_world();
        let temp_project = TempProject::new("settle_verified");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.begin_launch(false).unwrap();

        let ensure_outcome = test_actor
            .settle_peer(PeerCheck::Verified {
                is_unverified: false,
                listener_pid: Some(77),
            })
            .unwrap();
        assert_eq!(test_actor.verified_listener_pid, Some(77));
        assert_eq!(ensure_outcome.state, EditorState::Running);
        assert_eq!(ensure_outcome.ownership, Ownership::Owned);
        assert!(!ensure_outcome.has_launched);
        assert!(!test_actor.machine.is_launch_unverified());
        assert!(test_actor.last_healthy_at.is_some());
    }

    #[test]
    fn an_unknown_peer_that_fails_the_handshake_is_refused() {
        let world = new_world();
        let temp_project = TempProject::new("settle_keep_unknown");
        let mut test_actor = new_actor(&world, &temp_project);
        let launch_error = test_actor.settle_peer(PeerCheck::Keep).unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
        assert_eq!(test_actor.machine.state(), EditorState::PortOccupied);
        assert_eq!(
            test_actor.machine.port_occupied_reason(),
            Some(PortOccupiedReason::Unconfirmed)
        );
    }

    #[test]
    fn a_known_editor_that_fails_the_handshake_is_kept() {
        let world = new_world();
        let temp_project = TempProject::new("settle_keep_known");
        let mut test_actor = running_actor(&world, &temp_project);
        let ensure_outcome = test_actor.settle_peer(PeerCheck::Keep).unwrap();
        assert_eq!(ensure_outcome.state, EditorState::Running);
    }

    #[test]
    fn a_silent_known_editor_is_kept_when_nothing_suggests_a_change() {
        let world = new_world();
        let temp_project = TempProject::new("settle_silent_known");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.verified_listener_pid = Some(5);
        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: true,
            sole_listener: Some(5),
        });

        let ensure_outcome = test_actor.settle_kept_peer(SILENT_PING_PHRASE).unwrap();
        assert_eq!(ensure_outcome.state, EditorState::Running);
        assert_eq!(ensure_outcome.ownership, Ownership::Owned);
    }

    #[test]
    fn a_silent_holder_is_refused_when_the_listener_is_no_longer_the_verified_one() {
        let world = new_world();
        let temp_project = TempProject::new("settle_silent_drifted");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.verified_listener_pid = Some(5);
        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: true,
            sole_listener: Some(6),
        });

        let launch_error = test_actor.settle_kept_peer(SILENT_PING_PHRASE).unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
        assert_eq!(test_actor.machine.state(), EditorState::PortOccupied);
        assert_eq!(
            test_actor.machine.port_occupied_reason(),
            Some(PortOccupiedReason::Unconfirmed)
        );
    }

    #[test]
    fn a_silent_holder_is_refused_when_the_listener_cannot_be_determined() {
        let world = new_world();
        let temp_project = TempProject::new("settle_silent_unknown_listener");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.verified_listener_pid = Some(5);
        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: false,
            sole_listener: None,
        });

        let launch_error = test_actor.settle_kept_peer(SILENT_PING_PHRASE).unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
    }

    #[test]
    fn a_silent_holder_is_refused_after_the_peer_was_replaced() {
        let world = new_world();
        let temp_project = TempProject::new("settle_silent_replaced");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.peers.on_peer_replaced();

        let launch_error = test_actor.settle_kept_peer(SILENT_PING_PHRASE).unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
        assert_eq!(test_actor.machine.state(), EditorState::PortOccupied);
    }

    #[test]
    fn a_silent_holder_is_refused_when_the_process_has_exited() {
        let world = new_world();
        let temp_project = TempProject::new("settle_silent_stale_handle");
        let mut test_actor = running_actor(&world, &temp_project);
        let pid = owned_pid(&test_actor);
        world.borrow_mut().exited.insert(pid);

        let launch_error = test_actor
            .settle_kept_peer(INCOMPLETE_HANDSHAKE_PHRASE)
            .unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
        assert_eq!(test_actor.machine.state(), EditorState::PortOccupied);
    }

    #[test]
    fn a_silent_holder_is_refused_while_the_launch_is_unverified() {
        let world = new_world();
        let temp_project = TempProject::new("settle_silent_unverified");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.begin_launch(false).unwrap();
        assert!(test_actor.machine.is_launch_unverified());

        let launch_error = test_actor.settle_kept_peer(SILENT_PING_PHRASE).unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
    }

    #[test]
    fn a_refusal_names_how_the_holder_failed_the_check() {
        let world = new_world();
        let temp_project = TempProject::new("describe_refusal_phrase");
        let mut test_actor = new_actor(&world, &temp_project);

        let silent = test_actor
            .describe_passthrough_refusal(SILENT_PING_PHRASE)
            .unwrap();
        assert!(silent.contains(SILENT_PING_PHRASE));
        let incomplete = test_actor
            .describe_passthrough_refusal(INCOMPLETE_HANDSHAKE_PHRASE)
            .unwrap();
        assert!(incomplete.contains(INCOMPLETE_HANDSHAKE_PHRASE));
    }

    #[test]
    fn a_verified_peer_replaces_the_handle_of_an_exited_process() {
        let world = new_world();
        let temp_project = TempProject::new("readopt_stale_handle");
        let mut test_actor = running_actor(&world, &temp_project);
        let pid = owned_pid(&test_actor);
        world.borrow_mut().exited.insert(pid);

        let ensure_outcome = test_actor
            .settle_peer(PeerCheck::Verified {
                is_unverified: false,
                listener_pid: Some(77),
            })
            .unwrap();
        assert_eq!(ensure_outcome.state, EditorState::Running);
        assert_eq!(ensure_outcome.ownership, Ownership::Attached);
        assert!(test_actor.owned.is_none());
        assert_eq!(test_actor.verified_listener_pid, Some(77));
    }

    #[test]
    fn a_verified_peer_keeps_the_ownership_while_the_process_runs() {
        let world = new_world();
        let temp_project = TempProject::new("readopt_live_handle");
        let mut test_actor = running_actor(&world, &temp_project);

        let ensure_outcome = test_actor
            .settle_peer(PeerCheck::Verified {
                is_unverified: false,
                listener_pid: Some(77),
            })
            .unwrap();
        assert_eq!(ensure_outcome.ownership, Ownership::Owned);
        assert!(test_actor.owned.is_some());
    }

    #[test]
    fn a_verified_peer_after_a_failed_launch_is_attached() {
        let world = new_world();
        let temp_project = TempProject::new("readopt_failed_launch");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.owned = None;

        let ensure_outcome = test_actor
            .settle_peer(PeerCheck::Verified {
                is_unverified: false,
                listener_pid: Some(77),
            })
            .unwrap();
        assert_eq!(ensure_outcome.ownership, Ownership::Attached);
    }

    #[test]
    fn readopting_a_peer_forgets_the_self_restart_note() {
        let world = new_world();
        let temp_project = TempProject::new("readopt_cancels_note");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor
            .note
            .expect(Instant::now(), Duration::from_secs(60));
        let pid = owned_pid(&test_actor);
        world.borrow_mut().exited.insert(pid);

        test_actor
            .settle_peer(PeerCheck::Verified {
                is_unverified: false,
                listener_pid: None,
            })
            .unwrap();
        assert!(!test_actor.note.is_expected(Instant::now()));
    }

    // ----- failed requests and silent polls -------------------------------------------

    /// Point the actor's probe at `port`, with short timeouts so a silent peer is quick.
    fn point_probe_at(test_actor: &mut TestActor, port: u16) {
        test_actor.config.http_port = port;
        test_actor.probe =
            EditorProbe::new(port, Duration::from_secs(1), Duration::from_millis(300));
    }

    #[test]
    fn a_failure_of_an_earlier_launch_generation_is_ignored() {
        let world = new_world();
        let temp_project = TempProject::new("request_failed_stale_generation");
        let mut test_actor = running_actor(&world, &temp_project);
        let generation = test_actor.machine.launch_generation();

        let verdict = runtime().block_on(test_actor.on_request_failed(generation + 1));
        assert!(verdict.is_ok());
        assert_eq!(test_actor.machine.state(), EditorState::Running);
    }

    #[test]
    fn a_failed_request_is_refused_while_the_port_is_refused() {
        let world = new_world();
        let temp_project = TempProject::new("request_failed_port_occupied");
        let mut test_actor = new_actor(&world, &temp_project);
        let _ = test_actor.refuse_port(PortOccupiedReason::Unconfirmed, None, None);
        let generation = test_actor.machine.launch_generation();

        let launch_error = runtime()
            .block_on(test_actor.on_request_failed(generation))
            .unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
    }

    #[test]
    fn a_failed_request_is_retried_when_no_editor_is_in_use() {
        let world = new_world();
        let temp_project = TempProject::new("request_failed_stopped");
        let mut test_actor = new_actor(&world, &temp_project);
        let generation = test_actor.machine.launch_generation();

        let verdict = runtime().block_on(test_actor.on_request_failed(generation));
        assert!(verdict.is_ok());
        assert_eq!(test_actor.machine.state(), EditorState::Stopped);
    }

    #[test]
    fn a_failed_request_is_retried_when_nothing_listens_on_the_port() {
        let world = new_world();
        let temp_project = TempProject::new("request_failed_port_down");
        let mut test_actor = running_actor(&world, &temp_project);
        let free_port = {
            let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            tcp_listener.local_addr().unwrap().port()
        };
        point_probe_at(&mut test_actor, free_port);
        let generation = test_actor.machine.launch_generation();

        let verdict = runtime().block_on(test_actor.on_request_failed(generation));
        assert!(verdict.is_ok());
        assert_eq!(test_actor.machine.state(), EditorState::Running);
    }

    #[test]
    fn a_failed_request_is_not_retried_when_a_silent_process_holds_the_port() {
        let world = new_world();
        let temp_project = TempProject::new("request_failed_silent_holder");
        let mut test_actor = running_actor(&world, &temp_project);
        // The listener accepts connections through its backlog and never answers.
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        point_probe_at(&mut test_actor, tcp_listener.local_addr().unwrap().port());
        let generation = test_actor.machine.launch_generation();

        let launch_error = runtime()
            .block_on(test_actor.on_request_failed(generation))
            .unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::UnresponsiveEditor);
        assert!(launch_error
            .message
            .contains("was not restarted automatically"));
        assert_eq!(test_actor.machine.state(), EditorState::Running);
    }

    #[test]
    fn a_failed_request_is_left_to_the_restart_while_a_self_restart_is_expected() {
        let world = new_world();
        let temp_project = TempProject::new("request_failed_self_restart");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor
            .note
            .expect(Instant::now(), Duration::from_secs(60));
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        point_probe_at(&mut test_actor, tcp_listener.local_addr().unwrap().port());
        let generation = test_actor.machine.launch_generation();

        let verdict = runtime().block_on(test_actor.on_request_failed(generation));
        assert!(verdict.is_ok());
    }

    #[test]
    fn a_running_editor_that_is_silent_within_the_grace_period_is_not_counted_silent() {
        let world = new_world();
        let temp_project = TempProject::new("poll_silent_within_grace");
        let mut test_actor = running_actor(&world, &temp_project);
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        point_probe_at(&mut test_actor, tcp_listener.local_addr().unwrap().port());
        let now = Instant::now();
        test_actor.last_healthy_at = Some(now);

        runtime().block_on(test_actor.poll_once(now));
        assert_eq!(test_actor.machine.state(), EditorState::Running);
        assert_eq!(test_actor.machine.consecutive_unresponsive_polls(), 0);
    }

    #[test]
    fn a_running_editor_is_rechecked_when_its_listener_changed() {
        let world = new_world();
        let temp_project = TempProject::new("poll_listener_changed");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.verified_listener_pid = Some(5);

        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: true,
            sole_listener: Some(5),
        });
        assert!(!test_actor.should_check_peer_identity());

        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: true,
            sole_listener: Some(6),
        });
        assert!(test_actor.should_check_peer_identity());

        // The bridge's own process is never trusted on a failed lookup.
        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: false,
            sole_listener: None,
        });
        assert!(test_actor.should_check_peer_identity());
    }

    #[test]
    fn an_unresponsive_editor_that_answers_is_always_rechecked() {
        let world = new_world();
        let temp_project = TempProject::new("poll_unresponsive_rechecked");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.verified_listener_pid = Some(5);
        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: true,
            sole_listener: Some(5),
        });
        test_actor
            .machine
            .apply_decided(StateEvent::PingSilent)
            .unwrap();
        assert!(test_actor.should_check_peer_identity());
    }

    // ----- requests to an editor recorded as not answering ----------------------------

    /// An editor the bridge attached to that stopped answering: no process of its own.
    fn unresponsive_attached_actor(world: &Shared, temp_project: &TempProject) -> TestActor {
        let mut test_actor = new_actor(world, temp_project);
        test_actor
            .machine
            .apply_decided(StateEvent::PeerVerified)
            .unwrap();
        test_actor
            .machine
            .apply_decided(StateEvent::PingSilent)
            .unwrap();
        // A peer that never answers is given up on quickly.
        test_actor.config.handshake_timeout_seconds = 1;
        assert_eq!(test_actor.machine.state(), EditorState::Unresponsive);
        test_actor
    }

    /// Runs one ensure and returns what it answered, or `None` while the caller still waits.
    fn ensure_answer(test_actor: &mut TestActor) -> Option<Result<EnsureOutcome, LaunchError>> {
        let (reply, mut receive) = oneshot::channel();
        runtime().block_on(test_actor.ensure(reply));
        receive.try_recv().ok()
    }

    /// A port number nothing listens on.
    fn free_port() -> u16 {
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        tcp_listener.local_addr().unwrap().port()
    }

    #[test]
    fn a_request_is_forwarded_to_a_confirmed_editor_that_is_not_answering() {
        let world = new_world();
        let temp_project = TempProject::new("ensure_unresponsive_forwarded");
        let mut test_actor = unresponsive_attached_actor(&world, &temp_project);
        // The listener accepts connections through its backlog and never answers.
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        point_probe_at(&mut test_actor, tcp_listener.local_addr().unwrap().port());
        test_actor.verified_listener_pid = Some(5);
        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: true,
            sole_listener: Some(5),
        });

        let ensure_outcome = ensure_answer(&mut test_actor).unwrap().unwrap();

        assert_eq!(ensure_outcome.state, EditorState::Unresponsive);
        assert!(!ensure_outcome.has_launched);
        assert!(test_actor.owned.is_none());
        assert!(world.borrow().kills.is_empty());
    }

    #[test]
    fn a_request_is_refused_when_the_silent_listener_is_not_the_confirmed_one() {
        let world = new_world();
        let temp_project = TempProject::new("ensure_unresponsive_other_listener");
        let mut test_actor = unresponsive_attached_actor(&world, &temp_project);
        let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        point_probe_at(&mut test_actor, tcp_listener.local_addr().unwrap().port());
        test_actor.verified_listener_pid = Some(5);
        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: true,
            sole_listener: Some(6),
        });

        let launch_error = ensure_answer(&mut test_actor).unwrap().unwrap_err();

        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
        assert_eq!(test_actor.machine.state(), EditorState::PortOccupied);
        assert!(world.borrow().kills.is_empty());
    }

    #[test]
    fn the_next_request_launches_an_editor_after_the_port_of_an_unresponsive_one_went_down() {
        let world = new_world();
        let temp_project = TempProject::new("ensure_unresponsive_port_down");
        let mut test_actor = unresponsive_attached_actor(&world, &temp_project);
        point_probe_at(&mut test_actor, free_port());

        // The caller is left waiting for the editor that was launched.
        assert!(ensure_answer(&mut test_actor).is_none());

        assert_eq!(test_actor.machine.state(), EditorState::Starting);
        assert!(test_actor.owned.is_some());
        assert_eq!(test_actor.waiting.len(), 1);
    }

    #[test]
    fn no_editor_is_launched_while_the_process_of_an_unresponsive_editor_runs() {
        let world = new_world();
        let temp_project = TempProject::new("ensure_unresponsive_own_process");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor
            .machine
            .apply_decided(StateEvent::PingSilent)
            .unwrap();
        let pid = owned_pid(&test_actor);
        point_probe_at(&mut test_actor, free_port());

        let launch_error = ensure_answer(&mut test_actor).unwrap().unwrap_err();

        assert_eq!(
            launch_error.kind,
            LaunchErrorKind::PreviousLaunchStillRunning
        );
        assert!(world.borrow().kills.is_empty());
        assert!(survivor_entries(&test_actor)
            .iter()
            .any(|(_, survivor_pid)| *survivor_pid == pid));
    }

    // ----- a port that listens and does not answer the ping ---------------------------

    /// A listener that accepts connections, records the first bytes of every request and
    /// never answers.
    struct SilentPeer {
        /// Port the peer listens on.
        port: u16,

        /// The first bytes of every request that arrived, as text.
        requests: Arc<std::sync::Mutex<Vec<String>>>,

        /// Set to end the accepting thread.
        is_stopped: Arc<std::sync::atomic::AtomicBool>,

        /// The accepting thread.
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl SilentPeer {
        /// Start listening on a free loopback port.
        fn start() -> Self {
            let tcp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            tcp_listener.set_nonblocking(true).unwrap();
            let port = tcp_listener.local_addr().unwrap().port();
            let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
            let is_stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let thread_requests = Arc::clone(&requests);
            let thread_is_stopped = Arc::clone(&is_stopped);
            let thread = std::thread::spawn(move || {
                // Streams are kept open so that the peer looks busy and not closed.
                let mut held_streams = Vec::new();
                while !thread_is_stopped.load(Ordering::SeqCst) {
                    let Ok((mut stream, _)) = tcp_listener.accept() else {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_millis(100)))
                        .unwrap();
                    let mut buffer = [0_u8; 4096];
                    if let Ok(length) = std::io::Read::read(&mut stream, &mut buffer) {
                        if length > 0 {
                            thread_requests
                                .lock()
                                .unwrap()
                                .push(String::from_utf8_lossy(&buffer[..length]).into_owned());
                        }
                    }
                    held_streams.push(stream);
                }
            });
            Self {
                port,
                requests,
                is_stopped,
                thread: Some(thread),
            }
        }

        /// Whether any request asked the peer for its identity or sent it a command.
        fn was_asked_anything_but_the_ping(&self) -> bool {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .any(|request| request.contains("instance-proof") || request.contains("tools/call"))
        }
    }

    impl Drop for SilentPeer {
        /// End the accepting thread.
        fn drop(&mut self) {
            self.is_stopped
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(thread) = self.thread.take() {
                thread.join().unwrap();
            }
        }
    }

    /// An editor the bridge attached to and verified, with a long handshake time-out so that
    /// a handshake that was tried would show as a long wait.
    fn verified_attached_actor(world: &Shared, temp_project: &TempProject) -> TestActor {
        let mut test_actor = new_actor(world, temp_project);
        test_actor
            .machine
            .apply_decided(StateEvent::PeerVerified)
            .unwrap();
        test_actor.config.handshake_timeout_seconds = 30;
        test_actor.config.unresponsive_timeout_seconds = 60;
        test_actor
    }

    #[test]
    fn a_silent_port_is_forwarded_to_without_a_handshake_when_the_editor_is_confirmed() {
        let world = new_world();
        let temp_project = TempProject::new("silent_port_no_handshake");
        let mut test_actor = unresponsive_attached_actor(&world, &temp_project);
        test_actor.config.handshake_timeout_seconds = 30;
        let silent_peer = SilentPeer::start();
        point_probe_at(&mut test_actor, silent_peer.port);
        test_actor.verified_listener_pid = Some(5);
        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: true,
            sole_listener: Some(5),
        });
        let started_at = Instant::now();

        let ensure_outcome = ensure_answer(&mut test_actor).unwrap().unwrap();

        assert_eq!(ensure_outcome.state, EditorState::Unresponsive);
        assert!(!silent_peer.was_asked_anything_but_the_ping());
        assert!(started_at.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_silent_port_is_forwarded_to_when_no_listener_was_recorded() {
        let world = new_world();
        let temp_project = TempProject::new("silent_port_no_recorded_listener");
        let mut test_actor = verified_attached_actor(&world, &temp_project);
        let silent_peer = SilentPeer::start();
        point_probe_at(&mut test_actor, silent_peer.port);
        test_actor.last_healthy_at = Some(Instant::now());
        assert_eq!(test_actor.verified_listener_pid, None);

        let ensure_outcome = ensure_answer(&mut test_actor).unwrap().unwrap();

        assert_eq!(ensure_outcome.state, EditorState::Running);
        assert!(!silent_peer.was_asked_anything_but_the_ping());
    }

    #[test]
    fn a_silent_port_with_no_known_editor_is_refused_without_a_handshake() {
        let world = new_world();
        let temp_project = TempProject::new("silent_port_no_ownership");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.config.handshake_timeout_seconds = 30;
        let silent_peer = SilentPeer::start();
        point_probe_at(&mut test_actor, silent_peer.port);
        assert_eq!(test_actor.machine.ownership(), Ownership::None);

        let launch_error = ensure_answer(&mut test_actor).unwrap().unwrap_err();

        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
        assert_eq!(test_actor.machine.state(), EditorState::PortOccupied);
        assert_eq!(
            test_actor.machine.port_occupied_reason(),
            Some(PortOccupiedReason::Unconfirmed)
        );
        assert!(!silent_peer.was_asked_anything_but_the_ping());
    }

    #[test]
    fn a_silent_port_is_refused_when_it_is_not_held_by_the_process_this_bridge_launched() {
        let world = new_world();
        let temp_project = TempProject::new("silent_port_foreign_listener");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.config.handshake_timeout_seconds = 30;
        let silent_peer = SilentPeer::start();
        point_probe_at(&mut test_actor, silent_peer.port);
        test_actor.last_healthy_at = Some(Instant::now());

        // The listener is this test process, which is not the fake editor process.
        let launch_error = ensure_answer(&mut test_actor).unwrap().unwrap_err();

        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
        assert_eq!(test_actor.machine.state(), EditorState::PortOccupied);
        assert!(world.borrow().kills.is_empty());
        assert!(!silent_peer.was_asked_anything_but_the_ping());
    }

    #[test]
    fn a_running_editor_that_was_heard_recently_stays_running_when_a_silent_port_is_forwarded_to() {
        let world = new_world();
        let temp_project = TempProject::new("silent_port_within_timeout");
        let mut test_actor = verified_attached_actor(&world, &temp_project);
        let silent_peer = SilentPeer::start();
        point_probe_at(&mut test_actor, silent_peer.port);
        test_actor.last_healthy_at = Some(Instant::now());

        let ensure_outcome = ensure_answer(&mut test_actor).unwrap().unwrap();

        assert_eq!(ensure_outcome.state, EditorState::Running);
        assert_eq!(test_actor.machine.state(), EditorState::Running);
    }

    #[test]
    fn a_running_editor_that_was_not_heard_for_the_timeout_is_recorded_as_not_answering() {
        let world = new_world();
        let temp_project = TempProject::new("silent_port_beyond_timeout");
        let mut test_actor = verified_attached_actor(&world, &temp_project);
        let silent_peer = SilentPeer::start();
        point_probe_at(&mut test_actor, silent_peer.port);
        test_actor.last_healthy_at = Instant::now().checked_sub(Duration::from_secs(120));
        assert!(test_actor.last_healthy_at.is_some());

        let ensure_outcome = ensure_answer(&mut test_actor).unwrap().unwrap();

        assert_eq!(ensure_outcome.state, EditorState::Unresponsive);
        assert_eq!(test_actor.machine.state(), EditorState::Unresponsive);
    }

    #[test]
    fn a_polled_check_that_confirms_the_peer_records_the_new_listener() {
        let world = new_world();
        let temp_project = TempProject::new("poll_check_verified");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor
            .machine
            .apply_decided(StateEvent::PingSilent)
            .unwrap();
        let previous = test_actor.machine.state();
        test_actor.settle_polled_peer(
            PeerCheck::Verified {
                is_unverified: false,
                listener_pid: Some(42),
            },
            previous,
            test_actor.config.http_port,
            Instant::now(),
        );
        assert_eq!(test_actor.machine.state(), EditorState::Running);
        assert_eq!(test_actor.verified_listener_pid, Some(42));
        assert!(test_actor.last_healthy_at.is_some());
    }

    #[test]
    fn a_polled_check_that_refuses_the_peer_occupies_the_port() {
        let world = new_world();
        let temp_project = TempProject::new("poll_check_refused");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.settle_polled_peer(
            PeerCheck::Refused(PortOccupiedReason::Unconfirmed, None, None),
            EditorState::Running,
            test_actor.config.http_port,
            Instant::now(),
        );
        assert_eq!(test_actor.machine.state(), EditorState::PortOccupied);
        assert_eq!(
            test_actor.machine.port_occupied_reason(),
            Some(PortOccupiedReason::Unconfirmed)
        );
    }

    #[test]
    fn a_polled_check_that_cannot_decide_leaves_a_known_editor_alone() {
        let world = new_world();
        let temp_project = TempProject::new("poll_check_keep");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.settle_polled_peer(
            PeerCheck::Keep,
            EditorState::Running,
            test_actor.config.http_port,
            Instant::now(),
        );
        assert_eq!(test_actor.machine.state(), EditorState::Running);
    }

    #[test]
    fn a_crashed_editor_or_an_occupied_port_that_answers_is_always_rechecked() {
        let world = new_world();
        let temp_project = TempProject::new("poll_crashed_rechecked");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.verified_listener_pid = Some(5);
        test_actor.listener_lookup = Box::new(|_| ListenerSnapshot {
            is_lookup_successful: true,
            sole_listener: Some(5),
        });

        test_actor
            .machine
            .apply_decided(StateEvent::PortDownCrashed)
            .unwrap();
        assert_eq!(test_actor.machine.state(), EditorState::Crashed);
        assert!(test_actor.should_check_peer_identity());

        test_actor
            .machine
            .apply_decided(StateEvent::PortRefused)
            .unwrap();
        assert_eq!(test_actor.machine.state(), EditorState::PortOccupied);
        assert!(test_actor.should_check_peer_identity());
    }

    #[test]
    fn a_polled_check_that_confirms_the_peer_brings_a_crashed_editor_back() {
        let world = new_world();
        let temp_project = TempProject::new("poll_crashed_verified");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor
            .machine
            .apply_decided(StateEvent::PortDownCrashed)
            .unwrap();
        let epoch_before = test_actor.status().editor_epoch();

        test_actor.settle_polled_peer(
            PeerCheck::Verified {
                is_unverified: false,
                listener_pid: Some(7),
            },
            EditorState::Crashed,
            test_actor.config.http_port,
            Instant::now(),
        );

        assert_eq!(test_actor.machine.state(), EditorState::Running);
        assert_eq!(test_actor.verified_listener_pid, Some(7));
        assert_ne!(test_actor.status().editor_epoch(), epoch_before);
    }

    #[test]
    fn a_polled_check_that_cannot_decide_leaves_a_crashed_editor_alone() {
        let world = new_world();
        let temp_project = TempProject::new("poll_crashed_keep");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor
            .machine
            .apply_decided(StateEvent::PortDownCrashed)
            .unwrap();

        test_actor.settle_polled_peer(
            PeerCheck::Keep,
            EditorState::Crashed,
            test_actor.config.http_port,
            Instant::now(),
        );

        assert_eq!(test_actor.machine.state(), EditorState::Crashed);
    }

    #[test]
    fn a_polled_check_that_refuses_the_peer_resets_nothing_but_the_state() {
        let world = new_world();
        let temp_project = TempProject::new("poll_refused_keeps_version");
        let mut test_actor = running_actor(&world, &temp_project);
        let epoch_before = test_actor.status().editor_epoch();

        test_actor.settle_polled_peer(
            PeerCheck::Refused(PortOccupiedReason::Unconfirmed, None, None),
            EditorState::Running,
            test_actor.config.http_port,
            Instant::now(),
        );

        assert_eq!(test_actor.status().editor_epoch(), epoch_before);
    }

    #[test]
    fn resetting_the_version_check_changes_the_editor_epoch() {
        let world = new_world();
        let temp_project = TempProject::new("version_reset_epoch");
        let mut test_actor = new_actor(&world, &temp_project);
        let before = test_actor.status().editor_epoch();
        test_actor.reset_version_check();
        assert_ne!(test_actor.status().editor_epoch(), before);
    }

    #[test]
    fn a_lock_kept_for_a_running_survivor_is_released_by_the_watch_once_it_ends() {
        let world = new_world();
        let temp_project = TempProject::new("lock_watch");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor
            .machine
            .apply_decided(StateEvent::PeerVerified)
            .unwrap();
        test_actor.acquire_lock().unwrap();
        world.borrow_mut().alive.insert(5000);
        write_survivors(
            &test_actor,
            &[SurvivorRecord::editor_descendant(make_identity(5000))],
        );

        assert_eq!(
            test_actor.release_lock_unless_needed(),
            LockReleaseOutcome::NotReleased
        );
        assert!(test_actor.is_lock_release_watch_active);
        assert!(test_actor.lock.is_some());

        // Looking again while the survivor still runs changes nothing.
        let later = Instant::now() + Duration::from_secs(3600);
        test_actor.run_lock_release_watch(later);
        assert!(test_actor.lock.is_some());
        assert!(test_actor.is_lock_release_watch_active);

        world.borrow_mut().alive.remove(&5000);
        test_actor.run_lock_release_watch(later + Duration::from_secs(3600));
        assert!(test_actor.lock.is_none());
        assert!(!test_actor.is_lock_release_watch_active);
    }

    #[test]
    fn the_lock_release_watch_ends_when_the_lock_is_no_longer_held() {
        let world = new_world();
        let temp_project = TempProject::new("lock_watch_no_lock");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.start_lock_release_watch();
        test_actor.run_lock_release_watch(Instant::now() + Duration::from_secs(3600));
        assert!(!test_actor.is_lock_release_watch_active);
    }

    #[test]
    fn a_refused_peer_records_why() {
        let world = new_world();
        let temp_project = TempProject::new("settle_refused");
        let mut test_actor = new_actor(&world, &temp_project);
        let launch_error = test_actor
            .settle_peer(PeerCheck::Refused(
                PortOccupiedReason::LaunchedEditorLostPort,
                None,
                None,
            ))
            .unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
        assert_eq!(
            test_actor.machine.port_occupied_reason(),
            Some(PortOccupiedReason::LaunchedEditorLostPort)
        );
    }

    #[test]
    fn an_unverified_launch_that_lost_its_port_is_closed() {
        let world = new_world();
        let temp_project = TempProject::new("lost_port_closed");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.begin_launch(false).unwrap();
        let pid = owned_pid(&test_actor);

        let launch_error = test_actor
            .settle_peer(PeerCheck::LostPort {
                listener_pid: Some(9),
            })
            .unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::PortRefused);
        assert_eq!(world.borrow().kills, vec![pid]);
        assert_eq!(
            test_actor.machine.lost_port_outcome(),
            Some(LostPortOutcome::Closed)
        );
        assert_eq!(test_actor.machine.state(), EditorState::PortOccupied);
        assert!(test_actor.owned.is_none());
        assert!(survivor_entries(&test_actor).is_empty());
        assert!(test_actor.lock.is_none());
    }

    #[test]
    fn an_unverified_launch_that_cannot_be_closed_is_reported_and_recorded() {
        let world = new_world();
        world.borrow_mut().is_stubborn = true;
        let temp_project = TempProject::new("lost_port_close_failed");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.begin_launch(false).unwrap();
        let pid = owned_pid(&test_actor);

        let _ = test_actor.settle_peer(PeerCheck::LostPort { listener_pid: None });
        assert_eq!(
            test_actor.machine.lost_port_outcome(),
            Some(LostPortOutcome::CloseFailed)
        );
        assert_eq!(survivor_entries(&test_actor), vec![("LAUNCHED", pid)]);
    }

    #[test]
    fn a_verified_editor_that_lost_its_port_is_left_running() {
        let world = new_world();
        let temp_project = TempProject::new("lost_port_left");
        let mut test_actor = running_actor(&world, &temp_project);
        let _ = test_actor.settle_peer(PeerCheck::LostPort { listener_pid: None });
        assert_eq!(
            test_actor.machine.lost_port_outcome(),
            Some(LostPortOutcome::LeftRunning)
        );
        assert!(world.borrow().kills.is_empty());
        assert!(test_actor.owned.is_some());
    }

    // ----- configuration reload -------------------------------------------------------

    #[test]
    fn a_reload_is_declined_while_a_launch_is_going_on() {
        let world = new_world();
        let temp_project = TempProject::new("reload_declined");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.begin_launch(false).unwrap();
        let preparation = runtime().block_on(test_actor.prepare_reload());
        assert_eq!(
            preparation,
            ReloadPreparation::Declined(ReloadDeclineKind::EditorLaunchInProgress)
        );
        assert!(!test_actor.is_config_apply_pending);
    }

    #[test]
    fn a_reload_waits_for_an_expected_self_restart() {
        let world = new_world();
        let temp_project = TempProject::new("reload_self_restart");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor
            .note
            .expect(Instant::now(), Duration::from_secs(60));
        let preparation = runtime().block_on(test_actor.prepare_reload());
        assert_eq!(
            preparation,
            ReloadPreparation::Assessed(ConfigReloadAssessment::SelfRestartPending)
        );
        assert!(!test_actor.is_config_apply_pending);
    }

    #[test]
    fn a_reload_stops_when_a_peer_replacement_is_unverified() {
        let world = new_world();
        let temp_project = TempProject::new("reload_peer");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.peers.on_peer_replaced();
        let preparation = runtime().block_on(test_actor.prepare_reload());
        assert_eq!(
            preparation,
            ReloadPreparation::Assessed(ConfigReloadAssessment::PeerReplacementUnverified)
        );
        assert!(!test_actor.is_config_apply_pending);
    }

    #[test]
    fn a_guest_with_a_session_detaches_on_reload() {
        let world = new_world();
        let temp_project = TempProject::new("reload_guest_detach");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.config.is_attach_only = true;
        test_actor
            .machine
            .apply_decided(StateEvent::PeerVerified)
            .unwrap();
        let preparation = runtime().block_on(test_actor.prepare_reload());
        assert_eq!(
            preparation,
            ReloadPreparation::Assessed(ConfigReloadAssessment::GuestDetached)
        );
        assert_eq!(test_actor.machine.state(), EditorState::Stopped);
        assert!(test_actor.is_config_apply_pending);
    }

    #[test]
    fn a_guest_without_a_session_only_changes_its_configuration() {
        let world = new_world();
        let temp_project = TempProject::new("reload_guest_config");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor.config.is_attach_only = true;
        let preparation = runtime().block_on(test_actor.prepare_reload());
        assert_eq!(
            preparation,
            ReloadPreparation::Assessed(ConfigReloadAssessment::GuestConfigOnly)
        );
        assert!(test_actor.is_config_apply_pending);
    }

    #[test]
    fn a_live_owned_editor_must_be_asked_to_exit_before_a_reload() {
        let world = new_world();
        let temp_project = TempProject::new("reload_needs_exit");
        let mut test_actor = running_actor(&world, &temp_project);
        let preparation = runtime().block_on(test_actor.prepare_reload());
        assert_eq!(preparation, ReloadPreparation::NeedsEditorExit);
        assert!(!test_actor.is_config_apply_pending);
    }

    #[test]
    fn a_refused_exit_changes_nothing_and_an_accepted_one_stops_the_editor() {
        let world = new_world();
        let temp_project = TempProject::new("reload_exit");
        let mut test_actor = running_actor(&world, &temp_project);

        assert_eq!(
            test_actor.finish_reload_exit(true),
            ConfigReloadAssessment::EditorRefused
        );
        assert_eq!(test_actor.machine.state(), EditorState::Running);
        assert!(!test_actor.is_config_apply_pending);

        assert_eq!(
            test_actor.finish_reload_exit(false),
            ConfigReloadAssessment::EditorStopped
        );
        assert_eq!(test_actor.machine.state(), EditorState::Stopped);
        assert!(test_actor.is_config_apply_pending);
        // The editor may still be closing: the handle and the lock are kept.
        assert!(test_actor.owned.is_some());
        assert!(test_actor.lock.is_some());
    }

    #[test]
    fn abandoning_or_applying_a_reload_ends_the_pending_state() {
        let world = new_world();
        let temp_project = TempProject::new("reload_end");
        let mut test_actor = new_actor(&world, &temp_project);

        test_actor.is_config_apply_pending = true;
        runtime().block_on(test_actor.handle(Command::AbandonReload));
        assert!(!test_actor.is_config_apply_pending);

        test_actor.is_config_apply_pending = true;
        let bridge_config = test_actor.config.clone();
        runtime().block_on(test_actor.handle(Command::ReloadApplied(Box::new(bridge_config))));
        assert!(!test_actor.is_config_apply_pending);
    }

    #[test]
    fn a_launch_asked_for_while_a_reload_is_pending_is_refused_without_starting_anything() {
        let world = new_world();
        let temp_project = TempProject::new("reload_pending_launch");
        let mut test_actor = new_actor(&world, &temp_project);
        // A port nothing listens on, so the outcome does not depend on other processes of this
        // machine, and a bridge that is allowed to launch.
        point_probe_at(&mut test_actor, crate::http::test_server::closed_port());
        test_actor.config.is_attach_only = false;
        let state_before = test_actor.machine.state();
        test_actor.is_config_apply_pending = true;

        let (pending_reply, mut pending_receive) = oneshot::channel();
        runtime().block_on(test_actor.dispatch(Command::Ensure(pending_reply)));

        assert_eq!(
            pending_receive.try_recv().unwrap().unwrap_err().kind,
            LaunchErrorKind::ReloadInProgress
        );
        assert!(test_actor.owned.is_none());
        assert_eq!(test_actor.machine.state(), state_before);
        assert_eq!(world.borrow().next_pid, 4000);

        // Control: once the reload is abandoned the same request starts a launch. A started
        // launch holds its reply until the editor answers, so no answer has come yet.
        runtime().block_on(test_actor.handle(Command::AbandonReload));
        let (released_reply, mut released_receive) = oneshot::channel();
        runtime().block_on(test_actor.dispatch(Command::Ensure(released_reply)));
        assert!(test_actor.owned.is_some());
        assert_eq!(test_actor.machine.state(), EditorState::Starting);
        assert_eq!(test_actor.waiting.len(), 1);
        assert!(released_receive.try_recv().is_err());
    }

    // ----- ending ---------------------------------------------------------------------

    #[test]
    fn leaving_closes_the_launched_editor_and_releases_the_lock() {
        let world = new_world();
        let temp_project = TempProject::new("exit_owned");
        let mut test_actor = running_actor(&world, &temp_project);
        let pid = owned_pid(&test_actor);

        test_actor.stop_at_exit();

        assert_eq!(world.borrow().kills, vec![pid]);
        assert!(survivor_entries(&test_actor).is_empty());
        assert!(test_actor.lock.is_none());
        assert!(test_actor.owned.is_none());
    }

    #[test]
    fn a_guest_leaving_does_not_close_anything() {
        let world = new_world();
        let temp_project = TempProject::new("exit_guest");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.config.is_attach_only = true;

        test_actor.stop_at_exit();

        assert!(world.borrow().kills.is_empty());
        assert!(test_actor.lock.is_none());
    }

    #[test]
    fn an_attached_editor_is_never_closed_at_exit() {
        let world = new_world();
        let temp_project = TempProject::new("exit_attached");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor
            .machine
            .apply_decided(StateEvent::PeerVerified)
            .unwrap();
        assert_eq!(test_actor.machine.ownership(), Ownership::Attached);
        test_actor.stop_at_exit();
        assert!(world.borrow().kills.is_empty());
    }

    #[test]
    fn an_intentional_shutdown_keeps_the_lock_until_the_editor_has_exited() {
        let world = new_world();
        let temp_project = TempProject::new("shutdown_lock");
        let mut test_actor = running_actor(&world, &temp_project);

        test_actor.on_intentional_shutdown();
        assert_eq!(test_actor.machine.state(), EditorState::Stopped);
        assert!(test_actor.lock.is_some());
        assert!(test_actor.owned.is_some());

        assert_eq!(test_actor.close_owned_process(), CloseOutcome::Closed);
        test_actor.release_lock_unless_needed();
        assert!(test_actor.lock.is_none());
        assert!(test_actor.owned.is_none());
    }

    // ----- stopping and the successor of a self-restart ---------------------------------

    #[test]
    fn the_stop_command_closes_the_editor_and_settles_into_stopped() {
        let world = new_world();
        let temp_project = TempProject::new("stop_command");
        let mut test_actor = running_actor(&world, &temp_project);
        let pid = owned_pid(&test_actor);
        test_actor
            .note
            .expect(Instant::now(), Duration::from_secs(60));

        let (reply, receive) = oneshot::channel();
        runtime().block_on(test_actor.handle(Command::Stop(reply)));

        assert!(receive.blocking_recv().is_ok());
        assert_eq!(world.borrow().kills, vec![pid]);
        assert_eq!(test_actor.machine.state(), EditorState::Stopped);
        assert_eq!(test_actor.machine.ownership(), Ownership::None);
        assert!(test_actor.owned.is_none());
        assert!(test_actor.lock.is_none());
        assert!(!test_actor.note.is_expected(Instant::now()));
    }

    #[test]
    fn the_stop_command_does_nothing_to_a_process_when_none_was_launched() {
        let world = new_world();
        let temp_project = TempProject::new("stop_without_owned");
        let mut test_actor = new_actor(&world, &temp_project);

        let (reply, receive) = oneshot::channel();
        runtime().block_on(test_actor.handle(Command::Stop(reply)));

        assert!(receive.blocking_recv().is_ok());
        assert!(world.borrow().kills.is_empty());
        assert_eq!(test_actor.machine.state(), EditorState::Stopped);
    }

    #[test]
    fn a_valid_self_restart_note_starts_the_successor_wait_and_is_consumed() {
        let world = new_world();
        let temp_project = TempProject::new("successor_wait");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor
            .note
            .expect(Instant::now(), Duration::from_secs(60));

        let started = runtime().block_on(async { test_actor.begin_successor_wait() });

        assert_eq!(started, SuccessorWaitOutcome::Started);
        assert!(!test_actor.note.is_expected(Instant::now()));
    }

    #[test]
    fn without_a_self_restart_note_no_successor_is_awaited() {
        let world = new_world();
        let temp_project = TempProject::new("no_successor_wait");
        let mut test_actor = running_actor(&world, &temp_project);

        let started = runtime().block_on(async { test_actor.begin_successor_wait() });

        assert_eq!(started, SuccessorWaitOutcome::NotStarted);
    }

    #[test]
    fn an_expired_self_restart_note_is_dropped_without_a_wait() {
        let world = new_world();
        let temp_project = TempProject::new("expired_successor_wait");
        let mut test_actor = running_actor(&world, &temp_project);
        let long_ago = Instant::now()
            .checked_sub(Duration::from_secs(120))
            .unwrap_or_else(Instant::now);
        test_actor.note.expect(long_ago, Duration::from_secs(1));

        let started = runtime().block_on(async { test_actor.begin_successor_wait() });

        assert_eq!(started, SuccessorWaitOutcome::NotStarted);
        assert!(!test_actor.note.is_expected(Instant::now()));
    }

    #[test]
    fn a_crash_marker_means_the_editor_died_instead_of_restarting() {
        let world = new_world();
        let temp_project = TempProject::new("successor_crash_marker");
        let mut test_actor = running_actor(&world, &temp_project);
        let marker =
            crate::lifecycle::crash_diagnostics::crash_marker_path(&test_actor.project_dir());
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, b"crashed").unwrap();
        test_actor
            .note
            .expect(Instant::now(), Duration::from_secs(60));

        let started = runtime().block_on(async { test_actor.begin_successor_wait() });

        assert_eq!(started, SuccessorWaitOutcome::NotStarted);
        assert!(!test_actor.note.is_expected(Instant::now()));
    }

    #[test]
    fn a_successor_that_never_answers_is_a_crash_and_the_waiters_are_told() {
        let world = new_world();
        let temp_project = TempProject::new("successor_timeout");
        let mut test_actor = running_actor(&world, &temp_project);
        let (first, mut first_receive) = oneshot::channel();
        let (second, mut second_receive) = oneshot::channel();
        test_actor.successor_waiters.push(first);
        test_actor.successor_waiters.push(second);

        runtime().block_on(test_actor.on_successor_wait_finished(false));

        assert_eq!(test_actor.machine.state(), EditorState::Crashed);
        assert!(test_actor.successor_waiters.is_empty());
        for receive in [&mut first_receive, &mut second_receive] {
            let launch_error = receive.try_recv().unwrap().unwrap_err();
            assert_eq!(launch_error.kind, LaunchErrorKind::StartupTimeout);
            assert!(launch_error.message.contains("no successor answered"));
        }
    }

    #[test]
    fn a_caller_that_arrives_during_the_successor_wait_joins_it() {
        let world = new_world();
        let temp_project = TempProject::new("successor_join");
        let mut test_actor = running_actor(&world, &temp_project);
        let (first, _first_receive) = oneshot::channel();
        test_actor.successor_waiters.push(first);

        let (reply, _receive) = oneshot::channel();
        runtime().block_on(test_actor.ensure(reply));

        assert_eq!(test_actor.successor_waiters.len(), 2);
    }

    #[test]
    fn the_editor_epoch_changes_when_a_peer_is_replaced() {
        let world = new_world();
        let temp_project = TempProject::new("epoch");
        let mut test_actor = running_actor(&world, &temp_project);
        let before = test_actor.status().editor_epoch();
        runtime().block_on(test_actor.handle(Command::PeerReplaced));
        assert_ne!(test_actor.status().editor_epoch(), before);
    }

    #[test]
    fn a_panic_in_a_future_becomes_none() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let outcome = runtime.block_on(CatchUnwind(Box::pin(async {
            if true {
                panic!("boom");
            }
            5
        })));
        assert_eq!(outcome, None);
        let fine = runtime.block_on(CatchUnwind(Box::pin(async { 5 })));
        assert_eq!(fine, Some(5));
    }

    #[test]
    fn the_handle_reports_an_internal_error_when_the_actor_is_gone() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (command_sender, command_receiver) = mpsc::unbounded_channel();
        drop(command_receiver);
        let lifecycle_handle = LifecycleHandle {
            sender: command_sender,
            guest_port: Arc::new(AtomicU16::new(NO_GUEST_PORT)),
        };
        let launch_error = runtime
            .block_on(lifecycle_handle.ensure_editor())
            .unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::Internal);
        assert!(runtime.block_on(lifecycle_handle.status()).is_none());
    }

    #[test]
    fn a_reload_cancelled_after_the_assessment_lets_launches_go_on() {
        let (command_sender, mut command_receiver) = mpsc::unbounded_channel();
        let lifecycle_handle = LifecycleHandle {
            sender: command_sender,
            guest_port: Arc::new(AtomicU16::new(NO_GUEST_PORT)),
        };
        runtime().block_on(async {
            let reload = tokio::spawn(async move {
                let _launch_hold = lifecycle_handle.release_launches_on_drop();
                lifecycle_handle.prepare_config_reload().await;
            });
            assert!(matches!(
                command_receiver.recv().await,
                Some(Command::PrepareReload(_))
            ));
            reload.abort();
            assert!(reload.await.unwrap_err().is_cancelled());
        });
        assert!(matches!(
            command_receiver.try_recv(),
            Ok(Command::AbandonReload)
        ));
    }

    #[test]
    fn after_a_panic_every_request_is_answered_as_an_internal_error() {
        let world = new_world();
        let temp_project = TempProject::new("fault_requests");
        let mut test_actor = running_actor(&world, &temp_project);
        let (waiting_reply, mut waiting_receive) = oneshot::channel();
        test_actor.waiting.push(waiting_reply);

        test_actor.enter_fault();

        let launch_error = waiting_receive.try_recv().unwrap().unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::Internal);

        let (ensure_reply, mut ensure_receive) = oneshot::channel();
        let (restart_reply, mut restart_receive) = oneshot::channel();
        let (failed_reply, mut failed_receive) = oneshot::channel();
        let runtime = runtime();
        runtime.block_on(test_actor.dispatch(Command::Ensure(ensure_reply)));
        runtime.block_on(test_actor.dispatch(Command::Restart(restart_reply)));
        runtime.block_on(test_actor.dispatch(Command::RequestFailed {
            launch_generation: test_actor.machine.launch_generation(),
            reply: failed_reply,
        }));
        assert_eq!(
            ensure_receive.try_recv().unwrap().unwrap_err().kind,
            LaunchErrorKind::Internal
        );
        assert_eq!(
            restart_receive.try_recv().unwrap().unwrap_err().kind,
            LaunchErrorKind::Internal
        );
        assert_eq!(
            failed_receive.try_recv().unwrap().unwrap_err().kind,
            LaunchErrorKind::Internal
        );

        // A status query is dropped unanswered, which the handle reports as no answer.
        let (status_reply, mut status_receive) = oneshot::channel();
        runtime.block_on(test_actor.dispatch(Command::Status(status_reply)));
        assert!(status_receive.try_recv().is_err());

        // The state was not touched by any of it.
        assert_eq!(test_actor.machine.state(), EditorState::Running);
    }

    #[test]
    fn a_panic_in_a_child_task_is_reported_to_the_actor() {
        runtime().block_on(async {
            let (command_sender, mut command_receiver) = mpsc::unbounded_channel();
            spawn_supervised(command_sender, async {
                if true {
                    panic!("a child task panicked for the test");
                }
            });
            let command = command_receiver.recv().await;
            assert!(matches!(command, Some(Command::ChildTaskPanicked)));
        });
    }

    #[test]
    fn a_child_task_that_finishes_normally_reports_nothing() {
        runtime().block_on(async {
            let (command_sender, mut command_receiver) = mpsc::unbounded_channel();
            spawn_supervised(command_sender, async {});
            // The channel closes once the watching task has dropped its sender.
            assert!(command_receiver.recv().await.is_none());
        });
    }

    #[test]
    fn a_reported_child_panic_faults_the_actor() {
        let world = new_world();
        let temp_project = TempProject::new("fault_child_panic");
        let mut test_actor = running_actor(&world, &temp_project);
        let (waiting_reply, mut waiting_receive) = oneshot::channel();
        test_actor.waiting.push(waiting_reply);

        runtime().block_on(test_actor.dispatch(Command::ChildTaskPanicked));

        assert!(test_actor.is_faulted);
        let launch_error = waiting_receive.try_recv().unwrap().unwrap_err();
        assert_eq!(launch_error.kind, LaunchErrorKind::Internal);

        let (ensure_reply, mut ensure_receive) = oneshot::channel();
        runtime().block_on(test_actor.dispatch(Command::Ensure(ensure_reply)));
        assert_eq!(
            ensure_receive.try_recv().unwrap().unwrap_err().kind,
            LaunchErrorKind::Internal
        );
    }

    #[cfg(feature = "panic-injection")]
    #[test]
    fn an_injected_panic_in_a_handler_faults_the_actor() {
        let world = new_world();
        let temp_project = TempProject::new("fault_injected");
        let mut test_actor = running_actor(&world, &temp_project);
        crate::lifecycle::panic_injection::arm_for_this_thread();

        let (ensure_reply, mut ensure_receive) = oneshot::channel();
        runtime().block_on(test_actor.dispatch(Command::Ensure(ensure_reply)));

        assert!(test_actor.is_faulted);
        // The reply went away with the panicked handler, which the handle reports as an
        // internal error.
        assert!(ensure_receive.try_recv().is_err());

        let (later_reply, mut later_receive) = oneshot::channel();
        runtime().block_on(test_actor.dispatch(Command::Ensure(later_reply)));
        assert_eq!(
            later_receive.try_recv().unwrap().unwrap_err().kind,
            LaunchErrorKind::Internal
        );
    }

    #[test]
    fn a_faulted_actor_ignores_the_tick() {
        let world = new_world();
        let temp_project = TempProject::new("fault_tick");
        let mut test_actor = running_actor(&world, &temp_project);
        test_actor.enter_fault();
        test_actor.next_poll_at = Instant::now();
        let before = test_actor.next_poll_at;

        runtime().block_on(test_actor.guarded_tick());

        assert_eq!(test_actor.next_poll_at, before);
        assert_eq!(test_actor.machine.state(), EditorState::Running);
    }

    #[test]
    fn a_faulted_actor_still_closes_what_it_launched_and_records_survivors() {
        let world = new_world();
        let temp_project = TempProject::new("fault_exit");
        let mut test_actor = running_actor(&world, &temp_project);
        let pid = owned_pid(&test_actor);
        // A half written state: it says the editor was attached, not launched.
        test_actor.machine.readopt_as_attached();
        assert_eq!(test_actor.machine.ownership(), Ownership::Attached);
        // The process does not go away, so the exit path has a survivor to record.
        world.borrow_mut().is_stubborn = true;
        test_actor.enter_fault();

        let (reply, mut receive) = oneshot::channel();
        runtime().block_on(test_actor.dispatch(Command::ShutdownForExit(reply)));

        assert!(receive.try_recv().is_ok());
        assert_eq!(world.borrow().kills, vec![pid]);
        assert!(survivor_entries(&test_actor)
            .iter()
            .any(|(_, survivor_pid)| *survivor_pid == pid));
    }

    #[test]
    fn an_attached_editor_is_left_alone_by_a_faulted_actor() {
        let world = new_world();
        let temp_project = TempProject::new("fault_attached");
        let mut test_actor = new_actor(&world, &temp_project);
        test_actor
            .machine
            .apply_decided(StateEvent::PeerVerified)
            .unwrap();
        test_actor.enter_fault();

        let (reply, mut receive) = oneshot::channel();
        runtime().block_on(test_actor.dispatch(Command::Stop(reply)));

        assert!(receive.try_recv().is_ok());
        assert!(world.borrow().kills.is_empty());
    }

    #[test]
    fn a_launch_script_is_held_from_the_start_until_its_path_changes_or_the_bridge_exits() {
        let temp_project = TempProject::new("script_hold");
        let world = new_world();
        world.borrow_mut().is_launch_script = true;
        let mut bridge_config = test_config(&temp_project);
        bridge_config.editor_path = "first.bat".to_owned();
        let (mut test_actor, _handle): (TestActor, _) = LifecycleActor::with_platform(
            bridge_config.clone(),
            FakeProcesses(Rc::clone(&world)),
            FakeLauncher(Rc::clone(&world)),
        );
        assert_eq!(world.borrow().held_scripts, ["first.bat"]);

        test_actor.begin_launch(false).unwrap();
        assert_eq!(world.borrow().held_scripts, ["first.bat"]);

        test_actor.on_reload_applied(bridge_config.clone());
        assert_eq!(world.borrow().held_scripts, ["first.bat"]);

        bridge_config.editor_path = "second.bat".to_owned();
        test_actor.on_reload_applied(bridge_config);
        assert_eq!(world.borrow().held_scripts, ["second.bat"]);

        test_actor.stop_at_exit();
        assert!(world.borrow().held_scripts.is_empty());
    }
}
