//! Fake editor executable used only by tests. Not distributed.
//!
//! It accepts the same launch arguments the bridge passes to a real editor
//! (`<project>.uproject -uaip-mcp-enable -uaip-http-port=<port> ...`), writes
//! the per-port instance secret, and answers the small part of the HTTP surface
//! the bridge talks to: `GET /uaip/instance-proof`, `POST /mcp` and
//! `GET|HEAD /uaip/artifacts/<id>`. A few environment variables switch on the
//! misbehaviors the conformance tests need.
//!
//! Environment variables:
//! - `FAKE_EDITOR_RECORD_PATH`: write the pid and the received arguments there
//!   (JSON) before anything else happens.
//! - `FAKE_EDITOR_NO_SECRET=1`: do not write the instance secret file.
//! - `FAKE_EDITOR_LISTEN_DELAY_MS`: wait before the port starts listening.
//! - `FAKE_EDITOR_EXIT_AFTER_MS`: exit on its own after the given time.
//! - `FAKE_EDITOR_KEEP_ALIVE=0`: close every connection after one response.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha1::Sha1;

/// Artifact id the fake editor hands out and serves.
const FAKE_ARTIFACT_ID: &str = "0123456789abcdef0123456789abcdef";

/// Body served for the fake artifact.
const FAKE_ARTIFACT_BODY: &str = "fake artifact body";

/// Version the fake HealthCheck reports.
const FAKE_UAIP_VERSION: &str = "1.3.0";

/// Bridge floor the fake HealthCheck reports.
const FAKE_MIN_BRIDGE_VERSION: &str = "1.0.0";

/// Environment variable naming the file that records the pid and the launch arguments.
const RECORD_PATH_VARIABLE: &str = "FAKE_EDITOR_RECORD_PATH";

/// Environment variable that, set to `1`, stops the instance secret file from being written.
const NO_SECRET_VARIABLE: &str = "FAKE_EDITOR_NO_SECRET";

/// Environment variable holding how long to wait before listening, in milliseconds.
const LISTEN_DELAY_VARIABLE: &str = "FAKE_EDITOR_LISTEN_DELAY_MS";

/// Environment variable holding after how long the process exits on its own, in milliseconds.
const EXIT_AFTER_VARIABLE: &str = "FAKE_EDITOR_EXIT_AFTER_MS";

/// Environment variable that, set to `0`, closes every connection after one response.
const KEEP_ALIVE_VARIABLE: &str = "FAKE_EDITOR_KEEP_ALIVE";

/// Value of the no-secret variable that switches the behavior on.
const NO_SECRET_ENABLED_VALUE: &str = "1";

/// Value of the keep-alive variable that switches keep-alive off.
const KEEP_ALIVE_DISABLED_VALUE: &str = "0";

/// Launch argument prefix that carries the HTTP port.
const HTTP_PORT_ARGUMENT_PREFIX: &str = "-uaip-http-port=";

/// Port used when the launch arguments carry none.
const DEFAULT_HTTP_PORT: u16 = 8765;

/// Address the fake editor listens on.
const LOOPBACK_ADDRESS: &str = "127.0.0.1";

/// Exit code used when the port cannot be bound.
const LISTEN_FAILURE_EXIT_CODE: i32 = 3;

/// Number of 16-digit hex groups that make up the instance secret (64 digits in all).
const SECRET_ROUND_COUNT: u32 = 4;

/// How long the fake editor takes to exit after `ShutdownEditor` answers.
const SHUTDOWN_DELAY: Duration = Duration::from_millis(100);

/// Name of the HEAD method, whose responses carry no body.
const HEAD_METHOD: &str = "HEAD";

/// Content type of JSON bodies.
const JSON_CONTENT_TYPE: &str = "application/json";

/// Content type of plain text bodies.
const TEXT_CONTENT_TYPE: &str = "text/plain";

/// Prefix of the string that the instance proof signs.
const INSTANCE_PROOF_MESSAGE_PREFIX: &str = "uaip-instance-proof-v1";

/// Transport mode the fake editor reports in its instance proof.
const MCP_ONLY_MODE: &str = "MCPOnly";

/// MCP protocol version the fake `initialize` answers with.
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

/// JSON-RPC version written into every JSON-RPC response.
const JSONRPC_VERSION: &str = "2.0";

/// Key of the success flag in a UAIP command response.
const SUCCESS_KEY: &str = "Success";

