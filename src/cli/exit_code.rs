//! The exit codes of the `install`, `repair` and `version` commands. They are fixed so that a
//! script can tell the outcomes apart.

/// How an `install`, `repair` or `version` command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CliExitCode {
    /// It worked. A dry run that only showed its plan also ends here.
    Success,

    /// Something failed that no other code describes.
    Unexpected,

    /// An argument or a precondition is missing: no project, no plugin, no destination to repair,
    /// a destination that is not safe, or a folder that cannot be written.
    MissingPrecondition,

    /// The operator did not confirm: the input is not a terminal and `--yes` was not given, or
    /// the answer was no.
    NotConfirmed,

    /// A bridge is running, or a process that may be one cannot be ruled out.
    InUse,

    /// It failed midway: the executable could not be placed or did not start, or the clean-up
    /// stopped partway.
    PartialFailure,
}

impl CliExitCode {
    /// The number the process exits with.
    pub(crate) fn code(self) -> i32 {
        match self {
            Self::Success => 0,
            Self::Unexpected => 1,
            Self::MissingPrecondition => 2,
            Self::NotConfirmed => 3,
            Self::InUse => 4,
            Self::PartialFailure => 5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_outcome_has_its_own_fixed_number() {
        let codes = [
            CliExitCode::Success,
            CliExitCode::Unexpected,
            CliExitCode::MissingPrecondition,
            CliExitCode::NotConfirmed,
            CliExitCode::InUse,
            CliExitCode::PartialFailure,
        ]
        .map(CliExitCode::code);

        assert_eq!(codes, [0, 1, 2, 3, 4, 5]);
    }
}
