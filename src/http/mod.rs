//! HTTP layer: a small loopback client for the editor's HTTP endpoints, the instance-proof
//! check that gates every credential, the reachability probe and artifact fetching.

pub(crate) mod artifact_fetch;
pub(crate) mod client;
pub(crate) mod instance_proof;
pub(crate) mod probe;

#[cfg(test)]
pub(crate) mod test_server;
