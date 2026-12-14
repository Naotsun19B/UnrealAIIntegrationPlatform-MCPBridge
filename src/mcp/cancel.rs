//! Table of in-flight requests, so that a cancellation notification can abort one.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::Value;
use tokio::task::AbortHandle;

/// Request id (string or number) as a map key. The JSON text distinguishes `1` from `"1"`.
fn key(id: &Value) -> String {
    id.to_string()
}

/// Result of cancelling a request by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CancelOutcome {
    /// The request was in flight and has been aborted.
    Aborted,

    /// No request with that id was in flight.
    NotInFlight,
}

/// Request id to abort handle.
#[derive(Default)]
pub(crate) struct CancelTable {
    /// The abort handle of each request in flight, by request id.
    entries: Mutex<HashMap<String, AbortHandle>>,
}

impl CancelTable {
    /// An empty table.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Record the handle of a spawned request.
    pub(crate) fn register(&self, id: &Value, abort_handle: AbortHandle) {
        self.lock().insert(key(id), abort_handle);
    }

    /// Forget a finished request.
    pub(crate) fn complete(&self, id: &Value) {
        self.lock().remove(&key(id));
    }

    /// Abort the request. Returns whether one was in flight. An unknown id is not an error:
    /// the request may already have finished.
    pub(crate) fn cancel(&self, id: &Value) -> CancelOutcome {
        match self.lock().remove(&key(id)) {
            Some(handle) => {
                handle.abort();
                CancelOutcome::Aborted
            }
            None => CancelOutcome::NotInFlight,
        }
    }

    /// Abort everything (the input ended).
    pub(crate) fn cancel_all(&self) {
        for (_, handle) in self.lock().drain() {
            handle.abort();
        }
    }

    /// Number of requests in flight.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether nothing is in flight.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// Lock the table. A poisoned lock is recovered, because the map stays valid.
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, AbortHandle>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[tokio::test]
    async fn cancel_aborts_the_task() {
        let table = CancelTable::new();
        let task = tokio::spawn(async { tokio::time::sleep(Duration::from_secs(60)).await });
        table.register(&json!(1), task.abort_handle());
        assert_eq!(table.cancel(&json!(1)), CancelOutcome::Aborted);
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(table.is_empty());
        assert_eq!(table.cancel(&json!(1)), CancelOutcome::NotInFlight);
    }

    #[tokio::test]
    async fn number_and_string_ids_are_different() {
        let table = CancelTable::new();
        let task = tokio::spawn(async { tokio::time::sleep(Duration::from_secs(60)).await });
        table.register(&json!(1), task.abort_handle());
        assert_eq!(table.cancel(&json!("1")), CancelOutcome::NotInFlight);
        assert_eq!(table.len(), 1);
        table.cancel_all();
        assert!(task.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn complete_forgets_the_entry() {
        let table = CancelTable::new();
        let task = tokio::spawn(async {});
        table.register(&json!(2), task.abort_handle());
        table.complete(&json!(2));
        assert!(table.is_empty());
        task.await.unwrap();
    }
}
