# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Expectations for the Rust bridge's intended differences from the 1.3.x Python bridge.

Every rust_only test names the registered difference it stands for (harness/known_differences.py). The
Python bridge is only observed through the observation recorder; its own expectations are not changed.
"""

from __future__ import annotations

from collections.abc import Callable
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess, parse_envelope
from harness.fake_ue_server import (
    HTTP_STATUS_COMMAND,
    RESTART_COMMAND,
    RESTART_OUTCOME_DECLINED,
    FakeUeServer,
)

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]

# Key the bridge owns in the forwarded arguments, in the spelling the editor reads.
_SESSION_ID_KEY: Final = "SessionId"

# Settings that give the bridge a short command budget, in the order the bridge requires:
# health poll < unresponsive < command < start-up.
_SHORT_BUDGET_CONFIG: Final[dict[str, object]] = {
    "health_poll_interval_seconds": 1,
    "unresponsive_timeout_seconds": 2,
    "command_timeout_seconds": 4,
    "handshake_timeout_seconds": 3,
    "http_startup_timeout_seconds": 10,
}


def _call_execute(bridge: BridgeProcess, arguments: dict[str, Any]) -> dict[str, Any]:
    """Call uaip_execute and return the envelope the bridge put in the text content."""
    response = bridge.request("tools/call", {"name": "uaip_execute", "arguments": arguments})
    assert response is not None
    return parse_envelope(response["result"]["content"][0]["text"])


def _call_tool(bridge: BridgeProcess, name: str) -> dict[str, Any]:
    """Call a tool without arguments and return the envelope the bridge put in the text content."""
    response = bridge.request("tools/call", {"name": name, "arguments": {}})
    assert response is not None
    return parse_envelope(response["result"]["content"][0]["text"])


def _forced_status_envelope(
    attached_bridge: AttachedBridgeFactory,
    status: int,
    body: str,
) -> dict[str, Any]:
    """Make the fake editor answer one call with an HTTP status and return the bridge's envelope."""
    bridge, _server, _project = attached_bridge(config=_SHORT_BUDGET_CONFIG)
    bridge.initialize()
    return _call_execute(
        bridge,
        {"CommandName": HTTP_STATUS_COMMAND, "Params": {"Status": status, "Body": body}},
    )


