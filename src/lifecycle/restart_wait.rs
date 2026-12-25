//! Waiting for an editor restart: the note that the editor is expected to restart itself,
//! the peer-replacement counter, and the two-stage wait of a restart request.

use std::time::{Duration, Instant};

use serde_json::Value;

/// Interval between two restart-status queries.
pub(crate) const STATUS_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Time the editor gets to start closing once the restart was accepted, on top of its own
/// close deadline.
pub(crate) const CLOSE_DEADLINE_MARGIN: Duration = Duration::from_secs(30);

/// Deadline reset once the editor reports that its exit has started.
pub(crate) const EXIT_STARTED_DEADLINE: Duration = Duration::from_secs(60);

/// Timeout of one restart-status query.
pub(crate) const STATUS_QUERY_TIMEOUT: Duration = Duration::from_secs(5);

/// The editor close deadline assumed when the editor did not report one.
pub(crate) const DEFAULT_CLOSE_DEADLINE: Duration = Duration::from_secs(60);

/// Key of the success flag in a UAIP payload.
const SUCCESS_KEY: &str = "Success";

/// Key of the result object in a UAIP payload.
const RESULT_KEY: &str = "Result";

/// Key of the error code in a failed UAIP payload.
const ERROR_CODE_KEY: &str = "ErrorCode";

/// Key of the editor process id in a UAIP result.
const PROCESS_ID_KEY: &str = "ProcessId";

/// Key of the restart attempt id in an accepted `RestartEditor` result.
const ATTEMPT_ID_KEY: &str = "AttemptId";

/// Key of the editor's close deadline, in seconds, in an accepted `RestartEditor` result.
const CLOSE_DEADLINE_SECONDS_KEY: &str = "CloseDeadlineSeconds";

/// Key of the attempt state in a restart-status result.
const STATE_KEY: &str = "State";

/// Attempt state the editor reports when it declined the restart.
const STATE_DECLINED: &str = "Declined";

/// Attempt state the editor reports when its exit has started.
const STATE_EXIT_STARTED: &str = "ExitStarted";

/// Error code of a request for an unknown attempt.
const ERROR_NOT_FOUND: &str = "NotFound";

/// Error code of a request a safety policy refused.
const ERROR_POLICY_VIOLATION: &str = "PolicyViolation";

/// Error code of a request that needs a capability the session lacks.
const ERROR_CAPABILITY_NOT_AVAILABLE: &str = "CapabilityNotAvailable";

/// Error code of a request for a command the editor does not have.
const ERROR_COMMAND_NOT_FOUND: &str = "CommandNotFound";

/// Error code of a request the editor cannot serve in this environment or edition.
const ERROR_ABILITY_UNAVAILABLE: &str = "AbilityUnavailable";

/// Error code of a request for an operation the target does not support.
const ERROR_UNSUPPORTED_OPERATION: &str = "UnsupportedOperation";

/// Error code of a request whose arguments are invalid.
const ERROR_INVALID_PARAMS: &str = "InvalidParams";

/// Error code of a request the current state forbids.
const ERROR_NOT_ALLOWED: &str = "NotAllowed";

/// Error code of a request that collides with something that exists.
const ERROR_CONFLICT: &str = "Conflict";

/// Error code of a failure inside the editor's plugin.
const ERROR_INTERNAL_ERROR: &str = "InternalError";

/// Error code of a request without valid credentials.
const ERROR_UNAUTHENTICATED: &str = "Unauthenticated";

/// A record that the editor is about to replace itself (a restart the editor does on its
/// own), so that the port going down is not read as a crash.
#[derive(Debug, Default)]
pub(crate) struct SelfRestartNote {
    /// The moment the expectation ends; `None` when nothing is expected.
    deadline: Option<Instant>,
}

impl SelfRestartNote {
    /// A note that expects nothing.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Expect a restart until `now + window`.
    pub(crate) fn expect(&mut self, now: Instant, window: Duration) {
        self.deadline = Some(now + window);
    }

    /// Push the deadline out. Only a note that is still valid can be extended: an expired
    /// note must not come back to life.
    pub(crate) fn extend(&mut self, now: Instant, window: Duration) {
        if self.is_expected(now) {
            self.deadline = Some(now + window);
        }
    }

    /// Withdraw the note.
    pub(crate) fn cancel(&mut self) {
        self.deadline = None;
    }

    /// Whether a restart is expected at `now`.
    pub(crate) fn is_expected(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now < deadline)
    }
}

/// Counts how many times a different process took over the port, so that a waiter can tell
/// that its editor was replaced while it waited.
#[derive(Debug, Default)]
pub(crate) struct PeerReplacementCounter {
    /// How many replacements have been seen.
    generation: u64,
}

