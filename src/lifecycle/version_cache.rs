//! The cached outcome of the version compatibility check.
//!
//! The check asks the editor for its version (an authenticated request), so it is not repeated
//! for every call. The cache has three states: not checked yet, passed, and failed for good. A
//! connection failure or a refused token is not an outcome and is never cached. The cache
//! forgets its answer when a different editor may be behind the port: when the launch
//! generation advances or the attached peer is replaced.

use crate::config::compat::CompatibilityError;

/// What the cache knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VersionVerdict {
    /// The check has not run for the editor behind the port.
    Unchecked,

    /// The editor is compatible.
    Passed,

    /// The editor is incompatible, for this reason; it stays so until a different editor is
    /// behind the port.
    Failed(CompatibilityError),
}

/// The version check cache.
#[derive(Debug)]
pub(crate) struct VersionCache {
    /// What the cache currently knows.
    verdict: VersionVerdict,

    /// The launch generation the verdict was recorded for.
    generation: u64,
}

impl VersionCache {
    /// An empty cache.
    pub(crate) fn new() -> Self {
        Self {
            verdict: VersionVerdict::Unchecked,
            generation: 0,
        }
    }

    /// The verdict for the editor of `launch_generation`. A newer generation resets the cache.
    pub(crate) fn verdict(&mut self, launch_generation: u64) -> VersionVerdict {
        if launch_generation != self.generation {
            self.reset(launch_generation);
        }
        self.verdict.clone()
    }

    /// Record the outcome of a check made for `launch_generation`.
    pub(crate) fn record(
        &mut self,
        launch_generation: u64,
        outcome: Result<(), CompatibilityError>,
    ) {
        self.generation = launch_generation;
        self.verdict = match outcome {
            Ok(()) => VersionVerdict::Passed,
            Err(compatibility_error) => VersionVerdict::Failed(compatibility_error),
        };
    }

    /// Forget the verdict because the peer behind the port may have changed.
    pub(crate) fn reset(&mut self, launch_generation: u64) {
        self.generation = launch_generation;
        self.verdict = VersionVerdict::Unchecked;
    }
}

impl Default for VersionCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reason to refuse the editor.
    fn sample_refusal() -> CompatibilityError {
        CompatibilityError::BridgeBelowMinimum {
            actual: "2.0.0".to_owned(),
            minimum: "2.1.0".to_owned(),
        }
    }

    #[test]
    fn a_new_cache_is_unchecked() {
        assert_eq!(VersionCache::new().verdict(0), VersionVerdict::Unchecked);
    }

    #[test]
    fn a_recorded_outcome_is_kept_for_the_same_generation() {
        let mut version_cache = VersionCache::new();
        version_cache.record(1, Ok(()));
        assert_eq!(version_cache.verdict(1), VersionVerdict::Passed);
        version_cache.record(1, Err(sample_refusal()));
        assert_eq!(
            version_cache.verdict(1),
            VersionVerdict::Failed(sample_refusal())
        );
    }

    #[test]
    fn a_new_launch_generation_forgets_the_outcome() {
        let mut version_cache = VersionCache::new();
        version_cache.record(1, Err(sample_refusal()));
        assert_eq!(version_cache.verdict(2), VersionVerdict::Unchecked);
    }

    #[test]
    fn a_replaced_peer_forgets_the_outcome() {
        let mut version_cache = VersionCache::new();
        version_cache.record(3, Ok(()));
        version_cache.reset(3);
        assert_eq!(version_cache.verdict(3), VersionVerdict::Unchecked);
    }
}
