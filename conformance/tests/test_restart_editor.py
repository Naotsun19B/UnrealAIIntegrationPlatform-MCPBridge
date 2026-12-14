# Copyright 2026 Naotsun. Licensed under the MIT License.

"""How the bridge waits for the outcome of an accepted RestartEditor.

The editor answers RestartEditor as soon as it has scheduled the attempt. The bridge then asks about that attempt by
its AttemptId until the editor says how it ended.
"""

from __future__ import annotations

import time
from collections.abc import Callable
from typing import Any, Final

from harness.bridge_process import BridgeProcess
from harness.fake_ue_server import (
    FAKE_RESTART_ATTEMPT_ID,
    RESTART_COMMAND,
    RESTART_OUTCOME_DECLINED,
    RESTART_STATUS_COMMAND,
    FakeUeServer,
)

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]

# Id of the restart request the cancellation test cancels.
_RESTART_REQUEST_ID: Final = 800

# Time the bridge is given to ask the editor about the attempt, in seconds.
_FIRST_QUERY_SECONDS: Final = 30.0

# Time a call that does not depend on the restart may take to be answered, in seconds.
_LATER_CALL_SECONDS: Final = 30.0


def _attach_and_connect(attached_bridge: AttachedBridgeFactory) -> tuple[BridgeProcess, FakeUeServer]:
    """Start the bridge against the fake editor and make it attach by sending one ordinary command."""
    bridge, server, _project = attached_bridge()
    bridge.initialize()
    echo_envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Echo", "Params": {}})
    assert echo_envelope is not None and echo_envelope["Success"] is True
    return bridge, server


def _wait_until_queried(server: FakeUeServer) -> None:
    """Block until the editor has been asked about the attempt at least once."""
    deadline = time.monotonic() + _FIRST_QUERY_SECONDS
    while server.commands_seen(RESTART_STATUS_COMMAND) == 0 and time.monotonic() < deadline:
        time.sleep(0.1)
    assert server.commands_seen(RESTART_STATUS_COMMAND) >= 1, "the bridge never asked about the attempt"


def test_the_restart_waits_for_the_successor_by_attempt_id(attached_bridge: AttachedBridgeFactory) -> None:
    """An accepted attempt is followed by its id: the bridge asks the editor and reports what the editor says."""
    bridge, server = _attach_and_connect(attached_bridge)
    server.restart_outcome = RESTART_OUTCOME_DECLINED

    envelope = bridge.call_tool("uaip_execute", {"CommandName": RESTART_COMMAND, "Params": {}})

    assert envelope is not None
    assert envelope["Success"] is False
    assert envelope["Result"]["AttemptId"] == FAKE_RESTART_ATTEMPT_ID
    assert envelope["Result"]["State"] == "Declined"
    assert envelope["Result"]["DeclineReason"] == "FakeDecline"
    assert server.commands_seen(RESTART_COMMAND) == 1, "the restart must not be sent twice"
    assert server.commands_seen(RESTART_STATUS_COMMAND) >= 1


def test_a_cancelled_restart_wait_does_not_block_a_later_reload(attached_bridge: AttachedBridgeFactory) -> None:
    """Cancelling the wait leaves the bridge able to serve later calls; it is not stuck restarting."""
    bridge, server = _attach_and_connect(attached_bridge)

    bridge.send(
        {
            "jsonrpc": "2.0",
            "id": _RESTART_REQUEST_ID,
            "method": "tools/call",
            "params": {"name": "uaip_execute", "arguments": {"CommandName": RESTART_COMMAND, "Params": {}}},
        }
    )
    _wait_until_queried(server)
    bridge.send(
        {
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": _RESTART_REQUEST_ID, "reason": "test"},
        }
    )

    status_envelope = bridge.call_tool("uaip_get_editor_status", {}, timeout_seconds=_LATER_CALL_SECONDS)
    assert status_envelope is not None
    status = status_envelope.get("Data", status_envelope.get("Result"))
    assert status["State"] != "RESTARTING"

    reload_envelope = bridge.call_tool("uaip_reload_config", {}, timeout_seconds=_LATER_CALL_SECONDS)
    assert reload_envelope is not None
    assert "restart" not in str(reload_envelope.get("ErrorMessage", "")).lower()

    echo_envelope = bridge.call_tool(
        "uaip_execute",
        {"CommandName": "UAIP.Test.Echo", "Params": {}},
        timeout_seconds=_LATER_CALL_SECONDS,
    )
    assert echo_envelope is not None and echo_envelope["Success"] is True
