# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Baseline: JSON-RPC framing on stdio (batches, unknown names, malformed and oversized lines)."""

from __future__ import annotations

import time
from collections.abc import Callable
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess
from harness.fake_ue_server import SLOW_COMMAND
from harness.observations import ObservationRecorder

# Id of the request the cancellation test cancels.
_CANCELLED_REQUEST_ID: Final = 900

# Time the slow command waits before it would answer, in seconds.
_SLOW_DELAY_SECONDS: Final = 6

# Time the slow call is given to reach the editor, in seconds.
_REACH_EDITOR_SECONDS: Final = 15.0

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, Any, Any]]


def test_ping_is_answered(attached_bridge: AttachedBridgeFactory) -> None:
    """ping gets an empty result."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    response = bridge.request("ping")

    assert response is not None and response.get("result") == {}


@pytest.mark.rust_only
@pytest.mark.difference("X-01")
def test_unknown_request_method_is_method_not_found(attached_bridge: AttachedBridgeFactory) -> None:
    """The Rust bridge answers a request with an unknown method with -32601."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    response = bridge.request("no/such/method")

    assert response is not None and response["error"]["code"] == -32601


@pytest.mark.python_only
@pytest.mark.difference("X-01")
def test_unknown_request_method_is_invalid_params_in_the_python_bridge(
    attached_bridge: AttachedBridgeFactory,
) -> None:
    """The MCP SDK under the Python bridge answers a request with an unknown method with -32602."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    response = bridge.request("no/such/method")

    assert response is not None and response["error"]["code"] == -32602


def test_unknown_notification_is_ignored(attached_bridge: AttachedBridgeFactory) -> None:
    """An unknown notification gets no response and does not disturb the next request."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    bridge.send({"jsonrpc": "2.0", "method": "notifications/no-such-thing"})
    response = bridge.request("ping")

    assert response is not None and response.get("result") == {}


def test_malformed_json_line_is_a_parse_error(
    attached_bridge: AttachedBridgeFactory,
    observe: ObservationRecorder,
) -> None:
    """A line that is not JSON is answered or ignored without ending the bridge. The answer is observed."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    bridge.send_raw("{this is not json")
    first_message = bridge.read_message(timeout_seconds=10.0)
    ping_response = bridge.request("ping")

    observe.record("malformed_json_line", {"Reply": first_message})
    assert ping_response is not None, "the bridge stopped answering after a malformed line"


def test_batch_request_is_observed(
    attached_bridge: AttachedBridgeFactory,
    observe: ObservationRecorder,
) -> None:
    """A JSON array is how a batch arrives. What each bridge answers is recorded; the bridge must stay usable."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    bridge.send_raw('[{"jsonrpc":"2.0","id":901,"method":"ping"},{"jsonrpc":"2.0","id":902,"method":"ping"}]')
    first_message = bridge.read_message(timeout_seconds=10.0)
    ping_response = bridge.request("ping")

    observe.record("batch_request", {"Reply": first_message})
    assert ping_response is not None, "the bridge stopped answering after a batch"


@pytest.mark.rust_only
@pytest.mark.difference("X-01")
def test_batch_request_is_rejected_with_invalid_request(attached_bridge: AttachedBridgeFactory) -> None:
    """The Rust bridge answers a batch with a single -32600 error and an id of null."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    bridge.send_raw('[{"jsonrpc":"2.0","id":901,"method":"ping"}]')
    reply = bridge.read_message(timeout_seconds=10.0)

    assert reply is not None and reply["error"]["code"] == -32600 and reply["id"] is None


def test_unknown_tool_name_is_observed(
    attached_bridge: AttachedBridgeFactory,
    observe: ObservationRecorder,
) -> None:
    """tools/call with a tool that does not exist. The answer is recorded; the Rust bridge's is pinned below."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    response = bridge.request("tools/call", {"name": "uaip_no_such_tool", "arguments": {}})

    observe.record("unknown_tool_name", {"Response": response})
    assert response is not None


@pytest.mark.rust_only
@pytest.mark.difference("X-01")
def test_unknown_tool_name_is_invalid_params(attached_bridge: AttachedBridgeFactory) -> None:
    """The Rust bridge answers an unknown tool name with the JSON-RPC error -32602."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    response = bridge.request("tools/call", {"name": "uaip_no_such_tool", "arguments": {}})

    assert response is not None and response["error"]["code"] == -32602


@pytest.mark.parametrize("line_bytes", [64 * 1024, 1024 * 1024, 8 * 1024 * 1024])
def test_long_line_limit_is_observed(
    line_bytes: int,
    attached_bridge: AttachedBridgeFactory,
    observe: ObservationRecorder,
) -> None:
    """Send one line of the given size and record whether the bridge answered, and whether it stayed alive."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()
    padding = "x" * line_bytes

    bridge.send(
        {
            "jsonrpc": "2.0",
            "id": 700,
            "method": "tools/call",
            "params": {"name": "uaip_execute", "arguments": {"CommandName": "UAIP.Test.Echo", "Params": padding}},
        }
    )
    answer = bridge.read_response(700, timeout_seconds=60.0)
    follow_up = bridge.request("ping", timeout_seconds=15.0)

    answer_error = (answer.get("error") if isinstance(answer, dict) else None)
    observe.record(
        f"long_line_{line_bytes}",
        {
            "Answered": answer is not None,
            "AnswerIsError": answer_error is not None,
            "AnswerErrorCode": (answer_error or {}).get("code"),
            "StillAnswersAfterwards": follow_up is not None,
            "IsRunning": bridge.process.poll() is None,
        },
    )
    assert answer is not None or bridge.process.poll() is not None or follow_up is not None


def test_a_cancelled_call_gets_no_response(attached_bridge: AttachedBridgeFactory) -> None:
    """A tool call cancelled while it runs is never answered, while later requests still are."""
    bridge, server, _project = attached_bridge()
    bridge.initialize()

    bridge.send(
        {
            "jsonrpc": "2.0",
            "id": _CANCELLED_REQUEST_ID,
            "method": "tools/call",
            "params": {
                "name": "uaip_execute",
                "arguments": {"CommandName": SLOW_COMMAND, "Params": {"DelaySeconds": _SLOW_DELAY_SECONDS}},
            },
        }
    )
    deadline = time.monotonic() + _REACH_EDITOR_SECONDS
    while server.commands_seen(SLOW_COMMAND) == 0 and time.monotonic() < deadline:
        time.sleep(0.1)
    assert server.commands_seen(SLOW_COMMAND) == 1, "the call never reached the editor"

    bridge.send(
        {
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": _CANCELLED_REQUEST_ID, "reason": "test"},
        }
    )
    follow_up = bridge.request("ping", timeout_seconds=15.0)
    assert follow_up is not None and follow_up.get("result") == {}

    # Wait past the moment the editor would have answered; nothing may arrive for the cancelled id.
    late_answer = bridge.read_response(_CANCELLED_REQUEST_ID, timeout_seconds=_SLOW_DELAY_SECONDS + 3.0)
    assert late_answer is None