/// Key of the result object in a UAIP command response.
const RESULT_KEY: &str = "Result";

/// One request seen by the server, kept for the statistics route.
struct SeenRequest {
    /// HTTP method of the request.
    method: String,

    /// Path of the request, without the query.
    path: String,

    /// Number of the connection the request arrived on, counted from 1.
    connection: usize,
}

/// State shared by all connection threads.
struct Shared {
    /// Port the fake editor listens on.
    port: u16,

    /// Project file given on the command line.
    project_file: String,

    /// Instance secret that signs the instance proof.
    secret: String,

    /// Whether connections stay open after a response.
    is_keep_alive_enabled: bool,

    /// Number of connections accepted so far.
    connections: usize,

    /// Every request seen so far, oldest first.
    requests: Vec<SeenRequest>,
}

/// The shared state behind a mutex, handed to every connection thread.
type SharedState = Arc<Mutex<Shared>>;

/// A parsed HTTP request.
struct HttpRequest {
    /// HTTP method.
    method: String,

    /// Path, without the query.
    path: String,

    /// Query string, without the `?`.
    query: String,

    /// Request body.
    body: Vec<u8>,

    /// Whether the client asked to close the connection after this request.
    should_close: bool,
}

/// Starts the fake editor and serves connections until the process exits.
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    record_arguments(&arguments);

    let project_file = arguments
        .iter()
        .find(|argument| !argument.starts_with('-'))
        .cloned()
        .unwrap_or_default();
    let port: u16 = arguments
        .iter()
        .find_map(|argument| argument.strip_prefix(HTTP_PORT_ARGUMENT_PREFIX))
        // A port that does not parse falls back to the default, as a missing one does.
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_HTTP_PORT);

    if let Some(exit_after) = env_milliseconds(EXIT_AFTER_VARIABLE) {
        std::thread::spawn(move || {
            std::thread::sleep(exit_after);
            std::process::exit(0);
        });
    }

    if let Some(delay) = env_milliseconds(LISTEN_DELAY_VARIABLE) {
        std::thread::sleep(delay);
    }

    let secret = generate_secret();
    if std::env::var(NO_SECRET_VARIABLE).as_deref() != Ok(NO_SECRET_ENABLED_VALUE) {
        write_secret(&project_file, port, &secret);
    }

    let tcp_listener = match TcpListener::bind((LOOPBACK_ADDRESS, port)) {
        Ok(tcp_listener) => tcp_listener,
        Err(error) => {
            eprintln!("fake-editor: cannot listen on port {port}: {error}");
            std::process::exit(LISTEN_FAILURE_EXIT_CODE);
        }
    };
    let shared_state: SharedState = Arc::new(Mutex::new(Shared {
        port,
        project_file,
        secret,
        is_keep_alive_enabled: std::env::var(KEEP_ALIVE_VARIABLE).as_deref()
            != Ok(KEEP_ALIVE_DISABLED_VALUE),
        connections: 0,
        requests: Vec::new(),
    }));

    for tcp_stream in tcp_listener.incoming().flatten() {
        let connection_state = Arc::clone(&shared_state);
        std::thread::spawn(move || serve_connection(tcp_stream, &connection_state));
    }
}

/// Locks the shared state. No thread panics while holding it, so it is never poisoned.
fn lock_shared(shared_state: &SharedState) -> MutexGuard<'_, Shared> {
    shared_state
        .lock()
        .expect("no thread panics while holding the shared state, so it is never poisoned")
}

/// Reads a millisecond duration from an environment variable.
fn env_milliseconds(name: &str) -> Option<Duration> {
    // A missing or malformed value means the misbehavior is simply off.
    let value: u64 = std::env::var(name).ok()?.parse().ok()?;
    Some(Duration::from_millis(value))
}

/// Writes the pid and the launch arguments to the record file, when requested.
fn record_arguments(arguments: &[String]) {
    let Ok(record_path) = std::env::var(RECORD_PATH_VARIABLE) else {
        return;
    };

    let record = json!({ "Pid": std::process::id(), "Args": arguments });
    if let Err(error) = std::fs::write(record_path, record.to_string()) {
        eprintln!("fake-editor: cannot write the record file: {error}");
    }
}

