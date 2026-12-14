# Copyright 2026 Naotsun. Licensed under the MIT License.

"""The command line the bridge builds when it launches the editor, through an .exe and through a .bat wrapper."""

from __future__ import annotations

from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess
from harness.fake_editor import RECORD_PATH_VARIABLE, read_record, write_batch_wrapper
from harness.observations import ObservationRecorder
from harness.project_fixture import find_free_port, make_project

# Directory names that stress quoting: a space, and non-ASCII characters including one outside the BMP.
_PROJECT_DIRECTORY_NAMES: Final = ["Sample", "Sample Project", "サンプル \U0001f600"]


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
