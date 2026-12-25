# Copyright 2026 Naotsun. Licensed under the MIT License.

"""An in-process fake of the editor's HTTP surface, for tests that attach to an already running editor.

It mirrors the native fake editor (test-support/fake-editor): the same routes, the same commands and the same
statistics route, so a test can use either one without changing its expectations.

Beyond that it can be told to behave like an editor under stress: to answer one command slowly, to start listening
late, to answer RestartEditor and GetRestartStatus the way the editor does, and to report other versions.
"""

from __future__ import annotations

import hashlib
import hmac
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Final
from urllib.parse import parse_qs, urlsplit

# Test command that makes the fake editor answer its /mcp request with the HTTP status given in Params.Status
# and the text given in Params.Body, so that the bridge's mapping of HTTP failures can be observed.
HTTP_STATUS_COMMAND: Final[str] = "UAIP.Test.HttpStatus"

# Test command that makes the fake editor close the connection without answering the request it carries.
DISCONNECT_COMMAND: Final[str] = "UAIP.Test.Disconnect"

# Test command that answers with every artifact registered through FakeUeServer.add_artifact.
ARTIFACTS_COMMAND: Final[str] = "UAIP.Test.Artifacts"

# Fully qualified name of the command that asks the editor to exit.
SHUTDOWN_COMMAND: Final[str] = "UAIP.Editor.Workspace.ShutdownEditor"

# Artifact id the fake hands out and serves.
FAKE_ARTIFACT_ID: Final[str] = "0123456789abcdef0123456789abcdef"

# Body served for the fake artifact.
FAKE_ARTIFACT_BODY: Final[bytes] = b"fake artifact body"

# Version the fake HealthCheck reports unless a test changes it.
FAKE_UAIP_VERSION: Final[str] = "1.3.0"

# Bridge floor the fake HealthCheck reports unless a test changes it.
FAKE_MIN_BRIDGE_VERSION: Final[str] = "1.0.0"

# Process id the fake reports for itself in restart answers.
FAKE_PROCESS_ID: Final[int] = 4242

# Attempt id the fake hands out for an accepted restart.
FAKE_RESTART_ATTEMPT_ID: Final[str] = "FAKEATTEMPT0001"

# Close deadline the fake reports for an accepted restart, in seconds.
FAKE_CLOSE_DEADLINE_SECONDS: Final[int] = 5

# Restart outcome: the attempt stays in the closing state for ever.
RESTART_OUTCOME_PENDING: Final[str] = "Pending"

# Restart outcome: the attempt is accepted and then declined by the editor.
RESTART_OUTCOME_DECLINED: Final[str] = "Declined"

# Fully qualified name of the command that asks the editor to restart.
RESTART_COMMAND: Final[str] = "UAIP.Editor.Workspace.RestartEditor"

# Fully qualified name of the command that reports how a restart attempt stands.
RESTART_STATUS_COMMAND: Final[str] = "UAIP.Editor.Workspace.GetRestartStatus"

# Name of the command that waits Params.DelaySeconds before it answers.
SLOW_COMMAND: Final[str] = "UAIP.Test.Slow"


