# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Selects and installs the bridge implementation a conformance run talks to."""

from __future__ import annotations

import json
import shutil
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final

# Directory of this repository (the parent of conformance/).
REPOSITORY_ROOT: Final[Path] = Path(__file__).resolve().parents[2]

# File name of the optional settings file both bridges read next to themselves.
CONFIG_FILE_NAME: Final[str] = "config.json"

# Names of the bridge kinds accepted by --bridge.
KIND_PYTHON: Final[str] = "python"
KIND_RUST: Final[str] = "rust"


class TargetUnavailableError(RuntimeError):
    """Raised when the selected bridge cannot be found on this machine."""


@dataclass(frozen=True)
class BridgeTarget:
    """One bridge implementation under test (the frozen Python bridge or the Rust bridge)."""

    # Which implementation this is: KIND_PYTHON or KIND_RUST.
    kind: str

    # Interpreter that runs the Python bridge. Unused for the Rust bridge.
    python_executable: str

    # Directory holding the frozen Python bridge sources (thin_proxy.py and its modules).
    python_bridge_directory: Path | None

    # Path of the Rust bridge executable.
    rust_executable: Path | None

    def install(self, work_directory: Path, config: dict[str, Any] | None = None) -> list[str]:
        """Copy the bridge into work_directory, write config.json next to it, and return the command line.

        Copying keeps config.json out of the source tree and lets every test choose its own settings.
        """
        install_directory = work_directory / "bridge"
        install_directory.mkdir(parents=True, exist_ok=True)

        if self.kind == KIND_PYTHON:
            command = self._install_python(install_directory)
        else:
            command = self._install_rust(install_directory)

        if config is not None:
            (install_directory / CONFIG_FILE_NAME).write_text(json.dumps(config), encoding="utf-8")
        return command

    def _install_python(self, install_directory: Path) -> list[str]:
        """Copy the Python bridge's modules and return the interpreter command line."""
        source_directory = self.python_bridge_directory
        if source_directory is None or not (source_directory / "thin_proxy.py").is_file():
            raise TargetUnavailableError(
                "The Python bridge was not found. Pass --python-bridge-directory or set UAIP_PYTHON_BRIDGE_DIR."
            )
        source_files = [*source_directory.glob("*.py"), source_directory / "compatibility.json"]
        pyproject_file = source_directory / "pyproject.toml"
        if pyproject_file.is_file():
            source_files.append(pyproject_file)
        for source_file in source_files:
            shutil.copy2(source_file, install_directory / source_file.name)
        return [self.python_executable, str(install_directory / "thin_proxy.py")]

    def _install_rust(self, install_directory: Path) -> list[str]:
        """Copy the Rust executable and return its command line."""
        executable = self.rust_executable
        if executable is None or not executable.is_file():
            raise TargetUnavailableError(
                "The Rust bridge was not found. Build it with cargo or pass --rust-bridge-executable."
            )
        installed_executable = install_directory / executable.name
        shutil.copy2(executable, installed_executable)
        return [str(installed_executable)]
