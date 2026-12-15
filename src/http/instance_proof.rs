//! Verify that the editor listening on a port is this project's own UAIP editor.
//!
//! The client side of the `GET /uaip/instance-proof` route: send the editor a random
//! challenge, read the per-port secret the editor wrote to disk on this machine, and check
//! the HMAC-SHA1 the editor signed the challenge with against a value computed here. Only a
//! successful check yields a [`VerifiedInstance`], and that value is what the client needs
//! in order to attach a bearer token to a request (see `client::AuthorizedBearer`), so a
//! token can never be sent to a peer that has not proven who it is.
//!
//! A [`VerifiedInstance`] is deliberately not `Clone` or `Copy`: one proof covers exactly
//! one authenticated request and is consumed by it.

use std::collections::hash_map::RandomState;
use std::fmt::Write as _;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha1::Sha1;
use subtle::ConstantTimeEq;

use crate::http::client::{BodyRead, Credentials, HttpClient, LOOPBACK_HOST, STATUS_OK};
use crate::log::redact::{is_python_space, register_secret};
use crate::log::untrusted::describe_untrusted;
use crate::log::warning;

/// Name this module logs under.
const LOGGER: &str = "instance_proof";

/// The route this module calls.
const PATH_INSTANCE_PROOF: &str = "/uaip/instance-proof";

/// Query parameter that carries the challenge.
pub(crate) const CHALLENGE_QUERY_PARAM: &str = "challenge";

/// Where the editor writes its per-port secret, relative to the project directory.
const INSTANCE_SECRETS_RELATIVE_DIR: [&str; 3] = ["Saved", "UAIP", "InstanceSecrets"];

/// File extension of the secret file.
const INSTANCE_SECRET_FILE_EXTENSION: &str = ".txt";

/// First line of the HMAC message, matching the editor's computation byte for byte.
const MESSAGE_PREFIX: &str = "uaip-instance-proof-v1";

/// Algorithm the response is expected to name. Anything else is treated as unverifiable.
const EXPECTED_ALGORITHM: &str = "HMAC-SHA1";

/// Protocol version the response is expected to carry.
const EXPECTED_VERSION: u64 = 1;

/// Response key that names the signing algorithm.
const ALGORITHM_KEY: &str = "Algorithm";

/// Response key that carries the protocol version.
const VERSION_KEY: &str = "Version";

/// Response key that carries the port the editor believes it listens on.
const PORT_KEY: &str = "Port";

/// Response key that carries the editor's mode.
const MODE_KEY: &str = "Mode";

/// Response key that says whether the editor requires authentication.
const AUTH_REQUIRED_KEY: &str = "AuthRequired";

/// Response key that carries the signature.
const PROOF_KEY: &str = "Proof";

/// The only mode this bridge expects: it always talks to an MCP-only editor.
pub(crate) const EXPECTED_MODE: &str = "MCPOnly";

/// Length of the secret in characters (uppercase hex).
const SECRET_LENGTH: usize = 64;

/// Length of the proof in characters (lowercase hex HMAC-SHA1).
const PROOF_LENGTH: usize = 40;

/// Number of random bytes in a challenge.
const CHALLENGE_BYTES: usize = 32;

/// Upper bound on the size of the proof response body.
const MAX_PROOF_BODY_BYTES: usize = 64 * 1024;

/// Number of bytes in one word of the fallback random generator's output.
const FALLBACK_WORD_BYTES: usize = 8;

/// Smallest valid TCP port number.
const MIN_PORT: u64 = 1;

/// HMAC-SHA1, the signature the editor uses.
type HmacSha1 = Hmac<Sha1>;

/// Why a verification did not succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstanceProofFailure {
    /// The request failed at the transport level (connection refused, timeout, ...).
    Unreachable,

    /// The route answered with a status other than 200.
    NoRoute,

    /// The response was not a well-formed proof response.
    Malformed,

    /// A valid port number was reported, but not the one that was dialed.
    PortMismatch,

    /// The editor reported a mode other than the expected one.
    ModeMismatch,

    /// No usable secret file exists locally, so nothing could be checked.
    NoSecret,

    /// The secret file changed (or vanished) while the request was in flight.
    SecretChanged,

    /// The signature did not match the one computed from the local secret.
    SignatureMismatch,
}

