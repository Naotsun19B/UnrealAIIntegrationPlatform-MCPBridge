//! Message framing on stdio: one JSON-RPC message per line.
//!
//! [`LineReader`] cuts the byte stream into lines with an upper bound on the size of one line,
//! and [`classify`] turns a line into a [`Frame`]. A JSON-RPC batch (an array) is never
//! treated as a request: it is answered with `-32600` whichever protocol version was
//! negotiated.

use std::io::{self, BufRead};

use serde_json::{json, Value};

use super::echoed_id::is_echoable_id;

/// JSON-RPC: the line is not valid JSON.
pub(crate) const PARSE_ERROR: i64 = -32700;

/// JSON-RPC: the message is not a valid request (a batch, a wrong shape, an oversized line).
pub(crate) const INVALID_REQUEST: i64 = -32600;

/// JSON-RPC: the method does not exist.
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;

/// JSON-RPC: the parameters are invalid (also an unknown tool name).
pub(crate) const INVALID_PARAMS: i64 = -32602;

/// The JSON-RPC version string every message carries.
const JSONRPC_VERSION: &str = "2.0";

/// The message answered for a request id that is not a bounded visible string or a safe integer.
const INVALID_ID_MESSAGE: &str = "Invalid Request: id must be a string of at most 128 visible \
characters or an integer within \u{b1}(2^53-1)";

/// The field that names the JSON-RPC version.
const JSONRPC_KEY: &str = "jsonrpc";

/// The field that carries the request id.
const ID_KEY: &str = "id";

/// The field that carries the method name.
const METHOD_KEY: &str = "method";

/// The field that carries the parameters.
const PARAMS_KEY: &str = "params";

/// The field that carries the result of a success response.
const RESULT_KEY: &str = "result";

/// The field that carries the error of an error response.
const ERROR_KEY: &str = "error";

/// The field of an error that carries its code.
const ERROR_CODE_KEY: &str = "code";

/// The field of an error that carries its message.
const ERROR_MESSAGE_KEY: &str = "message";

/// Upper bound on one input line, in bytes. The Python bridge's SDK reads lines without a
/// limit, so any bound is the same or stricter; this one leaves room for the largest command
/// payloads while keeping a runaway line from exhausting memory.
pub(crate) const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

/// What the line reader produced.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LineEvent {
    /// One complete line, without its line terminator.
    Line(Vec<u8>),
    /// A line longer than the limit was read to its end and thrown away.
    Oversized,
    /// The input ended.
    Eof,
}

/// Reads lines from a buffered reader, never holding more than `max_bytes` of one line.
pub(crate) struct LineReader<R> {
    reader: R,
    max_bytes: usize,
}

impl<R: BufRead> LineReader<R> {
    /// A reader that rejects lines longer than `max_bytes`.
    pub(crate) fn new(reader: R, max_bytes: usize) -> Self {
        Self { reader, max_bytes }
    }

