# Copyright 2026 Naotsun. Licensed under the MIT License.

"""One project served by a 1.3.x Python bridge and a 2.0 Rust bridge at the same time.

During a migration both kinds can be configured for the same project, so they must not break each other: the project
lock holds across kinds, and neither deletes the other's files. These tests choose the kind of every bridge
themselves, so they do not depend on --bridge. They are skipped when either bridge or the fake editor is missing.
"""

from __future__ import annotations

import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Final

import pytest

from harness.bridge_process import BridgeProcess, parse_envelope
from harness.bridge_target import KIND_PYTHON, KIND_RUST
from harness.fake_editor import RECORD_PATH_VARIABLE
from harness.fake_ue_server import FakeUeServer
from harness.project_fixture import (
    TEST_SECRET,
    ProjectFixture,
    find_free_port,
    make_project,
    write_instance_secret,
)

# Time a launching call may take, in seconds. The editor is started and awaited.
_LAUNCH_TIMEOUT_SECONDS: Final = 180.0

# Time the bridge is given to write its log file, in seconds.
_LOG_WAIT_SECONDS: Final = 30.0

# Pairs of (bridge that launches the editor first, bridge that is refused second).
_BRIDGE_ORDERS: Final[list[tuple[str, str]]] = [(KIND_PYTHON, KIND_RUST), (KIND_RUST, KIND_PYTHON)]


@pytest.fixture
def served_project(tmp_path: Path) -> Iterator[tuple[ProjectFixture, FakeUeServer]]:
    """A project with a fake editor server that already holds its instance secret."""
    project = make_project(tmp_path)
    port = find_free_port()
    write_instance_secret(project, port)
    server = FakeUeServer(port, str(project.project_file), TEST_SECRET)
    server.start()
    yield project, server
    server.stop()


def _launch_environment(project: ProjectFixture, editor_path: Path, record_path: Path) -> dict[str, str]:
    """Return the environment that makes a bridge launch the fake editor on a port of its own."""
    return {
        "UAIP_UPROJECT_PATH": str(project.project_file),
        "UAIP_HTTP_PORT": str(find_free_port()),
        "UAIP_UE_EDITOR_PATH": str(editor_path),
        RECORD_PATH_VARIABLE: str(record_path),
    }


@pytest.mark.windows_only
@pytest.mark.parametrize(("first_kind", "second_kind"), _BRIDGE_ORDERS)
def test_a_second_bridge_of_the_other_kind_is_refused_the_lock(
    first_kind: str,
    second_kind: str,
    start_bridge_of_kind: Callable[..., BridgeProcess],
    fake_editor_executable: Path,
    tmp_path: Path,
) -> None:
    """While one bridge owns the project's editor, a bridge of the other kind does not launch a second editor."""
    project = make_project(tmp_path)
    first_record = tmp_path / "first-record.json"
    second_record = tmp_path / "second-record.json"
    first_bridge = start_bridge_of_kind(
        first_kind,
        _launch_environment(project, fake_editor_executable, first_record),
    )
    first_bridge.initialize()
    first_envelope = first_bridge.call_tool(
        "uaip_execute",
        {"CommandName": "UAIP.Core.HealthCheck"},
        timeout_seconds=_LAUNCH_TIMEOUT_SECONDS,
    )
    assert first_envelope is not None and first_envelope["Success"] is True

    second_bridge = start_bridge_of_kind(
        second_kind,
        _launch_environment(project, fake_editor_executable, second_record),
    )
    second_bridge.initialize()
    second_response = second_bridge.request(
        "tools/call",
        {"name": "uaip_execute", "arguments": {"CommandName": "UAIP.Core.HealthCheck"}},
        timeout_seconds=_LAUNCH_TIMEOUT_SECONDS,
    )

    # The Python bridge words this refusal as plain text, the Rust bridge as an envelope.
    assert second_response is not None
    assert second_response["result"]["isError"] is True
    refusal_text = second_response["result"]["content"][0]["text"]
    assert not second_record.exists(), "the refused bridge must not have launched an editor"
    if second_kind == KIND_RUST:
        assert parse_envelope(refusal_text)["ErrorCode"] == "TooManyRequests"
    else:
        assert "already driving this project" in refusal_text


@pytest.mark.windows_only
def test_each_bridge_reads_the_others_lock_survivors_and_log(
    start_bridge_of_kind: Callable[..., BridgeProcess],
    served_project: tuple[ProjectFixture, FakeUeServer],
    tmp_path: Path,
) -> None:
    """A Rust bridge's log file is still there, unchanged in name, after a Python bridge worked on the project."""
    project, server = served_project
    environment = {
        "UAIP_UPROJECT_PATH": str(project.project_file),
        "UAIP_HTTP_PORT": str(server.port),
        "UAIP_ATTACH_ONLY": "1",
    }
    rust_bridge = start_bridge_of_kind(KIND_RUST, environment, {"log_to_file": True})
    rust_bridge.initialize()
    rust_bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Echo", "Params": {}})
    log_directory = project.directory / "Saved" / "UAIP" / "BridgeLogs"
    deadline = time.monotonic() + _LOG_WAIT_SECONDS
    while not list(log_directory.glob("bridge-*.log")) and time.monotonic() < deadline:
        time.sleep(0.2)
    log_names_before = sorted(path.name for path in log_directory.glob("bridge-*.log*"))
    assert log_names_before, "the Rust bridge wrote no log file"

    python_bridge = start_bridge_of_kind(KIND_PYTHON, environment)
    python_bridge.initialize()
    python_envelope = python_bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Echo", "Params": {}})

    assert python_envelope is not None
    assert python_envelope["Success"] is True
    log_names_after = sorted(path.name for path in log_directory.glob("bridge-*.log*"))
    assert set(log_names_before) <= set(log_names_after)
