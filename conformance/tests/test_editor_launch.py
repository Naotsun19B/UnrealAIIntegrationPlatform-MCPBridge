# Copyright 2026 Naotsun. Licensed under the MIT License.

"""The command line the bridge builds when it launches the editor, through an .exe and through a .bat wrapper."""

from __future__ import annotations

import json
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess
from harness.fake_editor import RECORD_PATH_VARIABLE, read_record, write_batch_wrapper
from harness.observations import ObservationRecorder
from harness.project_fixture import find_free_port, make_project

# Environment variable that delays the fake editor's listening port, in milliseconds.
LISTEN_DELAY_VARIABLE: Final = "FAKE_EDITOR_LISTEN_DELAY_MS"

# How long the fake editor takes to start in the test that reloads meanwhile, in milliseconds.
_LISTEN_DELAY_MILLISECONDS: Final = 8000

# Upper bound of an answer that waits for nothing, in seconds. Far below the listen delay.
_IMMEDIATE_ANSWER_SECONDS: Final = 2.0

# Time the bridge gets to begin the launch, in seconds.
_LAUNCH_BEGIN_TIMEOUT_SECONDS: Final = 5.0

# JSON-RPC id of the call that makes the bridge launch the editor, apart from the ids the harness counts up.
_LAUNCHING_CALL_ID: Final = 900

# Directory name with non-ASCII characters, including one outside the BMP.
_NON_ASCII_DIRECTORY_NAME: Final = "サンプル \U0001f600"

# Directory names that stress quoting: a space, and non-ASCII characters, which only the Rust bridge launches.
_PROJECT_DIRECTORY_NAMES: Final = [
    "Sample",
    "Sample Project",
    pytest.param(_NON_ASCII_DIRECTORY_NAME, marks=[pytest.mark.rust_only, pytest.mark.difference("X-14")]),
]


def _wait_for_state(bridge: BridgeProcess, state: str) -> None:
    """Poll the status tool until the lifecycle reports the state."""
    deadline = time.monotonic() + _LAUNCH_BEGIN_TIMEOUT_SECONDS
    while time.monotonic() < deadline:
        status = bridge.call_tool("uaip_get_editor_status", {})
        if status is not None and status["Result"]["State"] == state:
            return
    raise AssertionError(f"the lifecycle did not reach {state}")


@pytest.mark.windows_only
@pytest.mark.parametrize("launch_kind", ["exe", "bat"])
@pytest.mark.parametrize("directory_name", _PROJECT_DIRECTORY_NAMES)
def test_launch_arguments(
    launch_kind: str,
    directory_name: str,
    start_bridge: Callable[..., BridgeProcess],
    fake_editor_executable: Path,
    tmp_path: Path,
    observe: ObservationRecorder,
) -> None:
    """The editor receives the project path intact, then the managed flags, in order."""
    project = make_project(tmp_path, directory_name)
    port = find_free_port()
    record_path = tmp_path / "editor-record.json"
    editor_path = fake_editor_executable
    if launch_kind == "bat":
        editor_path = write_batch_wrapper(tmp_path / "launch-editor.bat", fake_editor_executable)
    bridge = start_bridge(
        {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(port),
            "UAIP_UE_EDITOR_PATH": str(editor_path),
            RECORD_PATH_VARIABLE: str(record_path),
        }
    )
    bridge.initialize()

    envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Core.HealthCheck"}, timeout_seconds=180.0)
    arguments: list[Any] = list(read_record(record_path)["Args"])  # type: ignore[call-overload]

    observe.record(f"launch_arguments_{launch_kind}", {"DirectoryName": directory_name, "Arguments": arguments})
    assert envelope is not None and envelope["Success"] is True
    assert arguments[0] == str(project.project_file)
    assert arguments[1:4] == ["-uaip-mcp-enable", f"-uaip-http-port={port}", "-nopause"]
    assert "-unattended" in arguments