    /// Read the next line. An oversized line is consumed up to its end, so the next call
    /// starts at the following line and the connection stays usable.
    pub(crate) fn next_event(&mut self) -> io::Result<LineEvent> {
        let mut line: Vec<u8> = Vec::new();
        let mut is_oversized = false;
        loop {
            let available = match self.reader.fill_buf() {
                Ok(available) => available,
                Err(read_error) if read_error.kind() == io::ErrorKind::Interrupted => continue,
                Err(read_error) => return Err(read_error),
            };
            if available.is_empty() {
                // The input ended. A last line without a terminator still counts.
                return Ok(if is_oversized {
                    LineEvent::Oversized
                } else if line.is_empty() {
                    LineEvent::Eof
                } else {
                    LineEvent::Line(strip_carriage_return(line))
                });
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let chunk_length = newline.unwrap_or(available.len());
            if !is_oversized {
                if line.len() + chunk_length > self.max_bytes {
                    is_oversized = true;
                    line = Vec::new();
                } else {
                    line.extend_from_slice(&available[..chunk_length]);
                }
            }
            match newline {
                Some(position) => {
                    self.reader.consume(position + 1);
                    return Ok(if is_oversized {
                        LineEvent::Oversized
                    } else {
                        LineEvent::Line(strip_carriage_return(line))
                    });
                }
                None => self.reader.consume(chunk_length),
            }
        }
    }
}

/// Drop one trailing carriage return, so CRLF input reads like LF input.
fn strip_carriage_return(mut line: Vec<u8>) -> Vec<u8> {
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    line
}

/// A JSON-RPC request or notification id.
pub(crate) type RequestId = Value;

/// A line, classified.
#[derive(Debug, PartialEq)]
pub(crate) enum Frame {
    /// An empty or whitespace-only line. Ignored.
    Blank,
    /// A request: it has an id and expects a response.
    Request {
        /// The request id (a string or a number).
        id: RequestId,
        /// Method name.
        method: String,
        /// Parameters, `Null` when absent.
        params: Value,
    },
    /// A notification: no id, no response.
    Notification {
        /// Method name.
        method: String,
        /// Parameters, `Null` when absent.
        params: Value,
    },
    /// A response from the client to something the server sent. The bridge sends no
    /// requests, so these are ignored.
    ClientResponse,
    /// A line that must be answered with an error and nothing else.
    Reject {
        /// Id to answer under; `None` is sent as `null` (the id could not be read).
        id: Option<RequestId>,
        /// JSON-RPC error code.
        code: i64,
        /// Error message.
        message: &'static str,
    },
}

/// Whether the value may serve as a request id: a visible string of bounded length, or an
/// integer within the exactly representable range.
fn is_valid_id(id: &Value) -> bool {
    is_echoable_id(id)
}

/// Classify one input line.
pub(crate) fn classify(line: &[u8]) -> Frame {
    if line.iter().all(u8::is_ascii_whitespace) {
        return Frame::Blank;
    }
    let value: Value = match serde_json::from_slice(line) {
        Ok(value) => value,
        Err(_) => {
            return Frame::Reject {
                id: None,
                code: PARSE_ERROR,
                message: "Parse error",
            };
        }
    };
    let Value::Object(mut message) = value else {
        // An array is a batch; anything else is not a message at all.
        return Frame::Reject {
            id: None,
            code: INVALID_REQUEST,
            message: "Invalid Request: JSON-RPC batches are not supported",
        };
    };

    let id = message.remove(ID_KEY);
    let reject_with_id = |message: &'static str| Frame::Reject {
        id: id.clone().filter(is_valid_id),
        code: INVALID_REQUEST,
        message,
    };

    if message.get(JSONRPC_KEY) != Some(&Value::String(JSONRPC_VERSION.to_owned())) {
        return reject_with_id("Invalid Request: jsonrpc must be \"2.0\"");
    }

    let Some(method) = message.remove(METHOD_KEY) else {
        // No method: a response to a server request, or garbage.
        return if id.is_some()
            && (message.contains_key(RESULT_KEY) || message.contains_key(ERROR_KEY))
        {
            Frame::ClientResponse
        } else {
            reject_with_id("Invalid Request: no method")
        };
    };
    let Value::String(method) = method else {
        return reject_with_id("Invalid Request: method must be a string");
    };
    let params = message.remove(PARAMS_KEY).unwrap_or(Value::Null);

    match id {
        None => Frame::Notification { method, params },
        Some(id) if is_valid_id(&id) => Frame::Request { id, method, params },
        Some(_) => Frame::Reject {
            id: None,
            code: INVALID_REQUEST,
            message: INVALID_ID_MESSAGE,
        },
    }
}

/// A success response.
pub(crate) fn success_response(request_id: &RequestId, result: Value) -> Value {
    json!({
        (JSONRPC_KEY): JSONRPC_VERSION,
        (ID_KEY): request_id,
        (RESULT_KEY): result,
    })
}