impl InstanceProofFailure {
    /// The name a log line gives to the failure.
    pub(crate) fn name(self) -> &'static str {
        match self {
            InstanceProofFailure::Unreachable => "UNREACHABLE",
            InstanceProofFailure::NoRoute => "NO_ROUTE",
            InstanceProofFailure::Malformed => "MALFORMED",
            InstanceProofFailure::PortMismatch => "PORT_MISMATCH",
            InstanceProofFailure::ModeMismatch => "MODE_MISMATCH",
            InstanceProofFailure::NoSecret => "NO_SECRET",
            InstanceProofFailure::SecretChanged => "SECRET_CHANGED",
            InstanceProofFailure::SignatureMismatch => "SIGNATURE_MISMATCH",
        }
    }

    /// True only for failures that positively show the answering process is not this editor.
    pub(crate) fn is_explicit_mismatch(self) -> bool {
        matches!(
            self,
            InstanceProofFailure::PortMismatch | InstanceProofFailure::SignatureMismatch
        )
    }
}

/// True when `failure` is an explicit mismatch; `None` (success) is not one.
#[cfg(test)]
fn is_explicit_mismatch(failure: Option<InstanceProofFailure>) -> bool {
    failure.is_some_and(InstanceProofFailure::is_explicit_mismatch)
}

/// Proof that the peer on a port is this project's editor.
///
/// Only [`verify_instance`] creates one. It is consumed by the single request it
/// authorizes, so it is neither `Clone` nor `Copy` and must not be cached.
#[derive(Debug)]
pub(crate) struct VerifiedInstance {
    /// Keeps the type constructible only inside this module.
    _seal: (),
}

impl VerifiedInstance {
    /// A proof for tests that exercise code which needs one without a real editor.
    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Self { _seal: () }
    }
}

/// A failed verification.
#[derive(Debug, Clone)]
pub(crate) struct InstanceProofError {
    /// Kind of failure.
    pub(crate) failure: InstanceProofFailure,

    /// Human-readable explanation. It can carry text from the peer, which is unverified, so
    /// it must go through `describe_untrusted_text` before it reaches a log line.
    pub(crate) reason: String,

    /// Modification time of the secret file as read before the request, when it was read.
    pub(crate) secret_mtime: Option<SystemTime>,
}

impl InstanceProofError {
    /// A failure of `failure` kind with its explanation and the secret file's modification
    /// time, when it was read.
    fn new(
        proof_failure: InstanceProofFailure,
        reason: impl Into<String>,
        secret_mtime: Option<SystemTime>,
    ) -> Self {
        Self {
            failure: proof_failure,
            reason: reason.into(),
            secret_mtime,
        }
    }
}

/// Fill `buffer` with random bytes from the operating system.
#[cfg(windows)]
fn has_filled_random(buffer: &mut [u8]) -> bool {
    use windows_sys::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };

    let Ok(length) = u32::try_from(buffer.len()) else {
        return false;
    };
    // SAFETY: the pointer and the length describe the live, writable `buffer`, and a null
    // algorithm handle is what BCRYPT_USE_SYSTEM_PREFERRED_RNG requires.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buffer.as_mut_ptr(),
            length,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    status >= 0
}

/// Fill `buffer` with random bytes from the operating system; unsupported on this platform.
#[cfg(not(windows))]
fn has_filled_random(_buffer: &mut [u8]) -> bool {
    false
}

/// Random bytes for a challenge. Falls back to the standard library's randomly seeded hasher
/// when the operating system's generator is unavailable, so a challenge is always produced.
fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0_u8; N];
    if has_filled_random(&mut bytes) {
        return bytes;
    }
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);
    for (index, chunk) in bytes.chunks_mut(FALLBACK_WORD_BYTES).enumerate() {
        let word = RandomState::new()
            .hash_one(nanos ^ index as u64)
            .to_le_bytes();
        let length = chunk.len();
        chunk.copy_from_slice(&word[..length]);
    }
    bytes
}

/// Lowercase hex of `bytes`.
fn to_lower_hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// A fresh 64-character lowercase-hex challenge (32 random bytes).
pub(crate) fn generate_challenge() -> String {
    to_lower_hex(&random_bytes::<CHALLENGE_BYTES>())
}

