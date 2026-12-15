# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Expectations for the Rust bridge's log file: where it is written, how many are kept, and what is masked.

Every test is rust_only and names the registered difference it stands for (harness/known_differences.py).
"""

from __future__ import annotations

import json
import os
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess, parse_envelope
from harness.fake_ue_server import SHUTDOWN_COMMAND, FakeUeServer

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]

# Name of the project directory the attached_bridge fixture creates under the test directory.
_PROJECT_DIRECTORY_NAME: Final = "Sample"

# Number of log files the bridge keeps.
_KEPT_LOG_FILES: Final = 20

# Number of old log files that are put in the folder before the bridge starts.
_OLD_LOG_FILES: Final = 24

# Time the bridge is given to write or prune its log files, in seconds.
_LOG_WAIT_SECONDS: Final = 30.0

# Secret long enough to be masked in place (the bridge masks secrets of at least 8 characters).
_LONG_SECRET: Final = "Mixed-Case-Secret-0123"

# Text the bridge writes in place of a secret.
_MASK: Final = "<redacted>"

# Prefix of the text that replaces a whole line when the secret on it is too short to mask in place.
_SHORT_SECRET_LINE_PREFIX: Final = "<redacted: line contains a secret too short"


def _log_directory(test_directory: Path) -> Path:
    """Return the folder the bridge writes its log files to for the fixture's project."""
    return test_directory / _PROJECT_DIRECTORY_NAME / "Saved" / "UAIP" / "BridgeLogs"


def _log_files(log_directory: Path) -> list[Path]:
    """Return the bridge log files (and their backups) in the folder."""
    return sorted(log_directory.glob("bridge-*.log*"))


def _wait_for(is_ready: Callable[[], bool]) -> bool:
    """Poll the condition until it holds or the wait time is over, and return whether it held."""
    deadline = time.monotonic() + _LOG_WAIT_SECONDS
    while time.monotonic() < deadline:
        if is_ready():
            return True
        time.sleep(0.2)
    return is_ready()


def _own_log_file(log_directory: Path, process_id: int) -> Path | None:
    """Return the log file of the bridge with this process id, if it exists yet."""
    for log_file in _log_files(log_directory):
        if f"-{process_id}-" in log_file.name:
            return log_file
    return None


def _read_own_log(log_directory: Path, process_id: int) -> str:
    """Return the text of the bridge's own log file."""
    assert _wait_for(lambda: _own_log_file(log_directory, process_id) is not None), "the bridge wrote no log file"
    own_log_file = _own_log_file(log_directory, process_id)
    assert own_log_file is not None
    return own_log_file.read_text(encoding="utf-8", errors="replace")


def _call_execute(bridge: BridgeProcess, arguments: dict[str, Any]) -> dict[str, Any]:
    """Call uaip_execute and return the envelope the bridge put in the text content."""
    response = bridge.request("tools/call", {"name": "uaip_execute", "arguments": arguments})
    assert response is not None
    return parse_envelope(response["result"]["content"][0]["text"])


@pytest.mark.rust_only
@pytest.mark.difference("X-09")
def test_old_log_files_are_pruned_to_twenty_and_the_own_file_survives(
    attached_bridge: AttachedBridgeFactory,
    tmp_path: Path,
) -> None:
    """With more than twenty log files in the folder the oldest are deleted and the running bridge's file stays."""
    log_directory = _log_directory(tmp_path)
    log_directory.mkdir(parents=True)
    old_files: list[Path] = []
    for index in range(_OLD_LOG_FILES):
        old_file = log_directory / f"bridge-20200101-{index:06d}-1-aaaaaaaa.log"
        old_file.write_text("old\n", encoding="utf-8")
        old_time = 1_577_836_800 + index
        os.utime(old_file, (old_time, old_time))
        old_files.append(old_file)

    bridge, _server, _project = attached_bridge(config={"log_to_file": True})
    bridge.initialize()
    _call_execute(bridge, {"CommandName": "UAIP.Test.Echo", "Params": {}})

    assert _wait_for(lambda: len(_log_files(log_directory)) <= _KEPT_LOG_FILES)
    assert _own_log_file(log_directory, bridge.process.pid) is not None
    assert not old_files[0].exists()
    assert old_files[-1].exists()


@pytest.mark.rust_only
@pytest.mark.difference("X-09")
def test_a_caller_session_id_is_masked_in_the_log_whatever_its_letter_case(
    attached_bridge: AttachedBridgeFactory,
    tmp_path: Path,
) -> None:
    """A SessionId the caller supplied is registered as a secret; where the editor echoes it, the log masks it."""
    bridge, server, _project = attached_bridge(config={"log_to_file": True})
    bridge.initialize()
    server.shutdown_refusal_message = f"refused for {_LONG_SECRET.upper()} and {_LONG_SECRET.lower()}"

    _call_execute(bridge, {"CommandName": SHUTDOWN_COMMAND, "Params": {}, "SessionId": _LONG_SECRET})

    log_text = _read_own_log(_log_directory(tmp_path), bridge.process.pid)
    assert _LONG_SECRET.lower() not in log_text.lower()
    assert _MASK in log_text


@pytest.mark.rust_only
@pytest.mark.difference("X-09")
def test_a_line_with_a_secret_too_short_to_mask_is_replaced_whole(
    attached_bridge: AttachedBridgeFactory,
    tmp_path: Path,
) -> None:
    """A secret under eight characters cannot be masked safely in place, so the whole line is replaced."""
    short_secret = "Qx9~"
    bridge, server, _project = attached_bridge(config={"log_to_file": True})
    bridge.initialize()
    server.shutdown_refusal_message = f"refused for {short_secret}"

    _call_execute(bridge, {"CommandName": SHUTDOWN_COMMAND, "Params": {}, "SessionId": short_secret})

    log_text = _read_own_log(_log_directory(tmp_path), bridge.process.pid)
    assert short_secret not in log_text
    assert _SHORT_SECRET_LINE_PREFIX in log_text