class FakeUeServer:
    """Serves the editor routes on 127.0.0.1 until stop() is called."""

    def __init__(
        self,
        port: int,
        project_file: str,
        secret: str,
        *,
        is_keep_alive: bool = True,
        listen_delay_seconds: float = 0.0,
    ) -> None:
        # Port the server listens on.
        self.port = port

        # Project file path the fake HealthCheck reports.
        self.project_file = project_file

        # Instance secret the proof is signed with. The test writes the same value to the secret file.
        self.secret = secret

        # Whether connections stay open after a response.
        self.is_keep_alive = is_keep_alive

        # Time between start() and the moment the port begins to listen, in seconds.
        self.listen_delay_seconds = listen_delay_seconds

        # Version the HealthCheck reports as the editor's own. A test may change it while the server runs.
        self.uaip_version = FAKE_UAIP_VERSION

        # Oldest bridge version the HealthCheck says it accepts. A test may change it while the server runs.
        self.min_bridge_version = FAKE_MIN_BRIDGE_VERSION

        # Whether the instance-proof route exists. A verified proof settles which editor this is, so a test that wants
        # the project reported by HealthCheck to decide switches the route off, as on an editor without it.
        self.has_instance_proof = True

        # How an accepted RestartEditor attempt ends: RESTART_OUTCOME_PENDING or RESTART_OUTCOME_DECLINED.
        self.restart_outcome = RESTART_OUTCOME_PENDING

        # ErrorCode GetRestartStatus fails with for the attempt the fake handed out; None reports the attempt as
        # restart_outcome says.
        self.restart_status_error_code: str | None = None

        # Text of the ErrorMessage the editor refuses ShutdownEditor with; None lets the command fall through to
        # the unknown-command answer.
        self.shutdown_refusal_message: str | None = None

        # Artifacts registered by add_artifact, by id: (content type, body).
        self.artifacts: dict[str, tuple[str, bytes]] = {}

        # Ids of artifacts that are served without a Content-Length header, as a chunked or streamed body is.
        self.unframed_artifact_ids: set[str] = set()

        # Number of connections accepted so far.
        self.connection_count = 0

        # Every request seen: method, path, the 1-based number of the connection that carried it and, for a
        # tool call, the command name.
        self.requests: list[dict[str, Any]] = []

        # Guards the counters above, which connection threads update.
        self._lock = threading.Lock()

        # Set when stop() was called, so that a server still waiting to listen never binds afterwards.
        self._is_stopped = threading.Event()

        # The HTTP server; None until the port begins to listen.
        self._server: ThreadingHTTPServer | None = None

        # Thread that waits for the listen delay and then serves.
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def _build_server(self) -> ThreadingHTTPServer:
        """Bind the port and return the HTTP server that routes into this object."""
        server_state = self

        class _Handler(BaseHTTPRequestHandler):
            """Handles one connection; the protocol version enables keep-alive."""

            protocol_version = "HTTP/1.1"

            def setup(self) -> None:
                """Number the connection when it is accepted."""
                super().setup()
                with server_state._lock:
                    server_state.connection_count += 1
                    self.connection_number = server_state.connection_count

            def log_message(self, format: str, *arguments: Any) -> None:  # noqa: A002
                """Silence the default access log."""
                del format, arguments

            def _handle(self) -> None:
                """Route the request and write the response."""
                length = int(self.headers.get("Content-Length", "0"))
                body = (self.rfile.read(length) if length else b"")
                record: dict[str, Any] = {
                    "Method": self.command,
                    "Path": urlsplit(self.path).path,
                    "Connection": self.connection_number,
                }
                command_name = server_state._peek_command_name(body)
                if command_name is not None:
                    record["CommandName"] = command_name
                    record["ArgumentKeys"] = server_state._peek_argument_keys(body)
                with server_state._lock:
                    server_state.requests.append(record)
                if command_name == DISCONNECT_COMMAND:
                    self.close_connection = True
                    return
                status, content_type, payload = server_state.route(self.command, self.path, body)
                is_unframed = server_state.is_unframed(self.path)
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                if not is_unframed:
                    self.send_header("Content-Length", str(len(payload)))
                should_close = (
                    is_unframed or
                    (not server_state.is_keep_alive) or
                    self.headers.get("Connection", "") == "close"
                )
                self.send_header("Connection", ("close" if should_close else "keep-alive"))
                self.end_headers()
                try:
                    if self.command != "HEAD":
                        self.wfile.write(payload)
                except OSError:
                    # The client stopped reading, which a bridge does when a body exceeds its limit.
                    should_close = True
                self.close_connection = should_close

            do_GET = _handle
            do_POST = _handle
            do_HEAD = _handle

        http_server = ThreadingHTTPServer(("127.0.0.1", self.port), _Handler)
        http_server.daemon_threads = True
        return http_server

    def _serve(self) -> None:
        """Wait for the listen delay, bind the port and serve until stop() is called."""
        if self.listen_delay_seconds > 0 and self._is_stopped.wait(self.listen_delay_seconds):
            return
        with self._lock:
            if self._is_stopped.is_set():
                return
            http_server = self._build_server()
            self._server = http_server
        http_server.serve_forever()

    def start(self) -> None:
        """Start serving in a background thread. With no listen delay the port listens when this returns."""
        if self.listen_delay_seconds <= 0:
            self._server = self._build_server()
            self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def stop(self) -> None:
        """Stop serving and release the port."""
        self._is_stopped.set()
        with self._lock:
            http_server = self._server
        if http_server is not None:
            http_server.shutdown()
            http_server.server_close()

    def add_artifact(self, content_type: str, body: bytes, *, has_content_length: bool = True) -> str:
        """Register an artifact the editor lists through ARTIFACTS_COMMAND and serves, and return its id."""
        with self._lock:
            artifact_id = format(len(self.artifacts) + 1, "032x")
            self.artifacts[artifact_id] = (content_type, body)
            if not has_content_length:
                self.unframed_artifact_ids.add(artifact_id)
        return artifact_id

    def is_unframed(self, target: str) -> bool:
        """Whether the request target names an artifact that is served without a Content-Length header."""
        path = urlsplit(target).path
        prefix = "/uaip/artifacts/"
        return path.startswith(prefix) and path[len(prefix):] in self.unframed_artifact_ids

    def commands_seen(self, command_name: str) -> int:
        """Count the tool calls that carried this command name."""
        with self._lock:
            return sum(1 for request in self.requests if request.get("CommandName") == command_name)

    @staticmethod
    def _peek_command_name(body: bytes) -> str | None:
        """Return the CommandName of a posted tool call, or None when the body is anything else."""
        try:
            request = json.loads(body)
        except ValueError:
            return None
        if not isinstance(request, dict) or request.get("method") != "tools/call":
            return None
        params = request.get("params")
        arguments = (params.get("arguments") if isinstance(params, dict) else None)
        command_name = (arguments.get("CommandName") if isinstance(arguments, dict) else None)
        return (command_name if isinstance(command_name, str) else None)

    @staticmethod
    def _peek_argument_keys(body: bytes) -> list[str]:
        """Return the keys of the arguments of a posted tool call, in the order they were sent."""
        try:
            request = json.loads(body)
            return list(request["params"]["arguments"].keys())
        except (ValueError, KeyError, TypeError, AttributeError):
            return []

    @staticmethod
    def _peek_http_status(body: bytes) -> tuple[int, str] | None:
        """Return (status, body text) when the body is a tool call of the HTTP-status test command."""
        try:
            arguments = json.loads(body)["params"]["arguments"]
        except (ValueError, KeyError, TypeError):
            return None
        if not isinstance(arguments, dict) or arguments.get("CommandName") != HTTP_STATUS_COMMAND:
            return None
        params = arguments.get("Params")
        if not isinstance(params, dict):
            return None
        return int(params.get("Status", 500)), str(params.get("Body", ""))

    def route(self, method: str, target: str, body: bytes) -> tuple[int, str, bytes]:
        """Map a request to (status, content type, payload)."""
        parts = urlsplit(target)
        if method == "GET" and parts.path == "/uaip/instance-proof" and self.has_instance_proof:
            challenge = parse_qs(parts.query).get("challenge", [""])[0]
            return 200, "application/json", json.dumps(self._instance_proof(challenge)).encode()
        if method == "POST" and parts.path == "/mcp":
            forced_status = self._peek_http_status(body)
            if forced_status is not None:
                return forced_status[0], "text/plain", forced_status[1].encode()
            return 200, "application/json", json.dumps(self._handle_mcp(body)).encode()
        if method in ("GET", "HEAD") and parts.path.startswith("/uaip/artifacts/"):
            artifact_id = parts.path.rsplit("/", 1)[-1]
            content_type, artifact_body = self.artifacts.get(artifact_id, ("text/plain", FAKE_ARTIFACT_BODY))
            return 200, content_type, artifact_body
        if method == "GET" and parts.path == "/__fake/stats":
            with self._lock:
                statistics = {"Connections": self.connection_count, "Requests": list(self.requests)}
            return 200, "application/json", json.dumps(statistics).encode()
        return 404, "text/plain", b"not found"

    def _instance_proof(self, challenge: str) -> dict[str, Any]:
        """Build the signed /uaip/instance-proof response."""
        message = f"uaip-instance-proof-v1\n{challenge}\n{self.port}\nMCPOnly\nfalse"
        proof = hmac.new(self.secret.encode("ascii"), message.encode("utf-8"), hashlib.sha1).hexdigest()
        return {
            "Algorithm": "HMAC-SHA1",
            "Version": 1,
            "Port": self.port,
            "Mode": "MCPOnly",
            "AuthRequired": False,
            "Proof": proof,
        }

    def _handle_mcp(self, body: bytes) -> dict[str, Any]:
        """Answer one JSON-RPC request posted to /mcp."""
        try:
            request = json.loads(body)
        except ValueError:
            return {"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": "Parse error"}}
        request_id = request.get("id")
        method = request.get("method")
        if method == "ping":
            result: dict[str, Any] = {}
        elif method == "initialize":
            result = {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "fake-ue-server", "version": self.uaip_version},
            }
        elif method == "tools/call":
            inner = self._execute_command(request.get("params", {}).get("arguments", {}))
            # The editor's /mcp route adds no isError; the bridge has to read the failure from the envelope.
            result = {"content": [{"type": "text", "text": json.dumps(inner)}]}
        else:
            return {"jsonrpc": "2.0", "id": request_id, "error": {"code": -32601, "message": "Method not found"}}
        return {"jsonrpc": "2.0", "id": request_id, "result": result}

    def _execute_command(self, arguments: dict[str, Any]) -> dict[str, Any]:
        """Run one UAIP command and return the inner response object."""
        command = arguments.get("CommandName", "")
        params = arguments.get("Params")
        if command == "UAIP.Core.HealthCheck":
            return {
                "Success": True,
                "Result": {
                    "UAIPVersion": self.uaip_version,
                    "MinBridgeVersion": self.min_bridge_version,
                    "ProjectFilePath": self.project_file,
                },
            }
        if command == "UAIP.Test.Echo":
            return {"Success": True, "Result": {"Params": params}}
        if command == SLOW_COMMAND:
            delay_seconds = (params.get("DelaySeconds", 0) if isinstance(params, dict) else 0)
            time.sleep(float(delay_seconds))
            return {"Success": True, "Result": {"Params": params}}
        if command == "UAIP.Test.Artifact":
            return {
                "Success": True,
                "Result": {},
                "Artifacts": [{"ArtifactId": FAKE_ARTIFACT_ID, "ContentType": "text/plain"}],
            }
        if command == ARTIFACTS_COMMAND:
            with self._lock:
                registered = list(self.artifacts.items())
            return {
                "Success": True,
                "Result": {},
                "Artifacts": [
                    {"ArtifactId": artifact_id, "ContentType": content_type}
                    for artifact_id, (content_type, _body) in registered
                ],
            }
        if command == SHUTDOWN_COMMAND and self.shutdown_refusal_message is not None:
            return {
                "Success": False,
                "ErrorCode": "PreconditionFailed",
                "ErrorMessage": self.shutdown_refusal_message,
            }
        if command == RESTART_COMMAND:
            return {
                "Success": True,
                "Result": {
                    "AttemptId": FAKE_RESTART_ATTEMPT_ID,
                    "ProcessId": FAKE_PROCESS_ID,
                    "CloseDeadlineSeconds": FAKE_CLOSE_DEADLINE_SECONDS,
                },
            }
        if command == RESTART_STATUS_COMMAND:
            return self._restart_status(params)
        return {
            "Success": False,
            "ErrorCode": "CommandNotFound",
            "ErrorMessage": "The fake editor does not know this command.",
        }

    def _restart_status(self, params: Any) -> dict[str, Any]:
        """Answer GetRestartStatus for the one attempt the fake hands out."""
        attempt_id = (params.get("AttemptId") if isinstance(params, dict) else None)
        if attempt_id != FAKE_RESTART_ATTEMPT_ID:
            return {"Success": False, "ErrorCode": "NotFound", "ErrorMessage": "The attempt is not known."}

        # A failed query is still an HTTP 200 whose body carries the ErrorCode, as the editor answers it.
        if self.restart_status_error_code is not None:
            return {
                "Success": False,
                "ErrorCode": self.restart_status_error_code,
                "ErrorMessage": "The fake editor fails the status query.",
            }

        result: dict[str, Any] = {"AttemptId": FAKE_RESTART_ATTEMPT_ID, "ProcessId": FAKE_PROCESS_ID}
        if self.restart_outcome == RESTART_OUTCOME_DECLINED:
            result.update(
                {
                    "State": "Declined",
                    "DeclineReason": "FakeDecline",
                    "DeclineDetail": "The fake editor declines every restart.",
                    "Remedy": "Save your work, then call RestartEditor again.",
                    "OutcomeErrorCode": "PreconditionFailed",
                    "OutcomeErrorMessage": "The restart was declined.",
                }
            )
        else:
            result["State"] = "Closing"
        return {"Success": True, "Result": result}
