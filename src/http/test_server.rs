//! A scripted loopback HTTP server for unit tests of the HTTP layer.
//!
//! It speaks just enough HTTP/1.1 to answer, stall or hang up on a request, so the client and
//! the probe can be tested against each kind of editor behaviour without a real editor.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpSocket;

use crate::http::client::{JSON_CONTENT_TYPE, LOOPBACK_HOST, STATUS_OK};

/// How long a stalled connection is kept open before the server thread lets go of it.
const STALL_LIMIT: Duration = Duration::from_secs(5);

/// Port number that asks the operating system for any free port.
const ANY_FREE_PORT: u16 = 0;

/// Size of the buffer one read from a connection fills.
const READ_CHUNK_BYTES: usize = 1024;

/// The byte sequence that ends the headers of an HTTP request.
const HEADER_TERMINATOR: &[u8] = b"\r\n\r\n";

/// Lowercase name of the header that carries the body length, with its colon.
const CONTENT_LENGTH_PREFIX: &str = "content-length:";

/// Body length the stalling script promises and never delivers.
const PROMISED_BODY_BYTES: usize = 100;

/// What the server does with every connection it accepts.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Script {
    /// Read the request, then answer with a status and a JSON body.
    Respond {
        /// Status code of the answer.
        status: u16,

        /// Body of the answer.
        body: &'static str,
    },

    /// Read the request, then close the connection without answering.
    HangUp,

    /// Read the request, then keep the connection open and never answer.
    StaySilent,

    /// Answer with headers that promise a body, then never send it.
    StallTheBody,
}

/// The parts of a request a routed server's handler can look at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequestHead {
    /// Path and query of the request target.
    pub(crate) target: String,

    /// Value of the `Authorization` header, when the request carried one.
    pub(crate) authorization: Option<String>,
}

/// The answer a routed server's handler gives to one request.
#[derive(Debug, Clone)]
pub(crate) struct Reply {
    /// Status code of the answer.
    pub(crate) status: u16,

    /// Value of the `Content-Type` header.
    pub(crate) content_type: String,

    /// Body of the answer.
    pub(crate) body: Vec<u8>,

    /// Whether the answer announces its body length. Without it the body ends where the
    /// connection does.
    pub(crate) has_content_length: bool,
}

/// Decides how a routed server answers one request.
pub(crate) type RouteHandler = Arc<dyn Fn(&RequestHead) -> Reply + Send + Sync>;

/// Start a server whose answer to each request is decided by `route_handler`. The server runs
/// on background threads that end with the test process.
pub(crate) fn serve_routes(route_handler: RouteHandler) -> u16 {
    let tcp_listener =
        TcpListener::bind((LOOPBACK_HOST, ANY_FREE_PORT)).expect("a loopback port can be bound");
    let port = tcp_listener
        .local_addr()
        .expect("a bound listener has an address")
        .port();
    std::thread::spawn(move || {
        for tcp_stream in tcp_listener.incoming().flatten() {
            let route_handler = Arc::clone(&route_handler);
            std::thread::spawn(move || handle_routed(tcp_stream, &route_handler));
        }
    });
    port
}

/// Start a server on a free loopback port and return the port. The server runs on background
/// threads that end with the test process.
pub(crate) fn serve(server_script: Script) -> u16 {
    let tcp_listener =
        TcpListener::bind((LOOPBACK_HOST, ANY_FREE_PORT)).expect("a loopback port can be bound");
    let port = tcp_listener
        .local_addr()
        .expect("a bound listener has an address")
        .port();
    std::thread::spawn(move || {
        for tcp_stream in tcp_listener.incoming().flatten() {
            std::thread::spawn(move || handle(tcp_stream, server_script));
        }
    });
    port
}

