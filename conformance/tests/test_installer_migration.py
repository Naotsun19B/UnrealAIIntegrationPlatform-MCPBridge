# Copyright 2026 Naotsun. Licensed under the MIT License.

"""The Rust installer taking over from a running 1.x Python bridge.

The installer must refuse while the 1.x bridge is alive, and after it has stopped it must replace the 1.x files
with the executable. The Python bridge has no installer command of its own, so every test here is rust_only.
These tests choose both kinds themselves and are skipped when either bridge is missing.
"""

from __future__ import annotations

import dataclasses
import shutil
import subprocess
from collections.abc import Callable
from pathlib import Path
from typing import Final

import pytest

from harness.bridge_process import BridgeProcess
from harness.bridge_target import KIND_PYTHON, KIND_RUST, BridgeTarget
from harness.project_fixture import find_free_port, make_project

pytestmark = [pytest.mark.rust_only, pytest.mark.windows_only, pytest.mark.difference("X-13")]

# Name of the plugin descriptor the installer looks for.
_PLUGIN_DESCRIPTOR_NAME: Final = "UnrealAIIntegrationPlatform.uplugin"

# Exit code of an install that stopped because a bridge is in use.
_EXIT_CODE_IN_USE: Final = 4

# Time the installer is given to finish, in seconds.
_INSTALL_TIMEOUT_SECONDS: Final = 120.0


def _run_installer(
    installer: Path,
    project_file: Path,
    destination: Path,
    home_directory: Path,
) -> subprocess.CompletedProcess[str]:
    """Run the installer's install command without a terminal, with every user folder inside the test directory."""
    home_directory.mkdir(parents=True, exist_ok=True)
    environment = {
        "SystemRoot": "C:\\Windows",
        "USERPROFILE": str(home_directory),
        "HOME": str(home_directory),
        "LOCALAPPDATA": str(home_directory),
    }
    return subprocess.run(
        [str(installer), "install", "--project", str(project_file), "--dest", str(destination), "--yes"],
        env=environment,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=_INSTALL_TIMEOUT_SECONDS,
        check=False,
    )


def test_install_waits_for_the_running_python_bridge_then_replaces_its_files(
    bridge_target: BridgeTarget,
    start_bridge_of_kind: Callable[..., BridgeProcess],
    tmp_path: Path,
) -> None:
    """A live 1.x bridge stops the install untouched; once it is gone the install leaves the executable."""
    project = make_project(tmp_path)
    plugin_directory = project.directory / "Plugins" / "UnrealAIIntegrationPlatform"
    plugin_directory.mkdir(parents=True)
    (plugin_directory / _PLUGIN_DESCRIPTOR_NAME).write_text('{"FileVersion": 3}', encoding="utf-8")

    # The port is a free one so that the bridge never reaches an editor that runs on the default port.
    python_bridge = start_bridge_of_kind(
        KIND_PYTHON,
        {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(find_free_port()),
            "UAIP_ATTACH_ONLY": "1",
        },
    )
    assert python_bridge.initialize() is not None, python_bridge.stderr_text
    destination = tmp_path / f"{KIND_PYTHON}-0" / "bridge"
    assert (destination / "thin_proxy.py").is_file()

    rust_target = dataclasses.replace(bridge_target, kind=KIND_RUST)
    assert rust_target.rust_executable is not None
    installer_directory = tmp_path / "package"
    installer_directory.mkdir()
    installer = installer_directory / rust_target.rust_executable.name
    shutil.copy2(rust_target.rust_executable, installer)
    home_directory = tmp_path / "home"

    blocked = _run_installer(installer, project.project_file, destination, home_directory)
    assert blocked.returncode == _EXIT_CODE_IN_USE, blocked.stdout + blocked.stderr
    assert (destination / "thin_proxy.py").is_file(), "a refused install must not touch the 1.x files"

    python_bridge.kill()

    installed = _run_installer(installer, project.project_file, destination, home_directory)
    assert installed.returncode == 0, installed.stdout + installed.stderr
    assert (destination / rust_target.rust_executable.name).is_file()
    assert not (destination / "thin_proxy.py").exists(), "the 1.x entry script must be removed"
