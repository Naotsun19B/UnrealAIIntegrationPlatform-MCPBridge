//! Health monitoring decisions: how often to poll, when polling is suppressed by a request
//! in flight, and what a poll concludes. All of it is pure so that it can be tested without
//! an editor; the actor supplies the observations.

use std::time::{Duration, Instant};

use super::state::StateEvent;

/// Longest gap between two polls.
const MAX_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// How far the poll backoff doubles at most.
const MAX_BACKOFF_EXPONENT: u32 = 16;

/// Extra time on top of the longest named timeout before a request in flight stops
/// suppressing polls.
const SUPPRESSION_MARGIN: Duration = Duration::from_secs(60);

/// The gap before the next poll: the base interval doubled per consecutive unresponsive
/// poll, capped.
pub(crate) fn poll_interval(base_interval: Duration, consecutive_unresponsive: u32) -> Duration {
    let exponent = consecutive_unresponsive.min(MAX_BACKOFF_EXPONENT);
    base_interval
        .saturating_mul(2u32.pow(exponent))
        .min(MAX_POLL_INTERVAL)
}

/// How long a request in flight suppresses polling before the suppression is considered
/// stale.
pub(crate) fn suppression_limit(
    named_timeout_max: Duration,
    inflight_suppression_max: Duration,
) -> Duration {
    (named_timeout_max + SUPPRESSION_MARGIN).max(inflight_suppression_max)
}

/// Whether the lift of a stale suppression still has to be announced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum LiftNoticeState {
    /// A lift happened since the last call and was not announced yet.
    Due,

    /// There is nothing to announce.
    NotDue,
}

/// Counts requests in flight and remembers when a stale suppression was lifted.
#[derive(Debug)]
pub(crate) struct InFlightTracker {
    /// How many requests are in flight.
    in_flight: u32,

    /// When the oldest request of the current window started.
    first_started_at: Option<Instant>,

    /// When a stale suppression was lifted, if one was.
    suppression_expired_at: Option<Instant>,

    /// The lift of the current window was already announced.
    is_lift_announced: bool,

    /// A lift happened that has not been announced yet.
    is_lift_unannounced: bool,
}

impl InFlightTracker {
    /// A tracker with nothing in flight.
    pub(crate) fn new() -> Self {
        Self {
            in_flight: 0,
            first_started_at: None,
            suppression_expired_at: None,
            is_lift_announced: false,
            is_lift_unannounced: false,
        }
    }

    /// A request started.
    pub(crate) fn request_started(&mut self, now: Instant) {
        if self.in_flight == 0 {
            self.first_started_at = Some(now);
            self.is_lift_announced = false;
        }
        self.in_flight += 1;
    }

    /// A request finished (successfully or not).
    pub(crate) fn request_finished(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if self.in_flight == 0 {
            self.first_started_at = None;
            self.is_lift_announced = false;
            self.is_lift_unannounced = false;
        }
    }

    /// How many requests are in flight.
    #[cfg(test)]
    pub(crate) fn in_flight(&self) -> u32 {
        self.in_flight
    }

    /// Whether polling is suppressed now. After the limit passes, the suppression lifts and
    /// the moment is recorded once, so that the idle reference time starts there.
    pub(crate) fn is_suppressing(&mut self, now: Instant, limit: Duration) -> bool {
        let Some(started) = self.first_started_at else {
            return false;
        };
        if self.in_flight == 0 {
            return false;
        }
        if now.saturating_duration_since(started) < limit {
            return true;
        }
        if self.suppression_expired_at.is_none() {
            self.suppression_expired_at = Some(started + limit);
        }
        if !self.is_lift_announced {
            self.is_lift_announced = true;
            self.is_lift_unannounced = true;
        }
        false
    }