/// An error response. `None` is sent as a `null` id.
pub(crate) fn error_response(id: Option<&RequestId>, code: i64, message: &str) -> Value {
    json!({
        (JSONRPC_KEY): JSONRPC_VERSION,
        (ID_KEY): id.cloned().unwrap_or(Value::Null),
        (ERROR_KEY): {(ERROR_CODE_KEY): code, (ERROR_MESSAGE_KEY): message},
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Read every event until the input ends.
    fn events(input: &[u8], max_bytes: usize) -> Vec<LineEvent> {
        let mut line_reader = LineReader::new(Cursor::new(input.to_vec()), max_bytes);
        let mut events = Vec::new();
        loop {
            let event = line_reader.next_event().unwrap();
            let is_end = event == LineEvent::Eof;
            events.push(event);
            if is_end {
                return events;
            }
        }
    }

    #[test]
    fn lines_are_split_and_carriage_returns_stripped() {
        assert_eq!(
            events(b"a\r\nb\nc", 100),
            vec![
                LineEvent::Line(b"a".to_vec()),
                LineEvent::Line(b"b".to_vec()),
                LineEvent::Line(b"c".to_vec()),
                LineEvent::Eof,
            ]
        );
    }

    #[test]
    fn an_oversized_line_is_dropped_and_the_next_one_still_arrives() {
        assert_eq!(
            events(b"0123456789\nok\n", 5),
            vec![
                LineEvent::Oversized,
                LineEvent::Line(b"ok".to_vec()),
                LineEvent::Eof,
            ]
        );
    }

    #[test]
    fn an_oversized_line_at_the_end_of_input_is_reported_once() {
        assert_eq!(
            events(b"0123456789", 5),
            vec![LineEvent::Oversized, LineEvent::Eof]
        );
    }

    #[test]
    fn a_line_exactly_at_the_limit_is_accepted() {
        assert_eq!(
            events(b"12345\n", 5),
            vec![LineEvent::Line(b"12345".to_vec()), LineEvent::Eof]
        );
    }

    #[test]
    fn a_request_with_an_unechoable_id_is_refused_under_a_null_id() {
        let oversized = format!(
            r#"{{"jsonrpc":"2.0","id":"{}","method":"ping"}}"#,
            "a".repeat(129)
        );
        for line in [
            oversized.as_str(),
            r#"{"jsonrpc":"2.0","id":9007199254740992,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":"a\u202eb","method":"ping"}"#,
        ] {
            assert_eq!(
                classify(line.as_bytes()),
                Frame::Reject {
                    id: None,
                    code: INVALID_REQUEST,
                    message: INVALID_ID_MESSAGE
                },
                "{line}"
            );
        }
    }

    #[test]
    fn a_request_with_an_integral_float_id_is_accepted_as_written() {
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","id":1e3,"method":"ping"}"#),
            Frame::Request {
                id: json!(1e3),
                method: "ping".to_owned(),
                params: Value::Null
            }
        );
    }

    #[test]
    fn requests_notifications_and_blank_lines_are_told_apart() {
        assert_eq!(classify(b"  \t"), Frame::Blank);
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#),
            Frame::Request {
                id: json!(1),
                method: "ping".to_owned(),
                params: Value::Null
            }
        );
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            Frame::Notification {
                method: "notifications/initialized".to_owned(),
                params: Value::Null
            }
        );
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","id":"a","result":{}}"#),
            Frame::ClientResponse
        );
    }

    #[test]
    fn a_batch_is_invalid_request_with_a_null_id() {
        let frame = classify(br#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#);
        assert!(matches!(
            frame,
            Frame::Reject {
                id: None,
                code: INVALID_REQUEST,
                ..
            }
        ));
    }

    #[test]
    fn garbage_is_a_parse_error() {
        assert!(matches!(
            classify(b"{not json"),
            Frame::Reject {
                code: PARSE_ERROR,
                ..
            }
        ));
    }

    #[test]
    fn a_bad_shape_keeps_a_readable_id() {
        let frame = classify(br#"{"jsonrpc":"2.0","id":7,"method":5}"#);
        assert!(matches!(
            frame,
            Frame::Reject {
                id: Some(_),
                code: INVALID_REQUEST,
                ..
            }
        ));
        assert!(matches!(
            classify(br#"{"jsonrpc":"1.0","id":7,"method":"ping"}"#),
            Frame::Reject {
                code: INVALID_REQUEST,
                ..
            }
        ));
        assert!(matches!(
            classify(br#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#),
            Frame::Reject { id: None, .. }
        ));
    }

    #[test]
    fn error_response_uses_null_when_the_id_is_unknown() {
        let response = error_response(None, PARSE_ERROR, "Parse error");
        assert_eq!(response["id"], Value::Null);
        assert_eq!(response["error"]["code"], json!(PARSE_ERROR));
    }
}
