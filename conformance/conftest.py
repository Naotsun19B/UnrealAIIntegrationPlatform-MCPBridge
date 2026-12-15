# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Fixtures shared by the conformance tests.

Choose the implementation with --bridge python|rust (default rust). Paths come from options or environment
variables, so nothing about the machine is written into the repository:

- Python bridge sources: --python-bridge-directory / UAIP_PYTHON_BRIDGE_DIR
- Python interpreter for it: --python-executable / UAIP_PYTHON_EXECUTABLE (default: the interpreter running pytest)
- Rust bridge executable: --rust-bridge-executable / UAIP_RUST_BRIDGE_EXE (default: target/debug build)
- Rust bridge executable built with the panic-injection feature: --rust-panic-bridge-executable /
  UAIP_RUST_PANIC_BRIDGE_EXE (default: target/panic-injection/debug build, see below)
- Fake editor executable: --fake-editor-executable / UAIP_FAKE_EDITOR_EXE (default: target/debug build)
"""

from __future__ import annotations

import dataclasses
import os
import sys
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Final

import pytest

from harness.bridge_process import BridgeProcess
from harness.bridge_target import (
    KIND_PYTHON,
    KIND_RUST,
    REPOSITORY_ROOT,
    BridgeTarget,
    TargetUnavailableError,
)
from harness.fake_editor import FAKE_EDITOR_EXECUTABLE_NAME, RECORD_PATH_VARIABLE, stop_recorded_editor
from harness.fake_ue_server import FakeUeServer
from harness.known_differences import DIFFERENCE_MARKER, KNOWN_DIFFERENCES
from harness.observations import ObservationRecorder
from harness.project_fixture import (
    TEST_SECRET,
    ProjectFixture,
    clean_environment,
    find_free_port,
    make_project,
    write_instance_secret,
)

# Name of the Rust bridge executable the cargo workspace builds.
_RUST_BRIDGE_EXECUTABLE_NAME: Final = "uaip-mcp-bridge.exe"

# Variable that makes the lifecycle actor of a panic-injection build panic once. It is given to that bridge only.
_PANIC_INJECTION_VARIABLE: Final = "UAIP_BRIDGE_TEST_PANIC_IN_ACTOR"

# Directory, under the cargo target directory, that holds the panic-injection build. It is a separate target
# directory so that building with the feature never replaces the executable the other tests use:
#   cargo build --features panic-injection --target-dir target/panic-injection
_PANIC_INJECTION_TARGET_SUBDIRECTORY: Final = "panic-injection"

# Sibling directory of the frozen Python bridge when this repository is checked out inside the main repository.
_SIBLING_PYTHON_BRIDGE: Final = REPOSITORY_ROOT.parent / "MCPBridgePython"


def pytest_addoption(parser: pytest.Parser) -> None:
    """Register the command-line options that select the bridge and the helper executables."""
    parser.addoption("--bridge", choices=[KIND_PYTHON, KIND_RUST], default=KIND_RUST)
    parser.addoption("--python-bridge-directory", default=os.environ.get("UAIP_PYTHON_BRIDGE_DIR"))
    parser.addoption("--python-executable", default=os.environ.get("UAIP_PYTHON_EXECUTABLE", sys.executable))
    parser.addoption("--rust-bridge-executable", default=os.environ.get("UAIP_RUST_BRIDGE_EXE"))
    parser.addoption(
        "--rust-panic-bridge-executable", default=os.environ.get("UAIP_RUST_PANIC_BRIDGE_EXE")
    )
    parser.addoption("--fake-editor-executable", default=os.environ.get("UAIP_FAKE_EDITOR_EXE"))
    parser.addoption("--record-observations", default=None, help="Directory to write observed behavior to.")


def pytest_collection_modifyitems(items: list[pytest.Item]) -> None:
    """Refuse a one-bridge expectation that names no registered difference."""
    for item in items:
        is_one_sided = (item.get_closest_marker("rust_only") or item.get_closest_marker("python_only"))
        if not is_one_sided:
            continue

        marker = item.get_closest_marker(DIFFERENCE_MARKER)
        if marker is None or not marker.args or marker.args[0] not in KNOWN_DIFFERENCES:
            raise pytest.UsageError(
                f"{item.nodeid} is rust_only/python_only but has no registered difference id "
                f"(@pytest.mark.{DIFFERENCE_MARKER}(\"X-##\"), see harness/known_differences.py)"
            )


def pytest_runtest_setup(item: pytest.Item) -> None:
    """Skip tests whose markers exclude the selected bridge or this platform."""
    bridge_kind = item.config.getoption("--bridge")
    if item.get_closest_marker("rust_only") and bridge_kind != KIND_RUST:
        pytest.skip("expectation applies to the Rust bridge only")
    if item.get_closest_marker("python_only") and bridge_kind != KIND_PYTHON:
        pytest.skip("expectation applies to the Python bridge only")
    if item.get_closest_marker("windows_only") and sys.platform != "win32":
        pytest.skip("needs Windows")


def _cargo_target_directory() -> Path:
    """Return the cargo target directory. CARGO_TARGET_DIR is honored because it is not always under the repository."""
    target_directory_variable = os.environ.get("CARGO_TARGET_DIR")
    return (Path(target_directory_variable) if target_directory_variable else REPOSITORY_ROOT / "target")


def _debug_executable(name: str, target_directory: Path | None = None) -> Path:
    """Return the path of a built executable in a cargo target directory (this repository's by default).

    The debug build is preferred; a release build is used when only that one exists.
    """
    target_directory = (target_directory if target_directory is not None else _cargo_target_directory())
    debug_path = target_directory / "debug" / name
    release_path = target_directory / "release" / name
    return (release_path if (not debug_path.is_file() and release_path.is_file()) else debug_path)


@pytest.fixture(scope="session")
def bridge_target(request: pytest.FixtureRequest) -> BridgeTarget:
    """The bridge implementation selected for this run."""
    kind = request.config.getoption("--bridge")
    python_directory_option = request.config.getoption("--python-bridge-directory")
    rust_executable_option = request.config.getoption("--rust-bridge-executable")
    python_directory = (Path(python_directory_option) if python_directory_option else _SIBLING_PYTHON_BRIDGE)
    rust_executable = (
        Path(rust_executable_option) if rust_executable_option else _debug_executable(_RUST_BRIDGE_EXECUTABLE_NAME)
    )
    return BridgeTarget(
        kind=kind,
        python_executable=request.config.getoption("--python-executable"),
        python_bridge_directory=python_directory,
        rust_executable=rust_executable,
    )


@pytest.fixture(scope="session")
def panic_injection_bridge_target(bridge_target: BridgeTarget, request: pytest.FixtureRequest) -> BridgeTarget:
    """The Rust bridge built with --features panic-injection, which is the only build that can panic on demand.

    The Python bridge has no such entry, so a test that uses this target is marked rust_only.
    """
    option = request.config.getoption("--rust-panic-bridge-executable")
    executable = (
        Path(option)
        if option
        else _debug_executable(
            _RUST_BRIDGE_EXECUTABLE_NAME, _cargo_target_directory() / _PANIC_INJECTION_TARGET_SUBDIRECTORY
        )
    )
    return dataclasses.replace(bridge_target, rust_executable=executable)


@pytest.fixture(scope="session")
def fake_editor_executable(request: pytest.FixtureRequest) -> Path:
    """Path of the native fake editor; the test is skipped when it has not been built."""
    option = request.config.getoption("--fake-editor-executable")
    executable = (Path(option) if option else _debug_executable(FAKE_EDITOR_EXECUTABLE_NAME))
    if not executable.is_file():
        pytest.skip("the fake editor is not built (cargo build -p fake-editor)")
    return executable


@pytest.fixture
def observe(request: pytest.FixtureRequest) -> ObservationRecorder:
    """Recorder for baseline observations; a no-op unless --record-observations was given."""
    directory_option = request.config.getoption("--record-observations")
    return ObservationRecorder(
        (Path(directory_option) if directory_option else None),
        request.config.getoption("--bridge"),
    )


@pytest.fixture
def editor_record_paths() -> Iterator[list[Path]]:
    """Record files of the fake editors this test may launch. The editors that wrote one are stopped at the end."""
    record_paths: list[Path] = []
    yield record_paths
    for record_path in record_paths:
        stop_recorded_editor(record_path)


@pytest.fixture
def start_bridge(
    bridge_target: BridgeTarget,
    panic_injection_bridge_target: BridgeTarget,
    editor_record_paths: list[Path],
    tmp_path: Path,
) -> Iterator[Callable[..., BridgeProcess]]:
    """Factory that installs the selected bridge into a temporary directory and starts it.

    Every bridge started through the factory is killed when the test ends. With is_panic_injection the bridge is the
    panic-injection build and its environment (and only its environment) carries the variable that arms the panic.
    """
    started: list[BridgeProcess] = []

    def _start(
        environment_overrides: dict[str, str],
        config: dict[str, object] | None = None,
        *,
        is_new_process_group: bool = False,
        is_panic_injection: bool = False,
    ) -> BridgeProcess:
        """Start one bridge with a clean environment plus the given overrides."""
        target = (panic_injection_bridge_target if is_panic_injection else bridge_target)
        environment = dict(environment_overrides)
        if RECORD_PATH_VARIABLE in environment:
            editor_record_paths.append(Path(environment[RECORD_PATH_VARIABLE]))
        if is_panic_injection:
            environment[_PANIC_INJECTION_VARIABLE] = "1"
        try:
            command = target.install(tmp_path, config)
        except TargetUnavailableError as error:
            pytest.skip(str(error))
        bridge = BridgeProcess(
            command,
            clean_environment(environment),
            is_new_process_group=is_new_process_group,
        )
        started.append(bridge)
        return bridge

    yield _start

    for bridge in started:
        bridge.kill()


@pytest.fixture
def start_bridge_of_kind(
    bridge_target: BridgeTarget,
    editor_record_paths: list[Path],
    tmp_path: Path,
) -> Iterator[Callable[..., BridgeProcess]]:
    """Factory that starts a bridge of a chosen kind, whatever --bridge selected, for the mixed-bridge tests.

    Every bridge is installed into its own directory under the test directory, so two bridges never share a
    config.json, and every bridge started through the factory is killed when the test ends.
    """
    started: list[BridgeProcess] = []

    def _start(
        kind: str,
        environment_overrides: dict[str, str],
        config: dict[str, object] | None = None,
    ) -> BridgeProcess:
        """Start one bridge of the given kind with a clean environment plus the given overrides."""
        target = dataclasses.replace(bridge_target, kind=kind)
        if RECORD_PATH_VARIABLE in environment_overrides:
            editor_record_paths.append(Path(environment_overrides[RECORD_PATH_VARIABLE]))
        try:
            command = target.install(tmp_path / f"{kind}-{len(started)}", config)
        except TargetUnavailableError as error:
            pytest.skip(str(error))
        bridge = BridgeProcess(command, clean_environment(environment_overrides))
        started.append(bridge)
        return bridge

    yield _start

    for bridge in started:
        bridge.kill()


@pytest.fixture
def attached_bridge(
    start_bridge: Callable[..., BridgeProcess],
    tmp_path: Path,
) -> Iterator[Callable[..., tuple[BridgeProcess, FakeUeServer, ProjectFixture]]]:
    """Factory that starts a fake editor server and a guest-mode bridge attached to it.

    Returns the bridge, the server and the project. The server is stopped when the test ends.
    """
    servers: list[FakeUeServer] = []

    def _attach(
        config: dict[str, object] | None = None,
        *,
        is_keep_alive: bool = True,
        listen_delay_seconds: float = 0.0,
        is_panic_injection: bool = False,
    ) -> tuple[BridgeProcess, FakeUeServer, ProjectFixture]:
        """Create the project, start the server and start the bridge in attach-only mode.

        With a listen delay the server begins to listen only that many seconds after the bridge was started,
        which is what an editor that is still starting looks like. With is_panic_injection the bridge is the
        panic-injection build, armed to panic in its lifecycle actor.
        """
        project = make_project(tmp_path)
        port = find_free_port()
        write_instance_secret(project, port)
        server = FakeUeServer(
            port,
            str(project.project_file),
            TEST_SECRET,
            is_keep_alive=is_keep_alive,
            listen_delay_seconds=listen_delay_seconds,
        )
        server.start()
        servers.append(server)
        bridge = start_bridge(
            {
                "UAIP_UPROJECT_PATH": str(project.project_file),
                "UAIP_HTTP_PORT": str(port),
                "UAIP_ATTACH_ONLY": "1",
            },
            config,
            is_panic_injection=is_panic_injection,
        )
        return bridge, server, project

    yield _attach

    for server in servers:
        server.stop()
