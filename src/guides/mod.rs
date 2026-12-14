//! The agent guides that ship inside the UAIP plugin: finding the installed plugin without an
//! editor, and reading its guide files safely.

pub(crate) mod discover;
pub(crate) mod read;

#[cfg(test)]
pub(crate) mod test_support;
