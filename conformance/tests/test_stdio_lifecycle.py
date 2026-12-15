# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Baseline: how the bridge ends when stdin closes or the console sends a control event."""

from __future__ import annotations

import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

import pytest

from harness.bridge_process import BridgeProcess
from harness.fake_editor import RECORD_PATH_VARIABLE, read_record
from harness.observations import ObservationRecorder
from harness.project_fixture import (
    clean_environment,
    find_free_port,
    is_process_running,
    make_project,
)

# Time the bridge gets to end after stdin closed or a control event, in seconds.
_EXIT_TIMEOUT_SECONDS: Final = 30.0

# Time the owned editor gets to disappear after the bridge ended, in seconds.
_EDITOR_GONE_TIMEOUT_SECONDS: Final = 30.0


def _wait_until_gone(process_id: int, timeout_seconds: float) -> bool:
    """Poll until the process is gone; return False when it is still alive at the timeout."""
    deadline = time.monotonic() + timeout_seconds
    while time.monotonic() < deadline:
        if not is_process_running(process_id):
            return True
        time.sleep(0.25)
    return not is_process_running(process_id)


def test_stdin_eof_ends_the_bridge(
    attached_bridge: Callable[..., tuple[BridgeProcess, object, object]],
    observe: ObservationRecorder,
) -> None:
    """Closing stdin ends the bridge, and the exit code is observed."""
    bridge, _server, _project = attached_bridge()
    assert bridge.initialize() is not None

    bridge.close_stdin()
    exit_code = bridge.wait_exit(_EXIT_TIMEOUT_SECONDS)

    observe.record("stdin_eof_exit", {"ExitCode": exit_code})
    assert exit_code is not None, "the bridge kept running after stdin closed"


@pytest.mark.windows_only
def test_ctrl_break_ends_a_bridge_in_its_own_group(
    start_bridge: Callable[..., BridgeProcess],
    tmp_path: Path,
    observe: ObservationRecorder,
) -> None:
    """CTRL_BREAK_EVENT sent to the bridge's process group ends it."""
    project = make_project(tmp_path)
    port = find_free_port()
    bridge = start_bridge(
        {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(port),
            "UAIP_ATTACH_ONLY": "1",
        },
        is_new_process_group=True,
    )
    assert bridge.initialize() is not None

    bridge.send_ctrl_break()
    exit_code = bridge.wait_exit(_EXIT_TIMEOUT_SECONDS)

    observe.record("ctrl_break_exit", {"ExitCode": exit_code})
    assert exit_code is not None, "the bridge kept running after CTRL_BREAK_EVENT"


@pytest.mark.windows_only
@pytest.mark.parametrize("end_with", ["stdin_eof", "ctrl_break"])
def test_owned_editor_is_stopped_when_the_bridge_ends(
    end_with: str,
    start_bridge: Callable[..., BridgeProcess],
    fake_editor_executable: Path,
    tmp_path: Path,
    observe: ObservationRecorder,
) -> None:
    """An editor the bridge launched does not outlive the bridge, and the aftermath is observed."""
    project = make_project(tmp_path)
    port = find_free_port()
    record_path = tmp_path / "editor-record.json"
    bridge = start_bridge(
        {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(port),
            "UAIP_UE_EDITOR_PATH": str(fake_editor_executable),
            RECORD_PATH_VARIABLE: str(record_path),
        },
        is_new_process_group=(end_with == "ctrl_break"),
    )
    assert bridge.initialize() is not None

    # Any forwarded command makes the bridge launch the editor it owns.
    envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Core.HealthCheck"}, timeout_seconds=180.0)
    assert envelope is not None and envelope.get("Success") is True
    editor_process_id = int(read_record(record_path)["Pid"])  # type: ignore[arg-type]

    if end_with == "stdin_eof":
        bridge.close_stdin()
    else:
        bridge.send_ctrl_break()
    bridge_exit_code = bridge.wait_exit(_EXIT_TIMEOUT_SECONDS)
    is_editor_gone = _wait_until_gone(editor_process_id, _EDITOR_GONE_TIMEOUT_SECONDS)

    saved_files = sorted(
        str(path.relative_to(project.directory)).replace("\\", "/")
        for path in (project.directory / "Saved").rglob("*")
        if path.is_file() and "InstanceSecrets" not in path.parts
    )
    observe.record(
        f"owned_editor_after_{end_with}",
        {"BridgeExitCode": bridge_exit_code, "IsEditorGone": is_editor_gone, "SavedFiles": saved_files},
    )
    assert bridge_exit_code is not None
    assert is_editor_gone, "the editor launched by the bridge survived the bridge"


def test_environment_helper_removes_bridge_settings(monkeypatch: pytest.MonkeyPatch) -> None:
    """The harness never lets the developer's own bridge settings leak into a run."""
    monkeypatch.setenv("UAIP_HTTP_PORT", "1")
    assert "UAIP_HTTP_PORT" not in clean_environment({})


@pytest.mark.windows_only
@pytest.mark.rust_only
@pytest.mark.difference("X-16")
def test_ctrl_break_cleans_up_like_the_end_of_stdin(
    start_bridge: Callable[..., BridgeProcess],
    fake_editor_executable: Path,
    tmp_path: Path,
) -> None:
    """The bridge handles the notification itself: it exits with 0 and leaves neither the lock nor the record."""
    project = make_project(tmp_path)
    bridge = start_bridge(
        {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(find_free_port()),
            "UAIP_UE_EDITOR_PATH": str(fake_editor_executable),
            RECORD_PATH_VARIABLE: str(tmp_path / "editor-record.json"),
        },
        is_new_process_group=True,
    )
    assert bridge.initialize() is not None
    envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Core.HealthCheck"}, timeout_seconds=180.0)
    assert envelope is not None and envelope.get("Success") is True
    assert list(project.directory.rglob("mcp_proxy.lock*"))

    bridge.send_ctrl_break()

    assert bridge.wait_exit(_EXIT_TIMEOUT_SECONDS) == 0
    assert not list(project.directory.rglob("mcp_proxy.lock*"))