/// Makes a 64-character uppercase hex secret. It only needs to be unique, not unpredictable.
fn generate_secret() -> String {
    let mut secret = String::new();
    for round in 0..SECRET_ROUND_COUNT {
        let mut secret_hasher = RandomState::new().build_hasher();
        secret_hasher.write_u32(std::process::id());
        secret_hasher.write_u32(round);
        secret.push_str(&format!("{:016X}", secret_hasher.finish()));
    }
    secret
}

/// Writes `<project dir>/Saved/UAIP/InstanceSecrets/<port>.txt`.
fn write_secret(project_file: &str, port: u16, secret: &str) {
    let project_directory = PathBuf::from(project_file)
        .parent()
        .map(PathBuf::from)
        .unwrap_or_default();
    let secret_directory = project_directory
        .join("Saved")
        .join("UAIP")
        .join("InstanceSecrets");
    let write_result = std::fs::create_dir_all(&secret_directory)
        .and_then(|()| std::fs::write(secret_directory.join(format!("{port}.txt")), secret));
    if let Err(error) = write_result {
        eprintln!("fake-editor: cannot write the secret file: {error}");
    }
}

/// Serves requests on one connection until it closes.
fn serve_connection(tcp_stream: TcpStream, shared_state: &SharedState) {
    let connection = {
        let mut state_guard = lock_shared(shared_state);
        state_guard.connections += 1;
        state_guard.connections
    };
    let Ok(mut response_writer) = tcp_stream.try_clone() else {
        return;
    };

    let mut request_reader = BufReader::new(tcp_stream);
    while let Some(http_request) = read_request(&mut request_reader) {
        let should_keep_alive = {
            let mut state_guard = lock_shared(shared_state);
            state_guard.requests.push(SeenRequest {
                method: http_request.method.clone(),
                path: http_request.path.clone(),
                connection,
            });
            state_guard.is_keep_alive_enabled && !http_request.should_close
        };
        let (status, content_type, body) = route(&http_request, shared_state);
        let mut head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: {}\r\n\r\n",
            body.len(),
            if should_keep_alive { "keep-alive" } else { "close" },
        )
        .into_bytes();
        if http_request.method != HEAD_METHOD {
            head.extend_from_slice(&body);
        }

        if response_writer.write_all(&head).is_err() || !should_keep_alive {
            return;
        }
    }
}

/// Reads one request, or returns `None` when the peer closed the connection.
fn read_request(request_reader: &mut BufReader<TcpStream>) -> Option<HttpRequest> {
    let mut request_line = String::new();
    // A read error ends the connection the same way a close does, so the error is dropped.
    if request_reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (target, String::new()),
    };

    let mut content_length = 0usize;
    let mut should_close = false;
    loop {
        let mut header_line = String::new();
        // As above, a read error ends the connection.
        if request_reader.read_line(&mut header_line).ok()? == 0 {
            return None;
        }

        let header_line = header_line.trim_end();
        if header_line.is_empty() {
            break;
        }

        if let Some((name, value)) = header_line.split_once(':') {
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "content-length" => content_length = value.parse().unwrap_or(0),
                "connection" => should_close = value.eq_ignore_ascii_case("close"),
                _ => {}
            }
        }
    }

    let mut body = vec![0u8; content_length];
    // As above, a read error ends the connection.
    request_reader.read_exact(&mut body).ok()?;
    Some(HttpRequest {
        method,
        path,
        query,
        body,
        should_close,
    })
}

/// Maps a request to `(status line, content type, body)`.
fn route(
    http_request: &HttpRequest,
    shared_state: &SharedState,
) -> (&'static str, &'static str, Vec<u8>) {
    match (http_request.method.as_str(), http_request.path.as_str()) {
        ("GET", "/uaip/instance-proof") => {
            let body = instance_proof(&http_request.query, shared_state);
            ("200 OK", JSON_CONTENT_TYPE, body.to_string().into_bytes())
        }
        ("POST", "/mcp") => {
            let body = handle_mcp(&http_request.body, shared_state);
            ("200 OK", JSON_CONTENT_TYPE, body.to_string().into_bytes())
        }
        ("GET" | HEAD_METHOD, request_path) if request_path.starts_with("/uaip/artifacts/") => (
            "200 OK",
            TEXT_CONTENT_TYPE,
            FAKE_ARTIFACT_BODY.as_bytes().to_vec(),
        ),
        ("GET", "/__fake/stats") => {
            let state_guard = lock_shared(shared_state);
            let requests: Vec<Value> = state_guard
                .requests
                .iter()
                .map(|seen| {
                    json!({
                        "Method": seen.method,
                        "Path": seen.path,
                        "Connection": seen.connection,
                    })
                })
                .collect();
            let body = json!({ "Connections": state_guard.connections, "Requests": requests });
            ("200 OK", JSON_CONTENT_TYPE, body.to_string().into_bytes())
        }
        _ => ("404 Not Found", TEXT_CONTENT_TYPE, b"not found".to_vec()),
    }
}