impl PeerReplacementCounter {
    /// The current count.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// A different process answered where another one did.
    pub(crate) fn on_peer_replaced(&mut self) {
        self.generation += 1;
    }
}

/// What the editor said about the restart it was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RestartStatus {
    /// The editor accepted the request and has not started to exit.
    Pending,

    /// The editor started to exit.
    ExitStarted,

    /// The editor declined the restart.
    Declined,

    /// The editor does not know the request.
    NotFound,

    /// A different process answered: the successor.
    Successor,

    /// No usable answer this time.
    NoAnswer,
}

/// What stage one of the wait decides after a status answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StageOneStep {
    /// Keep polling.
    Continue,

    /// Stage one is over; continue with the port wait.
    PortGoesDown,

    /// The editor declined; withdraw the self-restart note and report.
    Declined,

    /// The request is unknown; report "unconfirmed".
    Unconfirmed,

    /// The deadline passed.
    TimedOut,
}

/// The deadline arithmetic and decisions of stage one (polling the restart status).
#[derive(Debug)]
pub(crate) struct StageOne {
    /// The moment the wait gives up.
    deadline: Instant,

    /// Whether the editor already reported that its exit has started.
    has_exit_started: bool,
}

impl StageOne {
    /// Start waiting at `now` for an editor whose close deadline is `close_deadline`.
    pub(crate) fn new(now: Instant, close_deadline: Duration) -> Self {
        Self {
            deadline: now + close_deadline + CLOSE_DEADLINE_MARGIN,
            has_exit_started: false,
        }
    }

    /// The current deadline.
    pub(crate) fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Fold one answer in.
    pub(crate) fn step(&mut self, now: Instant, restart_status: &RestartStatus) -> StageOneStep {
        match restart_status {
            RestartStatus::Declined => return StageOneStep::Declined,
            RestartStatus::NotFound => return StageOneStep::Unconfirmed,
            RestartStatus::Successor => return StageOneStep::PortGoesDown,
            RestartStatus::ExitStarted => {
                // Only the first report counts: the exit budget is counted from then.
                if !self.has_exit_started {
                    self.has_exit_started = true;
                    self.deadline = now + EXIT_STARTED_DEADLINE;
                }
            }
            RestartStatus::Pending | RestartStatus::NoAnswer => {}
        }
        if now >= self.deadline {
            StageOneStep::TimedOut
        } else {
            StageOneStep::Continue
        }
    }
}

/// What the editor's accepted `RestartEditor` answer says about the attempt it scheduled.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AcceptedRestart {
    /// Identifies the attempt in later status queries.
    pub(crate) attempt_id: String,

    /// Process id of the editor that accepted the attempt, when the answer carried one. Used
    /// only to tell that a different process is answering.
    pub(crate) process_id: Option<Value>,

    /// How long the editor allows itself to close before it declines the attempt.
    pub(crate) close_deadline: Duration,
}

/// The process id of a payload when it is id-shaped (a number or a string), else `None`.
fn read_process_id(data: &Value) -> Option<Value> {
    match data.get(PROCESS_ID_KEY) {
        Some(id @ (Value::Number(_) | Value::String(_))) => Some(id.clone()),
        _ => None,
    }
}

/// Read the attempt out of the UAIP payload of a `RestartEditor` answer. `None` when the
/// editor refused, or answered without an attempt id (an editor that predates attempt
/// tracking), in which case the caller returns the answer at once.
pub(crate) fn read_accepted_restart(payload: &Value) -> Option<AcceptedRestart> {
    if payload.get(SUCCESS_KEY) != Some(&Value::Bool(true)) {
        return None;
    }
    let data = payload.get(RESULT_KEY).filter(|data| data.is_object())?;
    let attempt_id = data
        .get(ATTEMPT_ID_KEY)?
        .as_str()
        .filter(|id| !id.is_empty())?;
    let close_deadline = data
        .get(CLOSE_DEADLINE_SECONDS_KEY)
        .and_then(Value::as_f64)
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map_or(DEFAULT_CLOSE_DEADLINE, Duration::from_secs_f64);
    Some(AcceptedRestart {
        attempt_id: attempt_id.to_owned(),
        process_id: read_process_id(data),
        close_deadline,
    })
}

/// How one status query ended, in the terms the wait loop acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueryKind {
    /// The editor reported on the attempt (the state is meaningful).
    Report,

    /// The editor does not know the attempt.
    NotFound,

    /// The query failed in a way that says nothing about the restart; ask again.
    Transient,

    /// Asking again cannot succeed (denied, refused as it is, or the command does not exist).
    Unavailable,
}

