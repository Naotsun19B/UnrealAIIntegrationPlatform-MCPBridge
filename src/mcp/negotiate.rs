//! MCP protocol version negotiation.

/// Protocol versions this bridge speaks, oldest first.
pub(crate) const SUPPORTED_VERSIONS: [&str; 4] =
    ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// The version answered when the client asks for one this bridge does not know.
pub(crate) const LATEST_VERSION: &str = "2025-11-25";

/// Pick the version to answer with: the client's own when supported, otherwise the latest.
pub(crate) fn negotiate(requested: Option<&str>) -> &'static str {
    requested
        .and_then(|requested| {
            SUPPORTED_VERSIONS
                .iter()
                .find(|version| **version == requested)
        })
        .copied()
        .unwrap_or(LATEST_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_supported_version_is_echoed() {
        for version in SUPPORTED_VERSIONS {
            assert_eq!(negotiate(Some(version)), version);
        }
    }

    #[test]
    fn unknown_or_missing_version_gets_the_latest() {
        assert_eq!(negotiate(Some("1999-01-01")), LATEST_VERSION);
        assert_eq!(negotiate(Some("")), LATEST_VERSION);
        assert_eq!(negotiate(None), LATEST_VERSION);
        assert_eq!(SUPPORTED_VERSIONS[3], LATEST_VERSION);
    }
}
