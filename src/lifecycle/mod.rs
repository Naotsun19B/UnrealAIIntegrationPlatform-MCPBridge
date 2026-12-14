//! The editor lifecycle: the state machine, launching, health monitoring, restart waiting,
//! the project lock and survivors files, and the cleanup after a crash.

pub(crate) mod actor;
pub(crate) mod crash_diagnostics;
pub(crate) mod crash_dialog;
pub(crate) mod guest_port;
pub(crate) mod identity;
pub(crate) mod launch;
pub(crate) mod lock_record;
pub(crate) mod monitor;
pub(crate) mod panic_injection;
pub(crate) mod port_refusal;
pub(crate) mod restart_wait;
pub(crate) mod state;
pub(crate) mod survivors;
pub(crate) mod version_cache;