/// The loop's reading of one status answer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RestartQuery {
    /// Which outcome the answer amounts to.
    pub(crate) kind: QueryKind,

    /// Process id the answering editor reported, when it reported one.
    pub(crate) process_id: Option<Value>,

    /// The attempt's state as the editor wrote it.
    pub(crate) state: Option<String>,

    /// The editor's `Result` object, copied verbatim for the fields that are passed through.
    pub(crate) data: Option<Value>,
}

impl RestartQuery {
    /// A query of the given kind that carries nothing else.
    fn bare(query_kind: QueryKind) -> Self {
        Self {
            kind: query_kind,
            process_id: None,
            state: None,
            data: None,
        }
    }

    /// The query itself failed (transport error or unreadable answer).
    pub(crate) fn transient() -> Self {
        Self::bare(QueryKind::Transient)
    }

    /// Reduce this answer to what stage one decides on. `None` when the query cannot be made
    /// at all. A different process answering is the successor, whatever else it said.
    pub(crate) fn status_for(&self, accepted_restart: &AcceptedRestart) -> Option<RestartStatus> {
        if self.kind == QueryKind::Unavailable {
            return None;
        }
        let other_process_answered = self.kind != QueryKind::Transient
            && accepted_restart.process_id.is_some()
            && self.process_id.is_some()
            && self.process_id != accepted_restart.process_id;
        Some(if other_process_answered {
            RestartStatus::Successor
        } else {
            match (self.kind, self.state.as_deref()) {
                (QueryKind::NotFound, _) => RestartStatus::NotFound,
                (QueryKind::Report, Some(STATE_DECLINED)) => RestartStatus::Declined,
                (QueryKind::Report, Some(STATE_EXIT_STARTED)) => RestartStatus::ExitStarted,
                (QueryKind::Report, _) => RestartStatus::Pending,
                _ => RestartStatus::NoAnswer,
            }
        })
    }
}

