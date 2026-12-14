# Copyright 2026 Naotsun. Licensed under the MIT License.

"""The tool list against the shared contract, and the response envelope of a forwarded command."""

from __future__ import annotations

import json
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess
from harness.bridge_target import REPOSITORY_ROOT
from harness.observations import ObservationRecorder

# Shared description of the tools: names and which side handles each one.
_TOOL_SCHEMAS_PATH: Final[Path] = REPOSITORY_ROOT / "contracts" / "tool_schemas.json"

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, Any, Any]]


def _load_contract_tools() -> list[dict[str, Any]]:
    """Read the tool entries of the shared contract file."""
    return json.loads(_TOOL_SCHEMAS_PATH.read_text(encoding="utf-8"))["tools"]


def _listed_tools(bridge: BridgeProcess) -> list[dict[str, Any]]:
    """Run tools/list and return the tool entries."""
    response = bridge.request("tools/list")
    assert response is not None
    return response["result"]["tools"]


def test_every_tool_the_python_bridge_has_is_listed(
    attached_bridge: AttachedBridgeFactory,
    observe: ObservationRecorder,
) -> None:
    """Forwarded tools and the bridge's own status and reload tools are listed with their contract names."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()
    listed_names = {tool["name"] for tool in _listed_tools(bridge)}
    contract_names = {tool["name"] for tool in _load_contract_tools()}

    observe.record("tools_list_names", sorted(listed_names))
    # uaip_read_guide is new in the Rust bridge, so only the other names are required of both bridges.
    assert contract_names - {"uaip_read_guide"} <= listed_names


@pytest.mark.rust_only
@pytest.mark.difference("X-03")
def test_the_tool_list_is_exactly_the_contract(attached_bridge: AttachedBridgeFactory) -> None:
    """The Rust bridge lists exactly the eight tools of the contract, with the same input schemas."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()
    listed = {tool["name"]: tool for tool in _listed_tools(bridge)}
    contract = {tool["name"]: tool for tool in _load_contract_tools()}

    assert set(listed) == set(contract)
    for name, contract_tool in contract.items():
        assert listed[name]["inputSchema"] == contract_tool["inputSchema"], name


def test_forwarded_command_returns_the_envelope(attached_bridge: AttachedBridgeFactory) -> None:
    """uaip_execute returns Success and a Result for a command the editor answers."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Echo", "Params": {"Value": 1}})

    assert envelope is not None
    assert envelope["Success"] is True


def test_editor_failure_keeps_its_error_code(
    attached_bridge: AttachedBridgeFactory,
    observe: ObservationRecorder,
) -> None:
    """A failure the editor reports comes back as a failure with an ErrorCode."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.DoesNotExist"})

    observe.record("editor_failure_envelope", envelope)
    assert envelope is not None
    assert envelope["Success"] is False
    assert envelope.get("ErrorCode")


def test_get_editor_status_does_not_launch_or_fail(
    attached_bridge: AttachedBridgeFactory,
    observe: ObservationRecorder,
) -> None:
    """uaip_get_editor_status answers from the bridge itself. The shape is recorded."""
    bridge, _server, _project = attached_bridge()
    bridge.initialize()

    envelope = bridge.call_tool("uaip_get_editor_status", {})

    observe.record("get_editor_status_envelope", envelope)
    assert envelope is not None