@pytest.mark.windows_only
@pytest.mark.rust_only
@pytest.mark.difference("X-02")
@pytest.mark.parametrize("is_attach_only", [False, True])
def test_a_missing_project_path_is_refused_at_once_and_repaired_by_a_reload(
    is_attach_only: bool,
    start_bridge: Callable[..., BridgeProcess],
    fake_editor_executable: Path,
    tmp_path: Path,
) -> None:
    """Without a project path no editor is launched and the call does not wait; setting it and reloading repairs it."""
    project = make_project(tmp_path)
    record_path = tmp_path / "editor-record.json"
    environment = {
        "UAIP_HTTP_PORT": str(find_free_port()),
        "UAIP_UE_EDITOR_PATH": str(fake_editor_executable),
        RECORD_PATH_VARIABLE: str(record_path),
    }
    if is_attach_only:
        environment["UAIP_ATTACH_ONLY"] = "1"
    bridge = start_bridge(environment, {"launch_attended": False})
    assert bridge.initialize() is not None

    began_at = time.monotonic()
    refused = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Core.HealthCheck"})
    elapsed_seconds = time.monotonic() - began_at
    status = bridge.call_tool("uaip_get_editor_status", {})

    assert refused is not None and refused["ErrorCode"] == "ConfigValidationError", refused
    assert "uproject_path" in refused["ErrorMessage"]
    assert elapsed_seconds < _IMMEDIATE_ANSWER_SECONDS
    assert "uproject_path" in bridge.stderr_text
    assert status is not None and status["Success"] is True
    assert not record_path.exists(), "an editor was launched without a project"

    config_path = tmp_path / "bridge" / "config.json"
    config_path.write_text(json.dumps({"uproject_path": str(project.project_file)}), encoding="utf-8")
    reloaded = bridge.call_tool("uaip_reload_config", {})
    assert reloaded is not None and reloaded["Success"] is True, reloaded
    if not is_attach_only:
        repaired = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Core.HealthCheck"}, timeout_seconds=180.0)
        assert repaired is not None and repaired["Success"] is True, repaired
        assert read_record(record_path)["Args"][0] == str(project.project_file)  # type: ignore[index]


@pytest.mark.windows_only
def test_the_batch_wrapper_cannot_be_changed_once_the_bridge_started(
    start_bridge: Callable[..., BridgeProcess],
    fake_editor_executable: Path,
    tmp_path: Path,
) -> None:
    """The wrapper is held from the start of the bridge, so writing to it or removing it fails."""
    project = make_project(tmp_path)
    wrapper_path = write_batch_wrapper(tmp_path / "launch-editor.bat", fake_editor_executable)
    bridge = start_bridge(
        {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(find_free_port()),
            "UAIP_UE_EDITOR_PATH": str(wrapper_path),
        }
    )
    bridge.initialize()

    with pytest.raises(PermissionError):
        wrapper_path.write_bytes(b"rem changed")
    with pytest.raises(PermissionError):
        wrapper_path.unlink()


@pytest.mark.windows_only
@pytest.mark.python_only
@pytest.mark.difference("X-14")
def test_a_non_ascii_project_path_is_refused(
    start_bridge: Callable[..., BridgeProcess],
    fake_editor_executable: Path,
    tmp_path: Path,
) -> None:
    """The Python bridge refuses the path before it starts an editor."""
    project = make_project(tmp_path, _NON_ASCII_DIRECTORY_NAME)
    record_path = tmp_path / "editor-record.json"
    bridge = start_bridge(
        {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(find_free_port()),
            "UAIP_UE_EDITOR_PATH": str(fake_editor_executable),
            RECORD_PATH_VARIABLE: str(record_path),
        }
    )
    bridge.initialize()

    response = bridge.request(
        "tools/call", {"name": "uaip_execute", "arguments": {"CommandName": "UAIP.Core.HealthCheck"}}
    )

    assert response["result"]["isError"] is True
    assert "unsafe characters" in response["result"]["content"][0]["text"]
    assert not record_path.exists()