/// A port nothing listens on. The socket stays bound without listening until the test process
/// ends, so a server of a test running in parallel cannot be given the same port.
pub(crate) fn closed_port() -> u16 {
    let reserved_socket = TcpSocket::new_v4().expect("a socket can be created");
    reserved_socket
        .bind(SocketAddr::from((Ipv4Addr::LOCALHOST, ANY_FREE_PORT)))
        .expect("a loopback port can be bound");
    let port = reserved_socket
        .local_addr()
        .expect("a bound socket has an address")
        .port();
    std::mem::forget(reserved_socket);
    port
}

/// Serve one connection according to `script`.
fn handle(mut tcp_stream: TcpStream, server_script: Script) {
    // A connection that only checks reachability sends nothing, which ends the read here.
    if !has_read_request(&mut tcp_stream) {
        return;
    }

    match server_script {
        Script::Respond { status, body } => {
            let response = format!(
                "HTTP/1.1 {status} Scripted\r\nContent-Type: {JSON_CONTENT_TYPE}\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            // The client may have given up already; there is nobody to tell.
            let _ = tcp_stream.write_all(response.as_bytes());
        }
        Script::HangUp => {}
        Script::StaySilent => std::thread::sleep(STALL_LIMIT),
        Script::StallTheBody => {
            let headers = format!(
                "HTTP/1.1 {STATUS_OK} Scripted\r\nContent-Length: {PROMISED_BODY_BYTES}\r\n\
                 Connection: close\r\n\r\n"
            );
            // The client may have given up already; there is nobody to tell.
            let _ = tcp_stream.write_all(headers.as_bytes());
            std::thread::sleep(STALL_LIMIT);
        }
    }
}

/// Serve one connection by asking `route_handler` for the answer.
fn handle_routed(mut tcp_stream: TcpStream, route_handler: &RouteHandler) {
    let Some(head_text) = read_request(&mut tcp_stream) else {
        return;
    };

    let request_head = parse_request_head(&head_text);
    let reply = route_handler(&request_head);
    let mut headers = format!(
        "HTTP/1.1 {} Scripted\r\nContent-Type: {}\r\nConnection: close\r\n",
        reply.status, reply.content_type
    );
    if reply.has_content_length {
        headers.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
    }
    headers.push_str("\r\n");
    // The client may stop reading once it has the headers; there is nobody to tell.
    let _ = tcp_stream.write_all(headers.as_bytes());
    let _ = tcp_stream.write_all(&reply.body);
}

/// The target and `Authorization` header of the request whose head is `head_text`.
fn parse_request_head(head_text: &str) -> RequestHead {
    let target = head_text
        .lines()
        .next()
        .and_then(|request_line| request_line.split_whitespace().nth(1))
        .unwrap_or("")
        .to_owned();
    let authorization = head_text.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("authorization")
            .then(|| value.trim().to_owned())
    });
    RequestHead {
        target,
        authorization,
    }
}

/// Read one request, headers and body. False when the peer closed before sending a request.
fn has_read_request(tcp_stream: &mut TcpStream) -> bool {
    read_request(tcp_stream).is_some()
}

/// Read one request, headers and body, and return the text of its head. `None` when the peer
/// closed before sending a request.
fn read_request(tcp_stream: &mut TcpStream) -> Option<String> {
    let mut received = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK_BYTES];
    let header_end = loop {
        if let Some(position) = received
            .windows(HEADER_TERMINATOR.len())
            .position(|window| window == HEADER_TERMINATOR)
        {
            break position + HEADER_TERMINATOR.len();
        }

        match tcp_stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(count) => received.extend_from_slice(&chunk[..count]),
        }
    };
    let head_text = String::from_utf8_lossy(&received[..header_end]).into_owned();
    let content_length = head_text
        .to_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix(CONTENT_LENGTH_PREFIX))
        // A length that is not a number counts as no body.
        .and_then(|length_text| length_text.trim().parse::<usize>().ok())
        .unwrap_or(0);

    // Reading the whole body first keeps the close from turning into a connection reset that
    // would swallow the answer.
    while received.len() < header_end + content_length {
        match tcp_stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(count) => received.extend_from_slice(&chunk[..count]),
        }
    }
    Some(head_text)
}
