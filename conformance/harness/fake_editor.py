# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Locates the native fake editor and builds the launch scripts the tests use to start it."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Final

# Name of the fake editor executable the cargo workspace builds.
FAKE_EDITOR_EXECUTABLE_NAME: Final[str] = "fake-editor.exe"

# Environment variable that makes the fake editor write its pid and arguments to a file.
RECORD_PATH_VARIABLE: Final[str] = "FAKE_EDITOR_RECORD_PATH"


def write_batch_wrapper(wrapper_path: Path, fake_editor_executable: Path) -> Path:
    """Write a .bat file that forwards all of its arguments to the fake editor, and return it.

    The real editor is often started through a .bat wrapper, so the bridge's batch launch path is exercised
    with this script. The executable path is written into the script at run time, never into the repository.
    """
    wrapper_path.write_text(f'@echo off\r\n"{fake_editor_executable}" %*\r\n', encoding="utf-8")
    return wrapper_path


def read_record(record_path: Path) -> dict[str, object]:
    """Read the record file the fake editor wrote at startup (its pid and received arguments)."""
    return json.loads(record_path.read_text(encoding="utf-8"))
