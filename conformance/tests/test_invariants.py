# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Safety invariants that hold for both bridges and are visible from outside the process."""

from __future__ import annotations

import json
import socket
import time
from collections.abc import Callable
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess
from harness.fake_ue_server import SLOW_COMMAND, FakeUeServer

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]

# Time the bridge gets to end after stdin closed, in seconds.
_EXIT_TIMEOUT_SECONDS: Final = 30.0

# Time one TCP connection attempt to the fake editor may take, in seconds.
_CONNECT_TIMEOUT_SECONDS: Final = 5.0

# Settings that give the bridge a short command budget. They keep the order the bridge requires:
# health poll < unresponsive < command < start-up.
_SHORT_BUDGET_CONFIG: Final[dict[str, object]] = {
    "health_poll_interval_seconds": 1,
    "unresponsive_timeout_seconds": 2,
    "command_timeout_seconds": 4,
    "handshake_timeout_seconds": 3,
    "http_startup_timeout_seconds": 10,
}

# Time the slow command waits before it answers, in seconds. Longer than the command budget above.
_SLOW_COMMAND_DELAY_SECONDS: Final = 8

# Time to wait after the failure for a resend that would not be wanted, in seconds.
_RESEND_GRACE_SECONDS: Final = 3.0

# Time before the fake editor begins to listen, in seconds. Much longer than the status answer is allowed to take.
_LATE_LISTEN_SECONDS: Final = 30.0

# Longest the status query may take while the editor is not listening yet, in seconds.
_STATUS_ANSWER_SECONDS: Final = 10.0


def _is_listening(port: int) -> bool:
    """Tell whether something accepts TCP connections on the loopback port."""
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=_CONNECT_TIMEOUT_SECONDS):
            return True
    except OSError:
        return False


def _status_result(envelope: dict[str, Any]) -> dict[str, Any]:
    """Return the payload of a bridge tool answer, whichever of the two keys carries it."""
    payload = envelope.get("Data", envelope.get("Result"))
    assert isinstance(payload, dict)
    return payload


def test_an_attached_editor_is_left_running_when_the_bridge_ends(attached_bridge: AttachedBridgeFactory) -> None:
    """A bridge that only attached never stops the editor it found, whatever way it ends."""
    bridge, server, _project = attached_bridge()
    assert bridge.initialize() is not None
    assert bridge.call_tool("uaip_get_editor_status", {}) is not None

    bridge.close_stdin()
    exit_code = bridge.wait_exit(_EXIT_TIMEOUT_SECONDS)

    assert exit_code is not None, "the bridge kept running after stdin closed"
    assert _is_listening(server.port), "the attached editor stopped listening after the bridge ended"


@pytest.mark.python_only
@pytest.mark.difference("X-02")
def test_python_bridge_exits_on_unusable_settings(attached_bridge: AttachedBridgeFactory) -> None:
    """The 1.3.x Python bridge refuses to start with a wrongly typed boolean: exit code 2, no handshake."""
    bridge, _server, _project = attached_bridge(config={"attach_only": "yes"})

    exit_code = bridge.wait_exit(_EXIT_TIMEOUT_SECONDS)

    assert exit_code == 2
    assert "attach_only" in bridge.stderr_text


@pytest.mark.rust_only
@pytest.mark.difference("X-02")
def test_unusable_settings_still_negotiate_but_refuse_forwarded_tools(
    attached_bridge: AttachedBridgeFactory,
) -> None:
    """With a settings file that holds a wrongly typed boolean the MCP handshake works but tools refuse.

    This is a deliberate difference from the 1.3.x Python bridge, which exits instead (see the Python-only test).
    """
    bridge, _server, _project = attached_bridge(config={"attach_only": "yes"})

    initialize_response = bridge.initialize()
    assert initialize_response is not None
    assert "result" in initialize_response

    call_response = bridge.request(
        "tools/call",
        {"name": "uaip_execute", "arguments": {"CommandName": "UAIP.Test.Echo", "Params": {}}},
    )

    assert call_response is not None
    assert call_response["result"]["isError"] is True


@pytest.mark.rust_only
@pytest.mark.difference("X-02")
def test_unusable_settings_are_refused_with_the_configuration_error_code(
    attached_bridge: AttachedBridgeFactory,
) -> None:
    """The Rust bridge names the refusal ConfigValidationError and does not echo the offending value."""
    bridge, server, _project = attached_bridge(config={"attach_only": "yes"})
    bridge.initialize()

    call_response = bridge.request(
        "tools/call",
        {"name": "uaip_execute", "arguments": {"CommandName": "UAIP.Test.Echo", "Params": {}}},
    )

    assert call_response is not None
    text = call_response["result"]["content"][0]["text"]
    envelope = json.loads(text)
    assert envelope.get("ErrorCode") == "ConfigValidationError"
    assert "yes" not in text
    forwarded_requests = [request for request in server.requests if request.get("Path") == "/mcp"]
    assert not forwarded_requests, "a refused call must not reach the editor"


def test_a_timed_out_call_is_sent_once(attached_bridge: AttachedBridgeFactory) -> None:
    """A call that outlives the command budget is reported as failed and is never sent a second time."""
    bridge, server, _project = attached_bridge(config=_SHORT_BUDGET_CONFIG)
    bridge.initialize()

    envelope = bridge.call_tool(
        "uaip_execute",
        {"CommandName": SLOW_COMMAND, "Params": {"DelaySeconds": _SLOW_COMMAND_DELAY_SECONDS}},
    )

    assert envelope is not None
    assert envelope["Success"] is False
    # The slow handler is still running in the fake; give a resend every chance to arrive before counting.
    time.sleep(_RESEND_GRACE_SECONDS)
    assert server.commands_seen(SLOW_COMMAND) == 1


def test_status_answers_while_the_editor_is_still_starting(attached_bridge: AttachedBridgeFactory) -> None:
    """With the editor's port not yet listening the status query returns at once and says so."""
    bridge, _server, _project = attached_bridge(listen_delay_seconds=_LATE_LISTEN_SECONDS)
    bridge.initialize()

    started_at = time.monotonic()
    envelope = bridge.call_tool("uaip_get_editor_status", {})
    elapsed_seconds = time.monotonic() - started_at

    assert envelope is not None
    assert envelope["Success"] is True
    assert elapsed_seconds < _STATUS_ANSWER_SECONDS
    assert _status_result(envelope)["IsPortListening"] is False
