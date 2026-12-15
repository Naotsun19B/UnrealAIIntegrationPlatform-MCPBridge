# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Runs a bridge as a child process and speaks line-delimited JSON-RPC to it over stdio."""

from __future__ import annotations

import json
import queue
import signal
import subprocess
import sys
import threading
from typing import Any, Final

# Protocol version sent in initialize. The bridges accept it on both implementations.
PROTOCOL_VERSION: Final[str] = "2025-06-18"

# Default time to wait for one message from the bridge, in seconds.
DEFAULT_READ_TIMEOUT_SECONDS: Final[float] = 30.0


def parse_envelope(text: str) -> dict[str, Any]:
    """Return the UAIP envelope held in the text content of a tool result.

    The editor's /mcp route puts the envelope of a command into an MCP result, and the bridge passes that whole
    result on as one text. A forwarded command therefore carries the envelope one level deeper than an answer the
    bridge composed itself. Both are accepted here.
    """
    outer = json.loads(text)
    if isinstance(outer, dict) and "Success" not in outer and outer.get("content"):
        return json.loads(outer["content"][0]["text"])
    return outer


class BridgeProcess:
    """A running bridge with its stdin, stdout and stderr connected to the test."""

    def __init__(self, command: list[str], environment: dict[str, str], *, is_new_process_group: bool = False) -> None:
        # Lines the bridge wrote to stdout, in order. None marks the end of the stream.
        self._stdout_lines: queue.Queue[str | None] = queue.Queue()

        # Everything the bridge wrote to stderr.
        self._stderr_chunks: list[str] = []

        # Id given to the next request sent through request().
        self._next_request_id = 1

        creation_flags = 0
        if is_new_process_group and sys.platform == "win32":
            creation_flags = subprocess.CREATE_NEW_PROCESS_GROUP

        # The child process itself.
        self.process = subprocess.Popen(
            command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=environment,
            creationflags=creation_flags,
        )
        threading.Thread(target=self._pump_stdout, daemon=True).start()
        threading.Thread(target=self._pump_stderr, daemon=True).start()

    def _pump_stdout(self) -> None:
        """Move stdout lines into the queue until the stream ends."""
        assert self.process.stdout is not None
        for raw_line in self.process.stdout:
            self._stdout_lines.put(raw_line.decode("utf-8", errors="replace").rstrip("\r\n"))
        self._stdout_lines.put(None)

    def _pump_stderr(self) -> None:
        """Collect stderr text until the stream ends."""
        assert self.process.stderr is not None
        for raw_line in self.process.stderr:
            self._stderr_chunks.append(raw_line.decode("utf-8", errors="replace"))

    @property
    def stderr_text(self) -> str:
        """Everything the bridge wrote to stderr so far."""
        return "".join(self._stderr_chunks)

    def send_raw(self, text: str) -> None:
        """Write one line (a newline is appended) to the bridge's stdin."""
        assert self.process.stdin is not None
        self.process.stdin.write(text.encode("utf-8") + b"\n")
        self.process.stdin.flush()

    def send(self, message: Any) -> None:
        """Write one JSON message as a single line."""
        self.send_raw(json.dumps(message))

    def read_line(self, timeout_seconds: float = DEFAULT_READ_TIMEOUT_SECONDS) -> str | None:
        """Return the next stdout line, or None when the stream ended or nothing arrived in time."""
        try:
            return self._stdout_lines.get(timeout=timeout_seconds)
        except queue.Empty:
            return None

    def read_message(self, timeout_seconds: float = DEFAULT_READ_TIMEOUT_SECONDS) -> Any:
        """Return the next stdout line parsed as JSON, or None when none arrived."""
        line = self.read_line(timeout_seconds)
        return (json.loads(line) if line else None)

    def read_response(self, request_id: Any, timeout_seconds: float = DEFAULT_READ_TIMEOUT_SECONDS) -> Any:
        """Return the response with the given id, skipping notifications. None when it never arrives."""
        while True:
            message = self.read_message(timeout_seconds)
            if message is None:
                return None
            if isinstance(message, dict) and message.get("id") == request_id and "method" not in message:
                return message

    def request(self, method: str, params: dict[str, Any] | None = None, timeout_seconds: float = 60.0) -> Any:
        """Send a request with a fresh id and return its response."""
        request_id = self._next_request_id
        self._next_request_id += 1
        self.send({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params or {}})
        return self.read_response(request_id, timeout_seconds)

    def initialize(self) -> Any:
        """Run the initialize handshake and return the initialize response."""
        response = self.request(
            "initialize",
            {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "conformance", "version": "0"},
            },
        )
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        return response

    def call_tool(self, name: str, arguments: dict[str, Any], timeout_seconds: float = 120.0) -> dict[str, Any] | None:
        """Call a tool and return the parsed UAIP envelope (see parse_envelope).

        Returns None when the response carries no text content (for example a JSON-RPC error).
        """
        response = self.request("tools/call", {"name": name, "arguments": arguments}, timeout_seconds)
        if not isinstance(response, dict):
            return None
        content = response.get("result", {}).get("content", [])
        if not content or content[0].get("type") != "text":
            return None
        return parse_envelope(content[0]["text"])

    def close_stdin(self) -> None:
        """Close the bridge's stdin, which is how an MCP client says goodbye."""
        assert self.process.stdin is not None
        self.process.stdin.close()

    def send_ctrl_break(self) -> None:
        """Deliver CTRL_BREAK_EVENT to the bridge's process group (Windows only)."""
        self.process.send_signal(signal.CTRL_BREAK_EVENT)  # type: ignore[attr-defined]

    def wait_exit(self, timeout_seconds: float) -> int | None:
        """Return the exit code, or None when the bridge is still running after the timeout."""
        try:
            return self.process.wait(timeout=timeout_seconds)
        except subprocess.TimeoutExpired:
            return None

    def kill(self) -> None:
        """Stop the bridge if it is still running. Used for cleanup only."""
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait(timeout=10)