/// The path the editor writes its per-port secret to.
pub(crate) fn instance_secret_path(project_dir: &Path, port: u16) -> PathBuf {
    let mut secret_path = project_dir.to_path_buf();
    for part in INSTANCE_SECRETS_RELATIVE_DIR {
        secret_path.push(part);
    }
    secret_path.push(format!("{port}{INSTANCE_SECRET_FILE_EXTENSION}"));
    secret_path
}

/// Whether `text` is 64 uppercase hex digits.
fn is_valid_secret(text: &str) -> bool {
    text.len() == SECRET_LENGTH
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
}

/// Whether `text` is 40 lowercase hex digits.
fn is_valid_proof(text: &str) -> bool {
    text.len() == PROOF_LENGTH
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Read and validate the per-port instance secret written by the editor.
///
/// `None` when the file is absent, unreadable, or its content does not look like a freshly
/// generated secret. Any of those means there is nothing trustworthy to check a proof
/// against, and the caller treats verification as failed rather than raising.
fn read_instance_secret(project_dir: &Path, port: u16) -> Option<String> {
    let secret_path = instance_secret_path(project_dir, port);
    if !secret_path.exists() {
        return None;
    }
    let bytes = match std::fs::read(&secret_path) {
        Ok(bytes) => bytes,
        Err(read_error) => {
            warning(
                LOGGER,
                &format!(
                    "Could not read the instance secret at '{}': {read_error}",
                    secret_path.display()
                ),
            );
            return None;
        }
    };
    // Invalid UTF-8 means the file is not a secret, so it reads the same as an absent one.
    let text = String::from_utf8(bytes)
        .ok()
        .filter(|text| text.is_ascii())?;
    let secret = text.trim_matches(is_python_space);
    if !is_valid_secret(secret) {
        return None;
    }
    // Registered as soon as it is read, so it is masked in every log line from then on.
    register_secret(secret);
    Some(secret.to_owned())
}

/// The HMAC-SHA1 the editor is expected to have signed the challenge with.
///
/// The key is the secret's ASCII bytes and the message is
/// `"uaip-instance-proof-v1\n" + challenge + "\n" + port + "\n" + mode + "\n" + "true"/"false"`
/// encoded as UTF-8. The result is lowercase hex.
pub(crate) fn compute_expected_proof(
    secret: &str,
    challenge: &str,
    port: u16,
    mode: &str,
    is_auth_required: bool,
) -> String {
    let message = format!(
        "{MESSAGE_PREFIX}\n{challenge}\n{port}\n{mode}\n{}",
        if is_auth_required { "true" } else { "false" }
    );
    let mut mac =
        HmacSha1::new_from_slice(secret.as_bytes()).expect("HMAC accepts a key of any length");
    mac.update(message.as_bytes());
    to_lower_hex(&mac.finalize().into_bytes())
}

/// Whether the proof the editor sent equals the locally computed one.
///
/// The comparison runs in constant time, so how much of a forged proof matched is not
/// observable. A proof of another length never matches.
fn proofs_match(expected_proof: &str, received_proof: &str) -> bool {
    bool::from(expected_proof.as_bytes().ct_eq(received_proof.as_bytes()))
}

/// Challenge the editor on `port` and check its signed reply against the local secret.
///
/// Sends no Authorization header (the route needs none), so it is safe to call before any
/// credential exists. A verification-domain failure is reported as an
/// [`InstanceProofError`] so the caller can log the reason and simply not attach a token.
///
/// The secret file is read twice: once before the request (nothing is sent when it cannot be
/// read) and once right before the HMAC check. If the two reads differ, the editor may have
/// been replaced while the request was in flight and the result is `SecretChanged` rather
/// than a signature mismatch. The HMAC is checked against the first read.
pub(crate) async fn verify_instance(
    port: u16,
    project_dir: &Path,
    expected_mode: &str,
    timeout: Duration,
) -> Result<VerifiedInstance, InstanceProofError> {
    let Some(secret) = read_instance_secret(project_dir, port) else {
        return Err(InstanceProofError::new(
            InstanceProofFailure::NoSecret,
            format!(
                "no readable instance secret at '{}'",
                instance_secret_path(project_dir, port).display()
            ),
            None,
        ));
    };
    // A missing modification time only weakens the diagnostics, so it is not an error.
    let secret_mtime = std::fs::metadata(instance_secret_path(project_dir, port))
        .and_then(|secret_metadata| secret_metadata.modified())
        .ok();

    let challenge = generate_challenge();
    // The IPv4 loopback rather than localhost: the editor only listens on it.
    let url = format!("http://{LOOPBACK_HOST}:{port}{PATH_INSTANCE_PROOF}");
    let path_and_query = format!("{PATH_INSTANCE_PROOF}?{CHALLENGE_QUERY_PARAM}={challenge}");
    let http_client = HttpClient::new(port, "");
    let http_response = match http_client
        .get(
            &path_and_query,
            Credentials::Anonymous,
            timeout,
            BodyRead::Full {
                max_bytes: MAX_PROOF_BODY_BYTES,
            },
        )
        .await
    {
        Ok(http_response) => http_response,
        Err(http_error) => {
            return Err(InstanceProofError::new(
                InstanceProofFailure::Unreachable,
                format!("could not reach {url}: {http_error}"),
                secret_mtime,
            ));
        }
    };

    let malformed = |reason: String| {
        InstanceProofError::new(InstanceProofFailure::Malformed, reason, secret_mtime)
    };

    if http_response.status != STATUS_OK {
        return Err(InstanceProofError::new(
            InstanceProofFailure::NoRoute,
            format!("{url} returned HTTP {}", http_response.status),
            secret_mtime,
        ));
    }

    let payload: Value = serde_json::from_slice(&http_response.body).map_err(|parse_error| {
        malformed(format!(
            "{url} returned a body that is not valid JSON: {parse_error}"
        ))
    })?;
    let Value::Object(payload) = payload else {
        return Err(malformed(format!("{url} returned a non-object JSON body")));
    };

    let algorithm = payload.get(ALGORITHM_KEY);
    let version = payload.get(VERSION_KEY);
    let reported_port = payload.get(PORT_KEY);
    let reported_mode = payload.get(MODE_KEY);
    let auth_required_field = payload.get(AUTH_REQUIRED_KEY);
    let proof = payload.get(PROOF_KEY);

    if algorithm.and_then(Value::as_str) != Some(EXPECTED_ALGORITHM) {
        return Err(malformed(format!(
            "unexpected Algorithm {} (expected '{EXPECTED_ALGORITHM}')",
            describe_untrusted(algorithm)
        )));
    }

    if version.and_then(Value::as_u64) != Some(EXPECTED_VERSION) {
        return Err(malformed(format!(
            "unexpected Version {} (expected {EXPECTED_VERSION})",
            describe_untrusted(version)
        )));
    }

    // A JSON boolean is a distinct type here, so `true` can never pass as port 1.
    let Some(reported_port_number) = reported_port
        .and_then(Value::as_u64)
        .filter(|number| (MIN_PORT..=u64::from(u16::MAX)).contains(number))
    else {
        return Err(malformed(format!(
            "reported Port {} is not a valid port number",
            describe_untrusted(reported_port)
        )));
    };

    if reported_port_number != u64::from(port) {
        return Err(InstanceProofError::new(
            InstanceProofFailure::PortMismatch,
            format!("reported Port {reported_port_number} does not match dialed port {port}"),
            secret_mtime,
        ));
    }

    let Some(reported_mode) = reported_mode.and_then(Value::as_str) else {
        return Err(InstanceProofError::new(
            InstanceProofFailure::ModeMismatch,
            format!(
                "reported Mode {}, expected '{expected_mode}'",
                describe_untrusted(payload.get(MODE_KEY))
            ),
            secret_mtime,
        ));
    };

    if reported_mode != expected_mode {
        return Err(InstanceProofError::new(
            InstanceProofFailure::ModeMismatch,
            format!(
                "reported Mode {}, expected '{expected_mode}'",
                describe_untrusted(payload.get(MODE_KEY))
            ),
            secret_mtime,
        ));
    }

    let Some(is_auth_required) = auth_required_field.and_then(Value::as_bool) else {
        return Err(malformed(
            "response is missing a boolean AuthRequired field".to_owned(),
        ));
    };

    let Some(proof) = proof
        .and_then(Value::as_str)
        .filter(|text| is_valid_proof(text))
    else {
        return Err(malformed(
            "response is missing a well-formed Proof field".to_owned(),
        ));
    };

    if read_instance_secret(project_dir, port).as_deref() != Some(secret.as_str()) {
        return Err(InstanceProofError::new(
            InstanceProofFailure::SecretChanged,
            "the instance secret changed while the proof was being verified",
            secret_mtime,
        ));
    }

    let expected_proof = compute_expected_proof(
        &secret,
        &challenge,
        reported_port_number as u16,
        reported_mode,
        is_auth_required,
    );

    if !proofs_match(&expected_proof, proof) {
        return Err(InstanceProofError::new(
            InstanceProofFailure::SignatureMismatch,
            "Proof did not match the locally computed HMAC",
            secret_mtime,
        ));
    }

    Ok(VerifiedInstance { _seal: () })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use super::*;

    /// How long a test waits for the fake editor.
    const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

    /// A short wait for the test that must fail before any request is sent.
    const SHORT_REQUEST_TIMEOUT: Duration = Duration::from_secs(1);

    /// A port nothing listens on, for the test that must fail before dialing.
    const UNUSED_PORT: u16 = 1;

    /// Length of a challenge in hex characters.
    const CHALLENGE_HEX_LENGTH: usize = CHALLENGE_BYTES * 2;

    /// The mode the fake editor reports when a test wants a mismatch.
    const OTHER_MODE: &str = "FullHTTP";

    /// Any port number: the comparison test only needs a proof of the right shape.
    const PORT_FOR_PROOF_COMPARISON: u16 = 8080;

    /// Bytes of one hex-encoded byte.
    const HEX_DIGITS_PER_BYTE: usize = 2;

    /// Bytes the fake editor reads per call.
    const READ_CHUNK_BYTES: usize = 1024;

    /// The shared known-answer vectors. Every key in the file is a made-up test key.
    const VECTORS_JSON: &str = include_str!("../../contracts/instance_proof_vectors.json");

    /// The parsed known-answer vectors.
    fn vectors() -> Value {
        serde_json::from_str(VECTORS_JSON).expect("the vectors file is valid JSON")
    }

    /// The bytes a hex string encodes.
    fn decode_hex(text: &str) -> Vec<u8> {
        (0..text.len() / HEX_DIGITS_PER_BYTE)
            .map(|index| {
                let start = index * HEX_DIGITS_PER_BYTE;
                u8::from_str_radix(&text[start..start + HEX_DIGITS_PER_BYTE], 16)
                    .expect("the vectors hold valid hex")
            })
            .collect()
    }

    #[test]
    fn vectors_are_marked_as_test_only() {
        assert_eq!(vectors()["KeyIsForTestsOnly"], Value::Bool(true));
        assert_eq!(vectors()["MessagePrefix"], Value::from(MESSAGE_PREFIX));
    }

    #[test]
    fn computed_proofs_match_the_shared_vectors() {
        let vectors = vectors();
        let cases = vectors["ProofVectors"]
            .as_array()
            .expect("ProofVectors is an array");
        assert!(!cases.is_empty());
        for case in cases {
            let actual = compute_expected_proof(
                case["Secret"].as_str().expect("Secret is a string"),
                case["Challenge"].as_str().expect("Challenge is a string"),
                case["Port"].as_u64().expect("Port is a number") as u16,
                case["Mode"].as_str().expect("Mode is a string"),
                case["AuthRequired"]
                    .as_bool()
                    .expect("AuthRequired is a bool"),
            );
            assert_eq!(
                actual,
                case["ExpectedProof"]
                    .as_str()
                    .expect("ExpectedProof is a string"),
                "{}",
                case["Name"]
            );
        }
    }

    #[test]
    fn hmac_sha1_matches_the_known_answer_vectors() {
        let vectors = vectors();
        let cases = vectors["HmacSha1Vectors"]
            .as_array()
            .expect("HmacSha1Vectors is an array");
        assert!(!cases.is_empty());
        for case in cases {
            let key_hex = case["KeyHex"].as_str().expect("KeyHex is a string");
            let mut mac = HmacSha1::new_from_slice(&decode_hex(key_hex))
                .expect("HMAC accepts a key of any length");
            mac.update(&decode_hex(
                case["MessageHex"].as_str().expect("MessageHex is a string"),
            ));
            assert_eq!(
                to_lower_hex(&mac.finalize().into_bytes()),
                case["ExpectedHmacSha1"]
                    .as_str()
                    .expect("ExpectedHmacSha1 is a string"),
                "{}",
                case["Name"]
            );
        }
    }

    #[test]
    fn challenge_is_64_lowercase_hex_and_differs_each_time() {
        let first = generate_challenge();
        assert_eq!(first.len(), CHALLENGE_HEX_LENGTH);
        assert!(is_valid_proof(&first[..PROOF_LENGTH]));
        assert_ne!(first, generate_challenge());
    }

    #[test]
    fn explicit_mismatch_covers_only_port_and_signature() {
        assert!(is_explicit_mismatch(Some(
            InstanceProofFailure::PortMismatch
        )));
        assert!(is_explicit_mismatch(Some(
            InstanceProofFailure::SignatureMismatch
        )));
        assert!(!is_explicit_mismatch(Some(
            InstanceProofFailure::Unreachable
        )));
        assert!(!is_explicit_mismatch(Some(
            InstanceProofFailure::SecretChanged
        )));
        assert!(!is_explicit_mismatch(None));
    }

    #[test]
    fn a_proof_matches_only_an_identical_one() {
        let expected_proof = compute_expected_proof(
            &"A".repeat(SECRET_LENGTH),
            &"b".repeat(CHALLENGE_HEX_LENGTH),
            PORT_FOR_PROOF_COMPARISON,
            EXPECTED_MODE,
            false,
        );
        assert!(proofs_match(&expected_proof, &expected_proof.clone()));

        let mut first_byte_differs = expected_proof.clone().into_bytes();
        first_byte_differs[0] = if first_byte_differs[0] == b'0' {
            b'1'
        } else {
            b'0'
        };
        let mut last_byte_differs = expected_proof.clone().into_bytes();
        let last_index = last_byte_differs.len() - 1;
        last_byte_differs[last_index] = if last_byte_differs[last_index] == b'0' {
            b'1'
        } else {
            b'0'
        };
        for forged_proof in [first_byte_differs, last_byte_differs] {
            let forged_proof = String::from_utf8(forged_proof).expect("the proof is ASCII hex");
            assert!(!proofs_match(&expected_proof, &forged_proof));
        }

        // A prefix, an extension and an empty proof are different lengths and never match.
        assert!(!proofs_match(
            &expected_proof,
            &expected_proof[..expected_proof.len() - 1]
        ));
        assert!(!proofs_match(
            &expected_proof,
            &format!("{expected_proof}0")
        ));
        assert!(!proofs_match(&expected_proof, ""));
    }

    #[test]
    fn a_secret_must_be_64_uppercase_hex_digits() {
        assert!(is_valid_secret(&"A".repeat(SECRET_LENGTH)));
        assert!(!is_valid_secret(&"a".repeat(SECRET_LENGTH)));
        assert!(!is_valid_secret(&"A".repeat(SECRET_LENGTH - 1)));
        assert!(!is_valid_secret(&"G".repeat(SECRET_LENGTH)));
    }

    /// A temporary project directory holding an optional instance secret.
    struct Fixture {
        /// Root of the temporary project.
        project_dir: PathBuf,
    }

    impl Fixture {
        /// A project directory for `port`, with `secret` written when given.
        fn new(port: u16, secret: Option<&str>) -> Self {
            let project_dir = std::env::temp_dir().join(format!(
                "uaip-bridge-proof-test-{}-{port}",
                std::process::id()
            ));
            let secret_path = instance_secret_path(&project_dir, port);
            if let Some(secret) = secret {
                std::fs::create_dir_all(
                    secret_path.parent().expect("the secret path has a parent"),
                )
                .expect("the temporary secret directory can be created");
                std::fs::write(&secret_path, secret).expect("the temporary secret can be written");
            }
            Self { project_dir }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // Cleanup of a temporary directory is best effort.
            let _ = std::fs::remove_dir_all(&self.project_dir);
        }
    }

    /// A made-up secret of the valid shape.
    const TEST_SECRET: &str = "D41D8CD98F00B204E9800998ECF8427E5B9A1C3E7D2F4608A1B3C5D7E9F02468";

    /// Serve one proof request. `should_tamper` flips the signature; `mode` is what is reported.
    fn spawn_fake_editor(tcp_listener: TcpListener, mode: &'static str, should_tamper: bool) {
        std::thread::spawn(move || {
            let port = tcp_listener
                .local_addr()
                .expect("the listener has a local address")
                .port();
            let (mut tcp_stream, _) = tcp_listener
                .accept()
                .expect("the bridge connects to the fake editor");
            let mut request = Vec::new();
            let mut chunk = [0_u8; READ_CHUNK_BYTES];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let bytes_read = tcp_stream
                    .read(&mut chunk)
                    .expect("the request can be read");
                if bytes_read == 0 {
                    return;
                }
                request.extend_from_slice(&chunk[..bytes_read]);
            }
            let text = String::from_utf8_lossy(&request).into_owned();
            let challenge = text
                .split("challenge=")
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .expect("the request carries a challenge")
                .to_owned();
            let mut proof = compute_expected_proof(TEST_SECRET, &challenge, port, mode, false);
            if should_tamper {
                proof = proof.replace(|character| character != '0', "0");
            }
            let body = format!(
                "{{\"Algorithm\":\"HMAC-SHA1\",\"Version\":1,\"Port\":{port},\
                 \"Mode\":\"{mode}\",\"AuthRequired\":false,\"Proof\":\"{proof}\"}}"
            );
            let http_response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \
                {}\r\n\r\n{body}",
                body.len()
            );
            // The bridge may close the connection early, which is not a test failure.
            let _ = tcp_stream.write_all(http_response.as_bytes());
        });
    }

    /// Verify a fake editor that reports `mode` and tampers with its signature on request.
    async fn run_against_fake_editor(
        mode: &'static str,
        should_tamper: bool,
    ) -> Result<VerifiedInstance, InstanceProofError> {
        let tcp_listener =
            TcpListener::bind((LOOPBACK_HOST, 0)).expect("an ephemeral loopback port can be bound");
        let port = tcp_listener
            .local_addr()
            .expect("the listener has a local address")
            .port();
        let test_fixture = Fixture::new(port, Some(TEST_SECRET));
        spawn_fake_editor(tcp_listener, mode, should_tamper);
        verify_instance(
            port,
            &test_fixture.project_dir,
            EXPECTED_MODE,
            REQUEST_TIMEOUT,
        )
        .await
    }

    #[tokio::test]
    async fn a_correctly_signed_reply_verifies() {
        let verified = run_against_fake_editor(EXPECTED_MODE, false).await;
        assert!(verified.is_ok(), "{verified:?}");
    }

    #[tokio::test]
    async fn a_wrong_signature_is_an_explicit_mismatch() {
        let proof_error = run_against_fake_editor(EXPECTED_MODE, true)
            .await
            .expect_err("a tampered signature must not verify");
        assert_eq!(proof_error.failure, InstanceProofFailure::SignatureMismatch);
        assert!(proof_error.failure.is_explicit_mismatch());
    }

    #[tokio::test]
    async fn a_different_mode_is_refused() {
        let proof_error = run_against_fake_editor(OTHER_MODE, false)
            .await
            .expect_err("a different mode must not verify");
        assert_eq!(proof_error.failure, InstanceProofFailure::ModeMismatch);
    }

    #[tokio::test]
    async fn a_missing_secret_sends_nothing_and_fails() {
        // No listener exists on this port: the failure must come from the missing secret,
        // not from a connection attempt.
        let test_fixture = Fixture::new(UNUSED_PORT, None);
        let proof_error = verify_instance(
            UNUSED_PORT,
            &test_fixture.project_dir,
            EXPECTED_MODE,
            SHORT_REQUEST_TIMEOUT,
        )
        .await
        .expect_err("a missing secret must fail");
        assert_eq!(proof_error.failure, InstanceProofFailure::NoSecret);
    }
}