    /// Whether a stale suppression was lifted since the last call. `Due` once per in-flight
    /// window, so that the caller can log the lift a single time.
    pub(crate) fn take_lift_notice(&mut self) -> LiftNoticeState {
        if std::mem::take(&mut self.is_lift_unannounced) {
            LiftNoticeState::Due
        } else {
            LiftNoticeState::NotDue
        }
    }

    /// The moment a stale suppression was lifted, if one was.
    pub(crate) fn suppression_expired_at(&self) -> Option<Instant> {
        self.suppression_expired_at
    }

    /// Forget the recorded lift (a new healthy answer made it moot).
    pub(crate) fn clear_suppression_expiry(&mut self) {
        self.suppression_expired_at = None;
    }
}

impl Default for InFlightTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// The later of the last healthy answer and the lift of a stale suppression. The
/// unresponsive timeout counts from here, so a long request does not make the editor look
/// silent the moment it finishes.
pub(crate) fn health_reference_time(
    last_healthy_at: Option<Instant>,
    suppression_expired_at: Option<Instant>,
) -> Option<Instant> {
    match (last_healthy_at, suppression_expired_at) {
        (Some(healthy), Some(expired)) => Some(healthy.max(expired)),
        (healthy, expired) => healthy.or(expired),
    }
}

/// What the poll observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PollObservation {
    /// Whether something listens on the port.
    pub(crate) is_port_listening: bool,

    /// Whether the ping was answered.
    pub(crate) is_ping_ok: bool,

    /// Whether a crash marker exists (read only when the port is down and the bridge has a
    /// stake in the editor).
    pub(crate) has_crash_marker: bool,

    /// Whether a self-restart note is valid.
    pub(crate) is_self_restart_expected: bool,

    /// Whether the bridge owns a process it launched and that process still runs.
    pub(crate) is_owned_process_alive: bool,

    /// Whether the bridge has no stake (ownership NONE).
    pub(crate) has_no_ownership: bool,

    /// Whether the bridge attached to an editor it did not launch.
    pub(crate) is_attached: bool,

    /// Whether the state is UNRESPONSIVE (as opposed to RUNNING).
    pub(crate) is_unresponsive: bool,

    /// Whether the last healthy answer (or the lift of a stale suppression) is more recent
    /// than the unresponsive timeout, so that one missed ping is not evidence of anything.
    pub(crate) is_within_unresponsive_grace: bool,
}

/// Whether silence for `elapsed` since the reference time is still within the grace period.
/// Without a reference time nothing is credited, so the grace has already passed.
pub(crate) fn is_within_unresponsive_grace(
    now: Instant,
    reference: Option<Instant>,
    threshold: Duration,
) -> bool {
    reference.is_some_and(|reference| now.saturating_duration_since(reference) < threshold)
}

/// What the process table said about the listeners on the port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ListenerSnapshot {
    /// Whether the lookup itself worked.
    pub(crate) is_lookup_successful: bool,

    /// The process id when exactly one process listens.
    pub(crate) sole_listener: Option<u32>,
}

/// Whether a peer that answered the ping may still be used without checking its identity
/// again. A table that lists no single listener counts as a change when a listener was
/// recorded, and a failed lookup keeps a peer the bridge did not launch (it cannot be
/// checked any better) but never the bridge's own process.
pub(crate) fn is_verified_listener_unchanged(
    verified_listener: Option<u32>,
    current: ListenerSnapshot,
    is_own_process_expected: bool,
) -> bool {
    let Some(verified) = verified_listener else {
        // Nothing was recorded: check again as soon as the table names a single listener.
        return current.sole_listener.is_none();
    };
    if !current.is_lookup_successful {
        return !is_own_process_expected;
    }
    current.sole_listener == Some(verified)
}