@pytest.mark.windows_only
def test_extra_arguments_come_last(
    start_bridge: Callable[..., BridgeProcess],
    fake_editor_executable: Path,
    tmp_path: Path,
) -> None:
    """Arguments from UAIP_EDITOR_EXTRA_ARGS are appended after every argument the bridge manages."""
    project = make_project(tmp_path)
    port = find_free_port()
    record_path = tmp_path / "editor-record.json"
    bridge = start_bridge(
        {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(port),
            "UAIP_UE_EDITOR_PATH": str(fake_editor_executable),
            "UAIP_EDITOR_EXTRA_ARGS": "-Harmless -Another=1",
            RECORD_PATH_VARIABLE: str(record_path),
        }
    )
    bridge.initialize()

    envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Core.HealthCheck"}, timeout_seconds=180.0)
    arguments = list(read_record(record_path)["Args"])  # type: ignore[call-overload]

    assert envelope is not None and envelope["Success"] is True
    assert arguments[-2:] == ["-Harmless", "-Another=1"]


@pytest.mark.windows_only
def test_attended_launch_omits_unattended(
    start_bridge: Callable[..., BridgeProcess],
    fake_editor_executable: Path,
    tmp_path: Path,
) -> None:
    """Attended mode launches without -unattended."""
    project = make_project(tmp_path)
    port = find_free_port()
    record_path = tmp_path / "editor-record.json"
    bridge = start_bridge(
        {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(port),
            "UAIP_UE_EDITOR_PATH": str(fake_editor_executable),
            "UAIP_LAUNCH_ATTENDED": "1",
            RECORD_PATH_VARIABLE: str(record_path),
        }
    )
    bridge.initialize()

    envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Core.HealthCheck"}, timeout_seconds=180.0)
    arguments = list(read_record(record_path)["Args"])  # type: ignore[call-overload]

    assert envelope is not None and envelope["Success"] is True
    assert "-unattended" not in arguments


@pytest.mark.windows_only
@pytest.mark.rust_only
@pytest.mark.difference("X-15")
def test_a_reload_during_a_launch_is_declined_at_once(
    start_bridge: Callable[..., BridgeProcess],
    fake_editor_executable: Path,
    tmp_path: Path,
) -> None:
    """A reload does not wait for the launch another call is waiting for, and the launch goes on."""
    project = make_project(tmp_path)
    bridge = start_bridge(
        {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(find_free_port()),
            "UAIP_UE_EDITOR_PATH": str(fake_editor_executable),
            LISTEN_DELAY_VARIABLE: str(_LISTEN_DELAY_MILLISECONDS),
            RECORD_PATH_VARIABLE: str(tmp_path / "editor-record.json"),
        }
    )
    bridge.initialize()
    bridge.send(
        {
            "jsonrpc": "2.0",
            "id": _LAUNCHING_CALL_ID,
            "method": "tools/call",
            "params": {"name": "uaip_execute", "arguments": {"CommandName": "UAIP.Core.HealthCheck"}},
        }
    )
    _wait_for_state(bridge, "STARTING")

    started_at = time.monotonic()
    refusal = bridge.call_tool("uaip_reload_config", {})
    elapsed_seconds = time.monotonic() - started_at
    launched = bridge.read_response(_LAUNCHING_CALL_ID, 60.0)
    later_reload = bridge.call_tool("uaip_reload_config", {})

    assert refusal is not None and refusal["Success"] is False
    assert refusal["ErrorCode"] == "TooManyRequests"
    assert refusal["Result"]["DeclineReason"] == "EditorLaunchInProgress"
    assert elapsed_seconds < _IMMEDIATE_ANSWER_SECONDS
    assert launched is not None and launched["result"]["isError"] is False
    assert later_reload is not None and later_reload["Success"] is True
