# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Creates throwaway project directories and the small files the bridge reads from them."""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Final

# Secret written for fake servers started by the tests: 64 uppercase hex characters.
TEST_SECRET: Final[str] = "AB" * 32

# Environment variables with this prefix configure the bridge, so a test run never inherits them.
_BRIDGE_ENVIRONMENT_PREFIX: Final[str] = "UAIP_"


@dataclass(frozen=True)
class ProjectFixture:
    """A project directory with a .uproject file."""

    # Directory that contains the .uproject file.
    directory: Path

    # Path of the .uproject file.
    project_file: Path


def make_project(parent_directory: Path, directory_name: str = "Sample") -> ProjectFixture:
    """Create <parent>/<directory_name>/<directory_name>.uproject and return it."""
    directory = parent_directory / directory_name
    directory.mkdir(parents=True, exist_ok=True)
    project_file = directory / f"{directory_name}.uproject"
    project_file.write_text(json.dumps({"FileVersion": 3}), encoding="utf-8")
    return ProjectFixture(directory, project_file)


def write_instance_secret(project: ProjectFixture, port: int, secret: str = TEST_SECRET) -> Path:
    """Write the per-port instance secret file the way the editor does and return its path."""
    secret_directory = project.directory / "Saved" / "UAIP" / "InstanceSecrets"
    secret_directory.mkdir(parents=True, exist_ok=True)
    secret_path = secret_directory / f"{port}.txt"
    secret_path.write_text(secret, encoding="ascii")
    return secret_path


def find_free_port() -> int:
    """Return a TCP port that was free a moment ago."""
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        probe.bind(("127.0.0.1", 0))
        return int(probe.getsockname()[1])


def clean_environment(overrides: dict[str, str]) -> dict[str, str]:
    """Return the current environment without bridge settings, plus the given overrides."""
    environment = {
        name: value for name, value in os.environ.items() if not name.startswith(_BRIDGE_ENVIRONMENT_PREFIX)
    }
    environment["PYTHONUTF8"] = "1"
    environment.update(overrides)
    return environment


def is_process_running(process_id: int) -> bool:
    """Return whether a process with this id is still alive (Windows)."""
    if sys.platform != "win32":
        raise NotImplementedError("is_process_running is implemented for Windows only")
    completed = subprocess.run(
        ["tasklist", "/FI", f"PID eq {process_id}", "/NH", "/FO", "CSV"],
        capture_output=True,
        text=True,
        check=False,
    )
    return f'"{process_id}"' in completed.stdout