/// Read the UAIP payload of a status answer. Only the transport-wide error classes are read;
/// the editor's own vocabulary stays the editor's.
pub(crate) fn read_restart_query(payload: Option<&Value>) -> RestartQuery {
    let Some(payload) = payload else {
        return RestartQuery::transient();
    };
    let data = payload.get(RESULT_KEY);
    let process_id = data.and_then(read_process_id);
    if payload.get(SUCCESS_KEY) == Some(&Value::Bool(true)) {
        let object = data.filter(|data| data.is_object());
        return RestartQuery {
            kind: QueryKind::Report,
            process_id,
            state: object
                .and_then(|data| data.get(STATE_KEY))
                .and_then(Value::as_str)
                .map(str::to_owned),
            data: object.cloned(),
        };
    }
    match payload.get(ERROR_CODE_KEY).and_then(Value::as_str) {
        Some(ERROR_NOT_FOUND) => RestartQuery {
            process_id,
            ..RestartQuery::bare(QueryKind::NotFound)
        },
        // Codes that say the same request is not to be sent again.
        Some(
            ERROR_POLICY_VIOLATION
            | ERROR_CAPABILITY_NOT_AVAILABLE
            | ERROR_COMMAND_NOT_FOUND
            | ERROR_ABILITY_UNAVAILABLE
            | ERROR_UNSUPPORTED_OPERATION
            | ERROR_INVALID_PARAMS
            | ERROR_NOT_ALLOWED
            | ERROR_CONFLICT
            | ERROR_INTERNAL_ERROR
            | ERROR_UNAUTHENTICATED,
        ) => RestartQuery::bare(QueryKind::Unavailable),
        // TooManyRequests and any other failure that does not say what became of the attempt:
        // ask again until the wait runs out. Timeout belongs here too, although callers do not
        // generally resend after it: this query only reads the state, so sending it again has no
        // side effect, and an editor that is closing may time out before its successor can be
        // confirmed.
        _ => RestartQuery::transient(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn accepted_restart_with(process_id: Option<Value>) -> AcceptedRestart {
        AcceptedRestart {
            attempt_id: "a1".to_owned(),
            process_id,
            close_deadline: DEFAULT_CLOSE_DEADLINE,
        }
    }

    #[test]
    fn an_accepted_answer_names_the_attempt_and_its_deadline() {
        let payload = json!({"Success": true, "Result": {
            "AttemptId": "a1", "ProcessId": 42, "CloseDeadlineSeconds": 12.5}});
        let accepted = read_accepted_restart(&payload).unwrap();
        assert_eq!(accepted.attempt_id, "a1");
        assert_eq!(accepted.process_id, Some(json!(42)));
        assert_eq!(accepted.close_deadline, Duration::from_secs_f64(12.5));
    }

    #[test]
    fn a_missing_or_unusable_deadline_falls_back_to_the_default() {
        for deadline in [json!(null), json!(0), json!(-3), json!("soon")] {
            let payload = json!({"Success": true, "Result": {
                "AttemptId": "a1", "CloseDeadlineSeconds": deadline}});
            let accepted = read_accepted_restart(&payload).unwrap();
            assert_eq!(accepted.close_deadline, DEFAULT_CLOSE_DEADLINE);
        }
    }

    #[test]
    fn an_answer_without_an_attempt_is_not_followed() {
        assert!(read_accepted_restart(&json!({"Success": false})).is_none());
        assert!(read_accepted_restart(&json!({"Success": true})).is_none());
        assert!(read_accepted_restart(&json!({"Success": true, "Result": {}})).is_none());
        assert!(
            read_accepted_restart(&json!({"Success": true, "Result": {"AttemptId": ""}})).is_none()
        );
    }

    #[test]
    fn a_process_id_must_be_a_number_or_a_string() {
        let payload = json!({"Success": true, "Result": {"AttemptId": "a", "ProcessId": true}});
        assert_eq!(read_accepted_restart(&payload).unwrap().process_id, None);
        let payload = json!({"Success": true, "Result": {"AttemptId": "a", "ProcessId": "7"}});
        assert_eq!(
            read_accepted_restart(&payload).unwrap().process_id,
            Some(json!("7"))
        );
    }

    #[test]
    fn a_report_carries_the_state_and_the_result_object() {
        let payload = json!({"Success": true, "Result": {"State": "ExitStarted", "ProcessId": 1}});
        let restart_query = read_restart_query(Some(&payload));
        assert_eq!(restart_query.kind, QueryKind::Report);
        assert_eq!(restart_query.state.as_deref(), Some("ExitStarted"));
        assert_eq!(restart_query.process_id, Some(json!(1)));
        assert!(restart_query.data.is_some());
    }

    #[test]
    fn the_transport_wide_errors_are_told_apart() {
        let kind = |code: &str| {
            read_restart_query(Some(&json!({"Success": false, "ErrorCode": code}))).kind
        };
        assert_eq!(kind("NotFound"), QueryKind::NotFound);
        for code in [
            "CommandNotFound",
            "InvalidParams",
            "Unauthenticated",
            "CapabilityNotAvailable",
            "PolicyViolation",
            "AbilityUnavailable",
            "UnsupportedOperation",
            "NotAllowed",
            "Conflict",
            "InternalError",
        ] {
            assert_eq!(kind(code), QueryKind::Unavailable, "{code}");
        }
        for code in [
            "PreconditionFailed",
            "TooManyRequests",
            "ExecutionFailed",
            "Timeout",
            "ModalDialogPending",
            "Whatever",
        ] {
            assert_eq!(kind(code), QueryKind::Transient, "{code}");
        }
        assert_eq!(read_restart_query(None).kind, QueryKind::Transient);
    }

    #[test]
    fn a_state_maps_to_the_status_stage_one_acts_on() {
        let accepted_restart = accepted_restart_with(Some(json!(1)));
        let report = |state: &str| RestartQuery {
            kind: QueryKind::Report,
            process_id: Some(json!(1)),
            state: Some(state.to_owned()),
            data: None,
        };
        assert_eq!(
            report("Declined").status_for(&accepted_restart),
            Some(RestartStatus::Declined)
        );
        assert_eq!(
            report("ExitStarted").status_for(&accepted_restart),
            Some(RestartStatus::ExitStarted)
        );
        assert_eq!(
            report("Scheduled").status_for(&accepted_restart),
            Some(RestartStatus::Pending)
        );
        assert_eq!(
            RestartQuery::transient().status_for(&accepted_restart),
            Some(RestartStatus::NoAnswer)
        );
        assert_eq!(
            RestartQuery::bare(QueryKind::NotFound).status_for(&accepted_restart),
            Some(RestartStatus::NotFound)
        );
        assert_eq!(
            RestartQuery::bare(QueryKind::Unavailable).status_for(&accepted_restart),
            None
        );
    }

    #[test]
    fn a_different_process_answering_is_the_successor_even_for_a_declined_report() {
        let accepted_restart = accepted_restart_with(Some(json!(1)));
        let restart_query = RestartQuery {
            kind: QueryKind::Report,
            process_id: Some(json!(2)),
            state: Some("Declined".to_owned()),
            data: None,
        };
        assert_eq!(
            restart_query.status_for(&accepted_restart),
            Some(RestartStatus::Successor)
        );
        let not_found = RestartQuery {
            kind: QueryKind::NotFound,
            process_id: Some(json!(2)),
            state: None,
            data: None,
        };
        assert_eq!(
            not_found.status_for(&accepted_restart),
            Some(RestartStatus::Successor)
        );
    }

    #[test]
    fn without_both_process_ids_no_successor_is_concluded() {
        let restart_query = RestartQuery {
            kind: QueryKind::Report,
            process_id: Some(json!(2)),
            state: Some("Scheduled".to_owned()),
            data: None,
        };
        assert_eq!(
            restart_query.status_for(&accepted_restart_with(None)),
            Some(RestartStatus::Pending)
        );
        let silent = RestartQuery {
            process_id: None,
            ..restart_query.clone()
        };
        assert_eq!(
            silent.status_for(&accepted_restart_with(Some(json!(1)))),
            Some(RestartStatus::Pending)
        );
    }

    #[test]
    fn the_exit_budget_is_counted_from_the_first_exit_report_only() {
        let start = Instant::now();
        let mut stage_one = StageOne::new(start, DEFAULT_CLOSE_DEADLINE);
        let first = start + Duration::from_secs(10);
        stage_one.step(first, &RestartStatus::ExitStarted);
        assert_eq!(stage_one.deadline(), first + EXIT_STARTED_DEADLINE);
        stage_one.step(first + Duration::from_secs(20), &RestartStatus::ExitStarted);
        assert_eq!(stage_one.deadline(), first + EXIT_STARTED_DEADLINE);
    }

    #[test]
    fn a_note_expires_and_cannot_be_revived_by_extend() {
        let start = Instant::now();
        let mut self_restart_note = SelfRestartNote::new();
        assert!(!self_restart_note.is_expected(start));
        self_restart_note.expect(start, Duration::from_secs(10));
        assert!(self_restart_note.is_expected(start + Duration::from_secs(5)));
        self_restart_note.extend(start + Duration::from_secs(5), Duration::from_secs(10));
        assert!(self_restart_note.is_expected(start + Duration::from_secs(12)));
        assert!(!self_restart_note.is_expected(start + Duration::from_secs(16)));
        self_restart_note.extend(start + Duration::from_secs(20), Duration::from_secs(10));
        assert!(!self_restart_note.is_expected(start + Duration::from_secs(21)));
        self_restart_note.expect(start, Duration::from_secs(10));
        self_restart_note.cancel();
        assert!(!self_restart_note.is_expected(start));
    }

    #[test]
    fn the_replacement_counter_counts() {
        let mut peer_replacement_counter = PeerReplacementCounter::default();
        assert_eq!(peer_replacement_counter.generation(), 0);
        peer_replacement_counter.on_peer_replaced();
        assert_eq!(peer_replacement_counter.generation(), 1);
    }

    #[test]
    fn stage_one_starts_with_the_close_deadline_plus_margin() {
        let start = Instant::now();
        let stage_one = StageOne::new(start, DEFAULT_CLOSE_DEADLINE);
        assert_eq!(stage_one.deadline(), start + Duration::from_secs(90));
    }

    #[test]
    fn stage_one_resets_the_deadline_when_the_exit_starts() {
        let start = Instant::now();
        let mut stage_one = StageOne::new(start, DEFAULT_CLOSE_DEADLINE);
        let later = start + Duration::from_secs(80);
        assert_eq!(
            stage_one.step(later, &RestartStatus::ExitStarted),
            StageOneStep::Continue
        );
        assert_eq!(stage_one.deadline(), later + EXIT_STARTED_DEADLINE);
        assert_eq!(
            stage_one.step(later + Duration::from_secs(61), &RestartStatus::Pending),
            StageOneStep::TimedOut
        );
    }

    #[test]
    fn stage_one_ends_on_the_terminal_answers() {
        let start = Instant::now();
        let mut stage_one = StageOne::new(start, DEFAULT_CLOSE_DEADLINE);
        assert_eq!(
            stage_one.step(start, &RestartStatus::Declined),
            StageOneStep::Declined
        );
        assert_eq!(
            stage_one.step(start, &RestartStatus::NotFound),
            StageOneStep::Unconfirmed
        );
        assert_eq!(
            stage_one.step(start, &RestartStatus::Successor),
            StageOneStep::PortGoesDown
        );
        assert_eq!(
            stage_one.step(start, &RestartStatus::NoAnswer),
            StageOneStep::Continue
        );
    }
}