/// What a poll concludes. `None` means "nothing to write".
pub(crate) fn conclude_poll(poll_observation: PollObservation) -> Option<StateEvent> {
    if poll_observation.has_no_ownership {
        return None;
    }
    if poll_observation.is_port_listening {
        if poll_observation.is_ping_ok {
            return Some(StateEvent::PingAnswered);
        }
        if poll_observation.is_within_unresponsive_grace {
            // A running editor inside its grace period stays as it is; an unresponsive one
            // keeps counting for the backoff.
            return poll_observation
                .is_unresponsive
                .then_some(StateEvent::PingSilent);
        }
        return Some(StateEvent::PingSilent);
    }
    if poll_observation.has_crash_marker {
        return Some(StateEvent::PortDownCrashed);
    }
    if poll_observation.is_self_restart_expected {
        return Some(StateEvent::PortDownAwaitingSuccessor);
    }
    if poll_observation.is_attached {
        // An attached editor that vanished is not ours to call crashed; it may simply have
        // been closed. Keep it unresponsive until the next request settles it.
        return Some(StateEvent::PortDownAwaitingSuccessor);
    }
    if poll_observation.is_owned_process_alive {
        return Some(StateEvent::PortDownCrashed);
    }
    Some(StateEvent::PortDownGone)
}

/// Whether a restart is allowed now: at most three in the last minute.
#[derive(Debug, Default)]
pub(crate) struct RestartRateLimiter {
    /// When the restarts inside the window were attempted.
    recent: Vec<Instant>,
}

impl RestartRateLimiter {
    /// Restarts allowed in the window.
    pub(crate) const MAX_RESTARTS: usize = 3;

    /// Length of the window.
    pub(crate) const WINDOW: Duration = Duration::from_secs(60);

    /// Record an attempt. `LimitReached` when the limit is already reached (the attempt is
    /// not counted then).
    pub(crate) fn try_record(&mut self, now: Instant) -> RestartRecordOutcome {
        self.recent
            .retain(|at| now.saturating_duration_since(*at) < Self::WINDOW);
        if self.recent.len() >= Self::MAX_RESTARTS {
            return RestartRecordOutcome::LimitReached;
        }
        self.recent.push(now);
        RestartRecordOutcome::Recorded
    }
}