/// Builds the `/uaip/instance-proof` response signed with the instance secret.
fn instance_proof(query: &str, shared_state: &SharedState) -> Value {
    let challenge = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("challenge="))
        .unwrap_or_default();
    let state_guard = lock_shared(shared_state);
    let message = format!(
        "{INSTANCE_PROOF_MESSAGE_PREFIX}\n{challenge}\n{}\n{MCP_ONLY_MODE}\nfalse",
        state_guard.port
    );
    let mut proof_mac = Hmac::<Sha1>::new_from_slice(state_guard.secret.as_bytes())
        .expect("HMAC accepts a key of any length");
    proof_mac.update(message.as_bytes());
    let proof: String = proof_mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    json!({
        "Algorithm": "HMAC-SHA1",
        "Version": 1,
        "Port": state_guard.port,
        "Mode": MCP_ONLY_MODE,
        "AuthRequired": false,
        "Proof": proof,
    })
}

/// Answers one JSON-RPC request posted to `/mcp`.
fn handle_mcp(body: &[u8], shared_state: &SharedState) -> Value {
    let Ok(rpc_request) = serde_json::from_slice::<Value>(body) else {
        return json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": null,
            "error": { "code": -32700, "message": "Parse error" },
        });
    };

    let request_id = rpc_request.get("id").cloned().unwrap_or(Value::Null);
    let method = rpc_request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("");
    let method_result = match method {
        "ping" => json!({}),
        "initialize" => json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "fake-editor", "version": FAKE_UAIP_VERSION },
        }),
        "tools/call" => {
            let command_arguments = rpc_request
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or(Value::Null);
            let inner = execute_command(&command_arguments, shared_state);
            json!({
                "content": [{ "type": "text", "text": inner.to_string() }],
                "isError": inner.get(SUCCESS_KEY) == Some(&Value::Bool(false)),
            })
        }
        _ => {
            return json!({
                "jsonrpc": JSONRPC_VERSION,
                "id": request_id,
                "error": { "code": -32601, "message": "Method not found" },
            });
        }
    };
    json!({ "jsonrpc": JSONRPC_VERSION, "id": request_id, "result": method_result })
}

/// Runs one UAIP command and returns the inner response object.
fn execute_command(command_arguments: &Value, shared_state: &SharedState) -> Value {
    let command = command_arguments
        .get("CommandName")
        .and_then(Value::as_str)
        .unwrap_or("");
    match command {
        "UAIP.Core.HealthCheck" => {
            let state_guard = lock_shared(shared_state);
            json!({
                (SUCCESS_KEY): true,
                (RESULT_KEY): {
                    "UAIPVersion": FAKE_UAIP_VERSION,
                    "MinBridgeVersion": FAKE_MIN_BRIDGE_VERSION,
                    "ProjectFilePath": state_guard.project_file,
                },
            })
        }
        "UAIP.Core.ShutdownEditor" => {
            std::thread::spawn(|| {
                std::thread::sleep(SHUTDOWN_DELAY);
                std::process::exit(0);
            });
            json!({ (SUCCESS_KEY): true, (RESULT_KEY): {} })
        }
        "UAIP.Test.Echo" => json!({
            (SUCCESS_KEY): true,
            (RESULT_KEY): { "Params": command_arguments.get("Params").cloned().unwrap_or(Value::Null) },
        }),
        "UAIP.Test.Artifact" => json!({
            (SUCCESS_KEY): true,
            (RESULT_KEY): {},
            "Artifacts": [{ "ArtifactId": FAKE_ARTIFACT_ID, "ContentType": TEXT_CONTENT_TYPE }],
        }),
        _ => json!({
            (SUCCESS_KEY): false,
            "ErrorCode": "CommandNotFound",
            "ErrorMessage": "The fake editor does not know this command.",
        }),
    }
}
