//! The `repair` command: bring an existing deployment back to a working state.
//!
//! It runs the same flow as `install`, but refuses to create a destination that does not exist.

use crate::cli::install::{run_deploy_command, DeployMode};

/// Run `repair` with the arguments after the command name; returns the process exit code.
pub(crate) fn run_repair(arguments: &[String]) -> i32 {
    run_deploy_command(DeployMode::Repair, arguments)
}
