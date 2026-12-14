//! Configuration handling.

/// Compatibility handling of Python-bridge configuration behavior.
pub(crate) mod compat;

/// Splitting of the extra editor arguments string.
mod extra_arguments_split;

/// Screening of editor launch arguments.
pub(crate) mod launch_args;

/// Strict loading of `config.json` and the environment.
pub(crate) mod load;

/// Pinned configuration values.
pub(crate) mod pinned;
