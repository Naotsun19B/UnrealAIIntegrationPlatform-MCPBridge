# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Expectations for the Rust bridge's intended differences from the 1.3.x Python bridge.

Every rust_only test names the registered difference it stands for (harness/known_differences.py). The
Python bridge is only observed through the observation recorder; its own expectations are not changed.
"""

from __future__ import annotations

import json
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess, parse_envelope
from harness.fake_ue_server import (
    FAKE_RESTART_ATTEMPT_ID,
    HTTP_STATUS_COMMAND,
    RESTART_COMMAND,
    RESTART_OUTCOME_DECLINED,
    RESTART_STATUS_COMMAND,
    SHUTDOWN_COMMAND,
    FakeUeServer,
)
from harness.project_fixture import TEST_SECRET, find_free_port, make_project, write_instance_secret

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]

# Key the bridge owns in the forwarded arguments, in the spelling the editor reads.
_SESSION_ID_KEY: Final = "SessionId"

# Settings that let a reload change the launch command, so that the screening of the arguments, or the state of the
# editor, is what decides the answer.
_RELOADABLE_LAUNCH_CONFIG: Final[dict[str, object]] = {
    "launch_attended": True,
    "allow_reload_launch_command": True,
}

# Value of a screened extra argument, which no answer may repeat.
_ARGUMENT_VALUE: Final = "screened-argument-value"

# Time the bridge is given to ask the editor about a restart attempt as often as a test needs, in seconds.
_REPEATED_QUERY_SECONDS: Final = 30.0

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


@pytest.mark.rust_only
@pytest.mark.difference("X-23")
@pytest.mark.parametrize(
    ("argument_prefix", "decline_reason"),
    [
        # Refused by the rules every launch applies.
        ("-uaip-policy-x=", "SafetyPolicyFlag"),
        ("-uaip-x=", "UaipFlag"),
        ("-ini:UAIP:[A]:B=", "UaipIniOverride"),
        ("-CmdLineFile=", "ConfigRedirect"),
        # Refused only by the screening a reload adds.
        ("-OtherIni=", "ConfigRedirect"),
        ("-ExecCmds=", "ConsoleCommandExecution"),
        ("-run=", "CommandletLaunch"),
        ("-ExecutePythonScript=", "PythonExecution"),
        ("-DPCVars=", "ConsoleVariableOverride"),
        ("-ini:Engine:[A]:B=", "EngineIniOverride"),
        ("-Plugin=", "PluginLoading"),
        ("-SessionOwner=", "ExternalCommandEndpoint"),
    ],
)
def test_a_screened_argument_names_its_category_and_not_its_value(
    attached_bridge: AttachedBridgeFactory,
    argument_prefix: str,
    decline_reason: str,
) -> None:
    """A refused extra argument is PolicyViolation with the category; its value appears in no answer."""
    bridge, _server, _project = attached_bridge(config=_RELOADABLE_LAUNCH_CONFIG)
    bridge.initialize()

    refused = bridge.call_tool(
        "uaip_reload_config",
        {"EditorExtraArgs": [f"{argument_prefix}{_ARGUMENT_VALUE}"]},
    )
    # The status repeats the latest refused reload, so the record is checked through it.
    status = bridge.call_tool("uaip_get_editor_status", {})

    assert refused is not None
    assert refused["Success"] is False
    assert refused["ErrorCode"] == "PolicyViolation"
    assert refused["Result"]["DeclineReason"] == decline_reason
    assert _ARGUMENT_VALUE not in json.dumps(refused)
    assert status is not None
    assert _ARGUMENT_VALUE not in json.dumps(status)


@pytest.mark.rust_only
@pytest.mark.difference("X-23")
@pytest.mark.parametrize(
    ("uproject_path", "decline_reason"),
    [
        # Refused by the rules every launch applies.
        (f"D:\\P\\-uaip-policy-{_ARGUMENT_VALUE}.uproject", "SafetyPolicyFlag"),
        (f"D:\\P\\-uaip-{_ARGUMENT_VALUE}.uproject", "UaipFlag"),
        (f"-ini:UAIP:[A]:B={_ARGUMENT_VALUE}", "UaipIniOverride"),
        (f"D:\\P\\-CmdLineFile={_ARGUMENT_VALUE}", "ConfigRedirect"),
        # Refused only by the screening of a path that differs from the one in effect.
        (f"D:\\{_ARGUMENT_VALUE} x\\MyCommandlet", "CommandletLaunch"),
    ],
)
def test_a_screened_project_path_names_its_category_and_not_its_value(
    attached_bridge: AttachedBridgeFactory,
    uproject_path: str,
    decline_reason: str,
) -> None:
    """A refused project path is PolicyViolation with the category; the path appears in no answer."""
    # The commandlet rule is judged after the project gate, so the switch has to be allowed to reach it.
    bridge, _server, _project = attached_bridge(
        config={**_RELOADABLE_LAUNCH_CONFIG, "allow_reload_project_switch": True},
    )
    bridge.initialize()

    refused = bridge.call_tool("uaip_reload_config", {"UProjectPath": uproject_path})
    # The status repeats the latest refused reload, so the record is checked through it.
    status = bridge.call_tool("uaip_get_editor_status", {})

    assert refused is not None
    assert refused["Success"] is False
    assert refused["ErrorCode"] == "PolicyViolation", refused
    assert refused["Result"]["DeclineReason"] == decline_reason
    assert _ARGUMENT_VALUE not in json.dumps(refused)
    assert status is not None
    assert _ARGUMENT_VALUE not in json.dumps(status)


@pytest.mark.rust_only
@pytest.mark.difference("X-24")
def test_a_reload_that_would_restart_an_editor_the_bridge_did_not_launch_is_not_allowed(
    start_bridge: Callable[..., BridgeProcess],
    tmp_path: Path,
) -> None:
    """A bridge that found an editor running neither stops it nor adopts a change that needs a restart."""
    project = make_project(tmp_path)
    port = find_free_port()
    write_instance_secret(project, port)
    server = FakeUeServer(port, str(project.project_file), TEST_SECRET)
    server.start()
    try:
        # Not attach-only: a guest has no editor to stop and would simply take the new configuration.
        bridge = start_bridge(
            {
                "UAIP_UPROJECT_PATH": str(project.project_file),
                "UAIP_HTTP_PORT": str(port),
                "UAIP_UE_EDITOR_PATH": str(tmp_path / "Editor.exe"),
            },
            _RELOADABLE_LAUNCH_CONFIG,
        )
        bridge.initialize()
        assert _call_execute(bridge, {"CommandName": "UAIP.Test.Echo", "Params": {}})["Success"] is True

        refused = bridge.call_tool("uaip_reload_config", {"EditorPath": str(tmp_path / "Other" / "Editor.exe")})

        assert refused is not None
        assert refused["Success"] is False
        assert refused["ErrorCode"] == "NotAllowed", refused
        assert "not launched by this bridge" in refused["ErrorMessage"]
        assert server.commands_seen(SHUTDOWN_COMMAND) == 0
    finally:
        server.stop()


def _attach_with_failing_status_query(
    attached_bridge: AttachedBridgeFactory,
    error_code: str,
) -> tuple[BridgeProcess, FakeUeServer]:
    """Attach the bridge to an editor that accepts a restart and fails every status query with the code."""
    bridge, server, _project = attached_bridge()
    bridge.initialize()
    _call_execute(bridge, {"CommandName": "UAIP.Test.Echo", "Params": {}})
    server.restart_status_error_code = error_code
    return bridge, server


@pytest.mark.rust_only
@pytest.mark.difference("X-25")
@pytest.mark.parametrize(
    "error_code",
    [
        "CommandNotFound",
        "InvalidParams",
        "Unauthenticated",
        "CapabilityNotAvailable",
        "PolicyViolation",
        "AbilityUnavailable",
        "UnsupportedOperation",
        "NotAllowed",
        "Conflict",
        "InternalError",
    ],
)
def test_a_status_query_that_cannot_succeed_is_asked_once(
    attached_bridge: AttachedBridgeFactory,
    error_code: str,
) -> None:
    """The wait ends at the first such answer and gives back the editor's acceptance of the restart."""
    bridge, server = _attach_with_failing_status_query(attached_bridge, error_code)

    envelope = _call_execute(bridge, {"CommandName": RESTART_COMMAND, "Params": {}})

    assert envelope["Success"] is True, envelope
    assert envelope["Result"]["AttemptId"] == FAKE_RESTART_ATTEMPT_ID
    assert server.commands_seen(RESTART_STATUS_COMMAND) == 1
    assert server.commands_seen(RESTART_COMMAND) == 1


@pytest.mark.rust_only
@pytest.mark.difference("X-25")
@pytest.mark.parametrize("error_code", ["TooManyRequests", "Timeout"])
def test_a_status_query_that_may_succeed_later_is_asked_again(
    attached_bridge: AttachedBridgeFactory,
    error_code: str,
) -> None:
    """Control for the single query: after these codes the bridge goes on asking about the attempt."""
    bridge, server = _attach_with_failing_status_query(attached_bridge, error_code)

    # The restart is not answered while the wait goes on, so the request is sent without reading a response.
    bridge.send(
        {
            "jsonrpc": "2.0",
            "id": 900,
            "method": "tools/call",
            "params": {"name": "uaip_execute", "arguments": {"CommandName": RESTART_COMMAND, "Params": {}}},
        }
    )
    deadline = time.monotonic() + _REPEATED_QUERY_SECONDS
    while server.commands_seen(RESTART_STATUS_COMMAND) < 2 and time.monotonic() < deadline:
        time.sleep(0.1)

    assert server.commands_seen(RESTART_STATUS_COMMAND) >= 2