@pytest.mark.rust_only
@pytest.mark.difference("X-05")
def test_a_forwarded_response_carries_result_and_no_data(attached_bridge: AttachedBridgeFactory) -> None:
    """The 2.0.0 envelope has only Result; the Data key of 1.3.x is gone."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    forwarded = _call_execute(bridge, {"CommandName": "UAIP.Test.Echo", "Params": {}})
    status = _call_tool(bridge, "uaip_get_editor_status")

    assert "Result" in forwarded
    assert "Data" not in forwarded
    assert "Result" in status
    assert "Data" not in status


@pytest.mark.rust_only
@pytest.mark.difference("X-05")
def test_status_names_the_settings_it_ignored(attached_bridge: AttachedBridgeFactory) -> None:
    """A setting that is read but no longer acts is listed in Result.IgnoredSettings instead of being dropped."""
    bridge, _server, _project = attached_bridge(config={"allow_reload_bridge_code": True})
    bridge.initialize()

    status = _call_tool(bridge, "uaip_get_editor_status")

    assert "allow_reload_bridge_code" in status["Result"]["IgnoredSettings"]


@pytest.mark.rust_only
@pytest.mark.difference("X-06")
def test_http_401_is_unauthenticated(attached_bridge: AttachedBridgeFactory) -> None:
    """An editor that answers 401 gives the ErrorCode Unauthenticated."""
    envelope = _forced_status_envelope(attached_bridge, 401, "unauthorized")

    assert envelope["Success"] is False
    assert envelope["ErrorCode"] == "Unauthenticated"


@pytest.mark.rust_only
@pytest.mark.difference("X-06")
def test_http_403_is_not_allowed(attached_bridge: AttachedBridgeFactory) -> None:
    """An editor that answers 403 gives the ErrorCode NotAllowed."""
    envelope = _forced_status_envelope(attached_bridge, 403, "forbidden")

    assert envelope["Success"] is False
    assert envelope["ErrorCode"] == "NotAllowed"


@pytest.mark.rust_only
@pytest.mark.difference("X-06")
def test_a_gateway_timeout_is_a_timeout_that_may_still_be_running(
    attached_bridge: AttachedBridgeFactory,
) -> None:
    """A 504 without a JSON body gives Timeout and says the work may still be running in the editor."""
    envelope = _forced_status_envelope(attached_bridge, 504, "gateway timeout")

    assert envelope["Success"] is False
    assert envelope["ErrorCode"] == "Timeout"
    assert envelope["Result"]["WorkAfterTimeout"] == "StillRunning"


@pytest.mark.rust_only
@pytest.mark.difference("X-10")
def test_a_declined_restart_puts_the_remedy_in_the_error_message(attached_bridge: AttachedBridgeFactory) -> None:
    """A declined RestartEditor has no Result.Remedy; the remedy ends ErrorMessage and its commands are listed."""
    bridge, server, _project = attached_bridge()
    bridge.initialize()
    _call_execute(bridge, {"CommandName": "UAIP.Test.Echo", "Params": {}})
    server.restart_outcome = RESTART_OUTCOME_DECLINED

    envelope = _call_execute(bridge, {"CommandName": RESTART_COMMAND, "Params": {}})

    assert envelope["Success"] is False
    assert envelope["ErrorCode"] == "PreconditionFailed"
    assert envelope["ErrorMessage"] == "The restart was declined. Save your work, then call RestartEditor again."
    assert "Remedy" not in envelope["Result"]
    assert envelope["Result"]["SuggestedCommands"] == ["UAIP.Editor.Workspace.RestartEditor"]
    assert "SuggestedCommands" not in envelope


@pytest.mark.rust_only
@pytest.mark.difference("X-08")
def test_a_caller_session_id_is_replaced_whatever_its_letter_case(
    attached_bridge: AttachedBridgeFactory,
) -> None:
    """Every spelling of SessionId from the caller is removed and one bridge-owned SessionId is sent."""
    bridge, server, _project = attached_bridge()
    bridge.initialize()

    _call_execute(
        bridge,
        {"CommandName": "UAIP.Test.Echo", "Params": {}, "SessionId": "caller-one", "sessionid": "caller-two"},
    )

    echo_requests = [request for request in server.requests if request.get("CommandName") == "UAIP.Test.Echo"]
    assert len(echo_requests) == 1
    session_keys = [key for key in echo_requests[0]["ArgumentKeys"] if key.lower() == _SESSION_ID_KEY.lower()]
    assert session_keys == [_SESSION_ID_KEY]


@pytest.mark.parametrize(
    ("uaip_version", "is_accepted"),
    [("1.1.9", False), ("1.3.0", True), ("1.10.0", True), ("2.0.0", True), ("1.2.0-rc.1", False), ("2.0.0-rc.1", True)],
)
def test_the_versions_an_editor_reports_are_judged_alike(
    attached_bridge: AttachedBridgeFactory,
    uaip_version: str,
    is_accepted: bool,
) -> None:
    """Both bridges order the versions alike; the cases stay clear of their floors (1.2.0 and 1.3.0), which differ."""
    bridge, server, _project = attached_bridge()
    server.uaip_version = uaip_version
    bridge.initialize()

    response = bridge.request(
        "tools/call",
        {"name": "uaip_execute", "arguments": {"CommandName": "UAIP.Test.Echo", "Params": {}}},
    )
    assert response is not None
    # The 1.3.x bridge refuses with plain text, so only the text of a success is an envelope in both.
    text = response["result"]["content"][0]["text"]
    assert ("version incompatible" not in text) == is_accepted, text


@pytest.mark.rust_only
@pytest.mark.difference("X-17")
@pytest.mark.parametrize("uaip_version", ["1.3.0-1", "1.3.0.1", "V2.0.0", "2.0.0rc1"])
def test_a_version_only_pep_440_accepts_is_refused(attached_bridge: AttachedBridgeFactory, uaip_version: str) -> None:
    """A spelling outside Semantic Versioning is below the floor or unreadable, never accepted by guess."""
    bridge, server, _project = attached_bridge()
    server.uaip_version = uaip_version
    bridge.initialize()

    refused = _call_execute(bridge, {"CommandName": "UAIP.Test.Echo", "Params": {}})

    assert refused["Success"] is False
    assert refused["ErrorCode"] == "PreconditionFailed"