/// Result of recording a restart attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum RestartRecordOutcome {
    /// The attempt was counted.
    Recorded,

    /// The limit was already reached, so the attempt was not counted.
    LimitReached,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An observation in which nothing is true.
    fn observation() -> PollObservation {
        PollObservation {
            is_port_listening: false,
            is_ping_ok: false,
            has_crash_marker: false,
            is_self_restart_expected: false,
            is_owned_process_alive: false,
            has_no_ownership: false,
            is_attached: false,
            is_unresponsive: false,
            is_within_unresponsive_grace: false,
        }
    }

    #[test]
    fn the_interval_doubles_and_is_capped() {
        let base_interval = Duration::from_secs(5);
        assert_eq!(poll_interval(base_interval, 0), Duration::from_secs(5));
        assert_eq!(poll_interval(base_interval, 1), Duration::from_secs(10));
        assert_eq!(poll_interval(base_interval, 3), Duration::from_secs(40));
        assert_eq!(poll_interval(base_interval, 4), Duration::from_secs(60));
        assert_eq!(poll_interval(base_interval, 1000), Duration::from_secs(60));
    }

    #[test]
    fn the_suppression_limit_is_the_larger_bound() {
        assert_eq!(
            suppression_limit(Duration::from_secs(300), Duration::from_secs(100)),
            Duration::from_secs(360)
        );
        assert_eq!(
            suppression_limit(Duration::from_secs(10), Duration::from_secs(900)),
            Duration::from_secs(900)
        );
    }

    #[test]
    fn a_stale_suppression_lifts_and_is_recorded_once() {
        let start = Instant::now();
        let mut in_flight_tracker = InFlightTracker::new();
        in_flight_tracker.request_started(start);
        let limit = Duration::from_secs(10);
        assert!(in_flight_tracker.is_suppressing(start + Duration::from_secs(5), limit));
        assert!(!in_flight_tracker.is_suppressing(start + Duration::from_secs(20), limit));
        assert_eq!(
            in_flight_tracker.suppression_expired_at(),
            Some(start + limit)
        );
        assert!(!in_flight_tracker.is_suppressing(start + Duration::from_secs(30), limit));
        assert_eq!(
            in_flight_tracker.suppression_expired_at(),
            Some(start + limit)
        );
        in_flight_tracker.request_finished();
        assert_eq!(in_flight_tracker.in_flight(), 0);
    }

    #[test]
    fn the_reference_time_is_the_later_one() {
        let early = Instant::now();
        let late = early + Duration::from_secs(5);
        assert_eq!(health_reference_time(Some(early), Some(late)), Some(late));
        assert_eq!(health_reference_time(Some(late), Some(early)), Some(late));
        assert_eq!(health_reference_time(None, Some(early)), Some(early));
        assert_eq!(health_reference_time(None, None), None);
    }

    /// A listener snapshot with the given values.
    fn snapshot(is_lookup_successful: bool, sole_listener: Option<u32>) -> ListenerSnapshot {
        ListenerSnapshot {
            is_lookup_successful,
            sole_listener,
        }
    }

    #[test]
    fn the_recorded_listener_keeps_the_peer_only_while_it_is_the_sole_listener() {
        assert!(is_verified_listener_unchanged(
            Some(7),
            snapshot(true, Some(7)),
            true
        ));
        assert!(!is_verified_listener_unchanged(
            Some(7),
            snapshot(true, Some(8)),
            true
        ));
        // No single listener any more counts as a change.
        assert!(!is_verified_listener_unchanged(
            Some(7),
            snapshot(true, None),
            false
        ));
    }

    #[test]
    fn a_failed_lookup_keeps_only_a_peer_the_bridge_did_not_launch() {
        assert!(is_verified_listener_unchanged(
            Some(7),
            snapshot(false, None),
            false
        ));
        assert!(!is_verified_listener_unchanged(
            Some(7),
            snapshot(false, None),
            true
        ));
    }

    #[test]
    fn a_peer_verified_without_a_listener_is_checked_once_the_table_names_one() {
        assert!(is_verified_listener_unchanged(
            None,
            snapshot(true, None),
            false
        ));
        assert!(is_verified_listener_unchanged(
            None,
            snapshot(false, None),
            true
        ));
        assert!(!is_verified_listener_unchanged(
            None,
            snapshot(true, Some(3)),
            false
        ));
    }

    #[test]
    fn a_bridge_without_a_stake_concludes_nothing() {
        let mut input = observation();
        input.has_no_ownership = true;
        input.is_port_listening = true;
        assert_eq!(conclude_poll(input), None);
    }

    #[test]
    fn a_listening_port_is_judged_by_the_ping() {
        let mut input = observation();
        input.is_port_listening = true;
        assert_eq!(conclude_poll(input), Some(StateEvent::PingSilent));
        input.is_ping_ok = true;
        assert_eq!(conclude_poll(input), Some(StateEvent::PingAnswered));
    }

    #[test]
    fn one_missed_ping_inside_the_grace_period_changes_nothing_for_a_running_editor() {
        let mut input = observation();
        input.is_port_listening = true;
        input.is_within_unresponsive_grace = true;
        assert_eq!(conclude_poll(input), None);
        input.is_unresponsive = true;
        assert_eq!(conclude_poll(input), Some(StateEvent::PingSilent));
        input.is_ping_ok = true;
        assert_eq!(conclude_poll(input), Some(StateEvent::PingAnswered));
    }

    #[test]
    fn the_grace_period_counts_from_the_reference_time() {
        let now = Instant::now();
        let threshold = Duration::from_secs(30);
        let recent = now - Duration::from_secs(10);
        let old = now - Duration::from_secs(40);
        assert!(is_within_unresponsive_grace(now, Some(recent), threshold));
        assert!(!is_within_unresponsive_grace(now, Some(old), threshold));
        assert!(!is_within_unresponsive_grace(now, None, threshold));
    }

    #[test]
    fn a_lift_is_announced_once_per_window() {
        let start = Instant::now();
        let limit = Duration::from_secs(10);
        let mut in_flight_tracker = InFlightTracker::new();
        in_flight_tracker.request_started(start);
        assert!(in_flight_tracker.is_suppressing(start + Duration::from_secs(5), limit));
        assert_eq!(
            in_flight_tracker.take_lift_notice(),
            LiftNoticeState::NotDue
        );
        assert!(!in_flight_tracker.is_suppressing(start + Duration::from_secs(20), limit));
        assert_eq!(in_flight_tracker.take_lift_notice(), LiftNoticeState::Due);
        in_flight_tracker.clear_suppression_expiry();
        assert!(!in_flight_tracker.is_suppressing(start + Duration::from_secs(30), limit));
        assert_eq!(
            in_flight_tracker.take_lift_notice(),
            LiftNoticeState::NotDue
        );
        in_flight_tracker.request_finished();
        in_flight_tracker.request_started(start + Duration::from_secs(100));
        assert!(!in_flight_tracker.is_suppressing(start + Duration::from_secs(120), limit));
        assert_eq!(in_flight_tracker.take_lift_notice(), LiftNoticeState::Due);
    }

    #[test]
    fn a_port_going_down_follows_the_documented_order() {
        let mut input = observation();
        input.has_crash_marker = true;
        input.is_self_restart_expected = true;
        assert_eq!(conclude_poll(input), Some(StateEvent::PortDownCrashed));
        input.has_crash_marker = false;
        assert_eq!(
            conclude_poll(input),
            Some(StateEvent::PortDownAwaitingSuccessor)
        );
        input.is_self_restart_expected = false;
        input.is_attached = true;
        assert_eq!(
            conclude_poll(input),
            Some(StateEvent::PortDownAwaitingSuccessor)
        );
        input.is_attached = false;
        input.is_owned_process_alive = true;
        assert_eq!(conclude_poll(input), Some(StateEvent::PortDownCrashed));
        input.is_owned_process_alive = false;
        assert_eq!(conclude_poll(input), Some(StateEvent::PortDownGone));
    }

    #[test]
    fn at_most_three_restarts_fit_in_a_minute() {
        let start = Instant::now();
        let mut restart_rate_limiter = RestartRateLimiter::default();
        let recorded = RestartRecordOutcome::Recorded;
        assert_eq!(restart_rate_limiter.try_record(start), recorded);
        assert_eq!(
            restart_rate_limiter.try_record(start + Duration::from_secs(1)),
            recorded
        );
        assert_eq!(
            restart_rate_limiter.try_record(start + Duration::from_secs(2)),
            recorded
        );
        assert_eq!(
            restart_rate_limiter.try_record(start + Duration::from_secs(3)),
            RestartRecordOutcome::LimitReached
        );
        assert_eq!(
            restart_rate_limiter.try_record(start + Duration::from_secs(61)),
            recorded
        );
    }

    #[test]
    fn polling_stays_suppressed_while_a_request_runs_inside_the_limit() {
        // While a request is in flight no ping is started: the suppression holds right up to
        // the limit, and drops as soon as the last request finishes.
        let start = Instant::now();
        let limit = Duration::from_secs(10);
        let mut in_flight_tracker = InFlightTracker::new();
        in_flight_tracker.request_started(start);
        in_flight_tracker.request_started(start + Duration::from_secs(1));
        assert!(in_flight_tracker.is_suppressing(start + Duration::from_secs(9), limit));
        in_flight_tracker.request_finished();
        assert!(in_flight_tracker.is_suppressing(start + Duration::from_secs(9), limit));
        in_flight_tracker.request_finished();
        assert!(!in_flight_tracker.is_suppressing(start + Duration::from_secs(9), limit));
    }
}
