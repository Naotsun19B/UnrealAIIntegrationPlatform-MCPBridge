# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Safety invariants that hold for both bridges and are visible from outside the process."""

from __future__ import annotations

import contextlib
import json
import socket
import threading
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any, Final
from urllib.parse import urlsplit

import pytest

from harness.bridge_process import BridgeProcess
from harness.fake_editor import RECORD_PATH_VARIABLE
from harness.fake_ue_server import SLOW_COMMAND, FakeUeServer
from harness.project_fixture import (
    TEST_SECRET,
    ProjectFixture,
    find_free_port,
    make_project,
    write_instance_secret,
)

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]

# Factory that starts a fake editor of a chosen type and a bridge with extra environment variables.
EnvironmentBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, ProjectFixture]]

# Port the bridge assumes when no configuration names one.
_DEFAULT_HTTP_PORT: Final = 8765

# Time the bridge gets to end after stdin closed, in seconds.
_EXIT_TIMEOUT_SECONDS: Final = 30.0

# Time one TCP connection attempt to the fake editor may take, in seconds.
_CONNECT_TIMEOUT_SECONDS: Final = 5.0

# Settings that give the bridge a short command budget. They keep the order the bridge requires:
# health poll < unresponsive < command < start-up.
_SHORT_BUDGET_CONFIG: Final[dict[str, object]] = {
    "health_poll_interval_seconds": 1,
    "unresponsive_timeout_seconds": 2,
    "command_timeout_seconds": 4,
    "handshake_timeout_seconds": 3,
    "http_startup_timeout_seconds": 10,
}

# Time the slow command waits before it answers, in seconds. Longer than the command budget above.
_SLOW_COMMAND_DELAY_SECONDS: Final = 8

# Time to wait after the failure for a resend that would not be wanted, in seconds.
_RESEND_GRACE_SECONDS: Final = 3.0

# Time before the fake editor begins to listen, in seconds. Much longer than the status answer is allowed to take.
_LATE_LISTEN_SECONDS: Final = 30.0

# Longest the status query may take while the editor is not listening yet, in seconds.
_STATUS_ANSWER_SECONDS: Final = 10.0


def _is_listening(port: int) -> bool:
    """Tell whether something accepts TCP connections on the loopback port."""
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=_CONNECT_TIMEOUT_SECONDS):
            return True
    except OSError:
        return False


def _status_result(envelope: dict[str, Any]) -> dict[str, Any]:
    """Return the payload of a bridge tool answer, whichever of the two keys carries it."""
    payload = envelope.get("Data", envelope.get("Result"))
    assert isinstance(payload, dict)
    return payload


def test_an_attached_editor_is_left_running_when_the_bridge_ends(attached_bridge: AttachedBridgeFactory) -> None:
    """A bridge that only attached never stops the editor it found, whatever way it ends."""
    bridge, server, _project = attached_bridge()
    assert bridge.initialize() is not None
    assert bridge.call_tool("uaip_get_editor_status", {}) is not None

    bridge.close_stdin()
    exit_code = bridge.wait_exit(_EXIT_TIMEOUT_SECONDS)

    assert exit_code is not None, "the bridge kept running after stdin closed"
    assert _is_listening(server.port), "the attached editor stopped listening after the bridge ended"


@pytest.mark.python_only
@pytest.mark.difference("X-02")
def test_python_bridge_exits_on_unusable_settings(attached_bridge: AttachedBridgeFactory) -> None:
    """The 1.3.x Python bridge refuses to start with a wrongly typed boolean: exit code 2, no handshake."""
    bridge, _server, _project = attached_bridge(config={"attach_only": "yes"})

    exit_code = bridge.wait_exit(_EXIT_TIMEOUT_SECONDS)

    assert exit_code == 2
    assert "attach_only" in bridge.stderr_text


@pytest.mark.rust_only
@pytest.mark.difference("X-02")
def test_unusable_settings_still_negotiate_but_refuse_forwarded_tools(
    attached_bridge: AttachedBridgeFactory,
) -> None:
    """With a settings file that holds a wrongly typed boolean the MCP handshake works but tools refuse.

    This is a deliberate difference from the 1.3.x Python bridge, which exits instead (see the Python-only test).
    """
    bridge, _server, _project = attached_bridge(config={"attach_only": "yes"})

    initialize_response = bridge.initialize()
    assert initialize_response is not None
    assert "result" in initialize_response

    call_response = bridge.request(
        "tools/call",
        {"name": "uaip_execute", "arguments": {"CommandName": "UAIP.Test.Echo", "Params": {}}},
    )

    assert call_response is not None
    assert call_response["result"]["isError"] is True


@pytest.mark.rust_only
@pytest.mark.difference("X-02")
def test_unusable_settings_are_refused_with_the_configuration_error_code(
    attached_bridge: AttachedBridgeFactory,
) -> None:
    """The Rust bridge names the refusal ConfigValidationError and does not echo the offending value."""
    bridge, server, _project = attached_bridge(config={"attach_only": "yes"})
    bridge.initialize()

    call_response = bridge.request(
        "tools/call",
        {"name": "uaip_execute", "arguments": {"CommandName": "UAIP.Test.Echo", "Params": {}}},
    )

    assert call_response is not None
    text = call_response["result"]["content"][0]["text"]
    envelope = json.loads(text)
    assert envelope.get("ErrorCode") == "ConfigValidationError"
    assert "yes" not in text
    forwarded_requests = [request for request in server.requests if request.get("Path") == "/mcp"]
    assert not forwarded_requests, "a refused call must not reach the editor"


@pytest.mark.rust_only
@pytest.mark.difference("X-02")
def test_repaired_settings_are_usable_after_a_reload(
    attached_bridge: AttachedBridgeFactory,
    tmp_path: Path,
) -> None:
    """Once the file is repaired a reload adopts it, but the call's own arguments still cannot replace its values."""
    bridge, server, _project = attached_bridge(config={"attach_only": "yes"})
    bridge.initialize()
    damaged = bridge.call_tool("uaip_reload_config", {})
    assert damaged["ErrorCode"] == "ConfigValidationError"

    (tmp_path / "bridge" / "config.json").write_text('{"launch_attended": true}', encoding="utf-8")
    replaced = bridge.call_tool("uaip_reload_config", {"UProjectPath": str(tmp_path / "Other.uproject")})
    assert replaced["ErrorCode"] == "PolicyViolation"
    reloaded = bridge.call_tool("uaip_reload_config", {})
    assert reloaded["Success"] is True, reloaded

    assert bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Echo", "Params": {}})["Success"] is True
    assert server.commands_seen("UAIP.Test.Echo") == 1


@contextlib.contextmanager
def _occupied_default_port() -> Iterator[None]:
    """Keep something listening on the default port, unless another program already does."""
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        try:
            listener.bind(("127.0.0.1", _DEFAULT_HTTP_PORT))
        except OSError:
            # Taken already: connecting proves that it is a listener, which is all the test needs.
            socket.create_connection(("127.0.0.1", _DEFAULT_HTTP_PORT), _CONNECT_TIMEOUT_SECONDS).close()
        else:
            listener.listen()
        yield


@pytest.mark.rust_only
@pytest.mark.difference("X-02")
def test_an_unrelated_listener_on_the_default_port_does_not_block_the_repair(
    attached_bridge: AttachedBridgeFactory,
    tmp_path: Path,
) -> None:
    """The defaults standing in for unusable settings name a port nobody chose, so its listener is not an obstacle."""
    bridge, server, _project = attached_bridge(config={"attach_only": "yes"})
    bridge.initialize()
    (tmp_path / "bridge" / "config.json").write_text('{"launch_attended": true}', encoding="utf-8")

    with _occupied_default_port():
        reloaded = bridge.call_tool("uaip_reload_config", {})

    assert reloaded["Success"] is True, reloaded
    assert bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Echo", "Params": {}})["Success"] is True
    assert server.commands_seen("UAIP.Test.Echo") == 1


def _call_slow_command(bridge: BridgeProcess) -> Any:
    """Call a command that outlives the short command budget and return the raw response."""
    return bridge.request(
        "tools/call",
        {
            "name": "uaip_execute",
            "arguments": {"CommandName": SLOW_COMMAND, "Params": {"DelaySeconds": _SLOW_COMMAND_DELAY_SECONDS}},
        },
    )


def test_a_timed_out_call_is_sent_once(attached_bridge: AttachedBridgeFactory) -> None:
    """A call that outlives the command budget is reported as failed and is never sent a second time."""
    bridge, server, _project = attached_bridge(config=_SHORT_BUDGET_CONFIG)
    bridge.initialize()

    response = _call_slow_command(bridge)

    assert response is not None
    assert response["result"]["isError"] is True
    # The slow handler is still running in the fake; give a resend every chance to arrive before counting.
    time.sleep(_RESEND_GRACE_SECONDS)
    assert server.commands_seen(SLOW_COMMAND) == 1


@pytest.mark.rust_only
@pytest.mark.difference("X-06")
def test_a_timed_out_call_says_the_work_may_still_be_running(attached_bridge: AttachedBridgeFactory) -> None:
    """The Rust bridge reports its own command budget running out as Timeout, in an envelope."""
    bridge, _server, _project = attached_bridge(config=_SHORT_BUDGET_CONFIG)
    bridge.initialize()

    response = _call_slow_command(bridge)

    assert response is not None
    envelope = json.loads(response["result"]["content"][0]["text"])
    assert envelope["Success"] is False
    assert envelope["ErrorCode"] == "Timeout"
    assert envelope["Result"]["WorkAfterTimeout"] == "StillRunning"


def test_status_answers_while_the_editor_is_still_starting(attached_bridge: AttachedBridgeFactory) -> None:
    """With the editor's port not yet listening the status query returns at once and says so."""
    bridge, _server, _project = attached_bridge(listen_delay_seconds=_LATE_LISTEN_SECONDS)
    bridge.initialize()

    started_at = time.monotonic()
    envelope = bridge.call_tool("uaip_get_editor_status", {})
    elapsed_seconds = time.monotonic() - started_at

    assert envelope is not None
    assert envelope["Success"] is True
    assert elapsed_seconds < _STATUS_ANSWER_SECONDS
    assert _status_result(envelope)["IsPortListening"] is False


# Longest a stalled fake editor holds a request before it gives up, in seconds.
_STALL_HOLD_SECONDS: Final = 120.0

# Longest the tests wait for the lifecycle to report a state, in seconds.
_STATE_WAIT_SECONDS: Final = 40.0

# Time a forwarded call is left held by the stalled fake editor before the stall ends, in seconds. Shorter than the
# command budget in _SHORT_BUDGET_CONFIG.
_FORWARD_HOLD_SECONDS: Final = 1.5

# Pause between two status queries while a state is awaited, in seconds.
_STATE_POLL_SECONDS: Final = 0.5

# Time the bridge gets to act on a crash marker if it were going to, in seconds. Several health polls long.
_MARKER_OBSERVATION_SECONDS: Final = 5.0

# Environment variable that switches the version check off. It is read once, when the bridge starts.
_SKIP_VERSION_CHECK_VARIABLE: Final = "UAIP_BRIDGE_SKIP_VERSION_CHECK"

# A UAIP version below the floor of both bridges (1.2.0 for the 1.3.x bridge and 1.3.0 for the 2.0.0 bridge).
_TOO_OLD_UAIP_VERSION: Final = "1.1.9"

# A bridge requirement no bridge can meet.
_UNSATISFIABLE_BRIDGE_REQUIREMENT: Final = "99.0.0"

# Names of the proxy environment variables a client library would honour. The test sets them in upper case only,
# because Windows treats the names as case-insensitive.
_PROXY_VARIABLE_NAMES: Final = ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY")

# Command that is forwarded to the fake editor and answers at once.
_ECHO_COMMAND: Final = "UAIP.Test.Echo"


class _StallableFakeServer(FakeUeServer):
    """A fake editor whose /mcp route can be made to hold every request, as a busy game thread does.

    The port keeps accepting connections and the instance-proof still answers, so the bridge sees an editor that
    listens but does not answer a health ping.
    """

    def __init__(self, port: int, project_file: str, secret: str) -> None:
        super().__init__(port, project_file, secret)

        # While true, every POST to /mcp is held until this is cleared or the hold limit passes.
        self.is_stalled = False

        # Set by stop() so that held requests end with the test.
        self._is_released = threading.Event()

    def route(self, method: str, target: str, body: bytes) -> tuple[int, str, bytes]:
        """Hold a /mcp request while the server is stalled, then answer it normally."""
        if method == "POST" and urlsplit(target).path == "/mcp":
            deadline = time.monotonic() + _STALL_HOLD_SECONDS
            while self.is_stalled and not self._is_released.is_set() and time.monotonic() < deadline:
                time.sleep(0.1)
        return super().route(method, target, body)

    def stop(self) -> None:
        """Release the held requests, then stop serving."""
        self._is_released.set()
        super().stop()


@pytest.fixture
def bridge_with_environment(
    start_bridge: Callable[..., BridgeProcess],
    tmp_path: Path,
) -> Iterator[EnvironmentBridgeFactory]:
    """Factory that starts a fake editor and a bridge that gets extra environment variables.

    The fake editor is stopped when the test ends. The bridge only attaches unless is_attach_only is false, in which
    case it may launch the editor named by the environment.
    """
    servers: list[FakeUeServer] = []

    def _start(
        extra_environment: dict[str, str],
        config: dict[str, object] | None = None,
        *,
        server_type: type[FakeUeServer] = FakeUeServer,
        is_attach_only: bool = True,
    ) -> tuple[BridgeProcess, FakeUeServer, ProjectFixture]:
        """Create the project, start the fake editor of the given type and start the bridge."""
        project = make_project(tmp_path)
        port = find_free_port()
        write_instance_secret(project, port)
        server = server_type(port, str(project.project_file), TEST_SECRET)
        server.start()
        servers.append(server)
        environment = {
            "UAIP_UPROJECT_PATH": str(project.project_file),
            "UAIP_HTTP_PORT": str(port),
        }
        if is_attach_only:
            environment["UAIP_ATTACH_ONLY"] = "1"
        environment.update(extra_environment)
        return start_bridge(environment, config), server, project

    yield _start

    for server in servers:
        server.stop()


def _call_echo(bridge: BridgeProcess) -> dict[str, Any]:
    """Forward the echo command and return the MCP tool result as the bridge answered it."""
    response = bridge.request(
        "tools/call",
        {"name": "uaip_execute", "arguments": {"CommandName": _ECHO_COMMAND, "Params": {}}},
    )
    assert response is not None
    return response["result"]


def _read_state(bridge: BridgeProcess) -> str:
    """Return the lifecycle state the status tool reports."""
    status = bridge.call_tool("uaip_get_editor_status", {})
    assert status is not None
    return str(_status_result(status)["State"])


def _wait_for_state(bridge: BridgeProcess, expected_state: str) -> str:
    """Poll the status tool until it reports the state, and return the last state seen."""
    deadline = time.monotonic() + _STATE_WAIT_SECONDS
    state = _read_state(bridge)
    while state != expected_state and time.monotonic() < deadline:
        time.sleep(_STATE_POLL_SECONDS)
        state = _read_state(bridge)
    return state


@pytest.mark.windows_only
def test_unresponsive_editor_is_not_launched_over(
    bridge_with_environment: EnvironmentBridgeFactory,
    fake_editor_executable: Path,
    tmp_path: Path,
) -> None:
    """An editor that holds the port but stops answering is never launched over; calls fail until it recovers."""
    record_path = tmp_path / "editor-record.json"
    bridge, server, _project = bridge_with_environment(
        {"UAIP_UE_EDITOR_PATH": str(fake_editor_executable), RECORD_PATH_VARIABLE: str(record_path)},
        _SHORT_BUDGET_CONFIG,
        server_type=_StallableFakeServer,
        is_attach_only=False,
    )
    assert isinstance(server, _StallableFakeServer)
    bridge.initialize()
    first_call = bridge.call_tool("uaip_execute", {"CommandName": _ECHO_COMMAND, "Params": {}})
    assert first_call is not None and first_call["Success"] is True

    server.is_stalled = True
    stalled_state = _wait_for_state(bridge, "UNRESPONSIVE")
    failed = _call_echo(bridge)
    server.is_stalled = False
    recovered_state = _wait_for_state(bridge, "RUNNING")
    recovered = bridge.call_tool("uaip_execute", {"CommandName": _ECHO_COMMAND, "Params": {}})

    assert stalled_state == "UNRESPONSIVE", "the silent editor was never reported as unresponsive"
    assert failed["isError"] is True
    assert recovered_state == "RUNNING"
    assert recovered is not None and recovered["Success"] is True
    assert not record_path.exists(), "an editor was launched although the port was held by an unresponsive one"


def test_a_call_is_forwarded_to_an_unresponsive_editor_the_bridge_has_confirmed(
    bridge_with_environment: EnvironmentBridgeFactory,
) -> None:
    """A call made while the editor is reported as not answering still reaches it, and succeeds once it answers."""
    bridge, server, _project = bridge_with_environment(
        {},
        _SHORT_BUDGET_CONFIG,
        server_type=_StallableFakeServer,
    )
    assert isinstance(server, _StallableFakeServer)
    bridge.initialize()
    first_call = _call_echo(bridge)
    echoes_before_the_silence = server.commands_seen(_ECHO_COMMAND)

    server.is_stalled = True
    stalled_state = _wait_for_state(bridge, "UNRESPONSIVE")
    forwarded_results: list[dict[str, Any]] = []
    caller = threading.Thread(target=lambda: forwarded_results.append(_call_echo(bridge)))
    caller.start()
    # The call is held by the stalled editor. Release it well inside the command budget.
    time.sleep(_FORWARD_HOLD_SECONDS)
    server.is_stalled = False
    caller.join(_EXIT_TIMEOUT_SECONDS)

    assert not first_call.get("isError")
    assert echoes_before_the_silence == 1
    assert stalled_state == "UNRESPONSIVE", "the silent editor was never reported as unresponsive"
    assert not caller.is_alive(), "the forwarded call never ended"
    assert len(forwarded_results) == 1
    assert not forwarded_results[0].get("isError"), "the call to the confirmed editor was refused"
    assert server.commands_seen(_ECHO_COMMAND) == 2, "the call never reached the editor that holds the port"


def test_the_call_after_the_port_of_an_unresponsive_editor_went_down_does_not_reach_it(
    bridge_with_environment: EnvironmentBridgeFactory,
) -> None:
    """When the silent editor stops listening, the next call is decided by the launch path, not forwarded."""
    bridge, server, _project = bridge_with_environment(
        {},
        _SHORT_BUDGET_CONFIG,
        server_type=_StallableFakeServer,
    )
    assert isinstance(server, _StallableFakeServer)
    bridge.initialize()
    first_call = _call_echo(bridge)
    server.is_stalled = True
    stalled_state = _wait_for_state(bridge, "UNRESPONSIVE")

    server.stop()
    after_the_port_went_down = _call_echo(bridge)
    state_after = _read_state(bridge)

    assert not first_call.get("isError")
    assert stalled_state == "UNRESPONSIVE", "the silent editor was never reported as unresponsive"
    assert after_the_port_went_down["isError"] is True
    assert state_after != "RUNNING", "the bridge reported a running editor although nothing listens"
    assert server.commands_seen(_ECHO_COMMAND) == 1, "a call reached an editor whose port was down"


def _write_crash_marker(project: ProjectFixture) -> Path:
    """Write the file the editor leaves behind when it dies, and return its path."""
    marker_path = project.directory / "Saved" / "UAIP" / ".crashmarker"
    marker_path.parent.mkdir(parents=True, exist_ok=True)
    marker_path.write_text("", encoding="utf-8")
    return marker_path


def test_crash_marker_is_ignored_while_the_port_listens(attached_bridge: AttachedBridgeFactory) -> None:
    """A crash marker next to a port that answers does not make the editor crashed, and is left alone."""
    bridge, server, project = attached_bridge(config=_SHORT_BUDGET_CONFIG)
    bridge.initialize()
    first_call = bridge.call_tool("uaip_execute", {"CommandName": _ECHO_COMMAND, "Params": {}})
    assert first_call is not None and first_call["Success"] is True
    marker_path = _write_crash_marker(project)

    time.sleep(_MARKER_OBSERVATION_SECONDS)
    state = _read_state(bridge)
    second_call = bridge.call_tool("uaip_execute", {"CommandName": _ECHO_COMMAND, "Params": {}})

    assert state == "RUNNING"
    assert second_call is not None and second_call["Success"] is True
    assert server.commands_seen(_ECHO_COMMAND) == 2
    assert marker_path.is_file(), "the bridge removed a crash marker while the editor was alive"


def test_crash_marker_is_read_once_the_port_stops_listening(attached_bridge: AttachedBridgeFactory) -> None:
    """Control for the test above: the same marker does count when nothing listens any more."""
    bridge, server, project = attached_bridge(config=_SHORT_BUDGET_CONFIG)
    bridge.initialize()
    first_call = bridge.call_tool("uaip_execute", {"CommandName": _ECHO_COMMAND, "Params": {}})
    assert first_call is not None and first_call["Success"] is True
    _write_crash_marker(project)

    server.stop()
    state = _wait_for_state(bridge, "CRASHED")

    assert state == "CRASHED"


@pytest.mark.rust_only
@pytest.mark.difference("X-20")
def test_proxy_environment_variables_are_ignored(
    bridge_with_environment: EnvironmentBridgeFactory,
) -> None:
    """With proxy variables set, the bridge still dials the editor directly; the named proxy gets no connection."""
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as proxy_listener:
        proxy_listener.bind(("127.0.0.1", 0))
        proxy_listener.listen()
        proxy_listener.settimeout(0.0)
        proxy_url = f"http://127.0.0.1:{proxy_listener.getsockname()[1]}"
        environment = {name: proxy_url for name in _PROXY_VARIABLE_NAMES}
        # The exclusion list names an address that is not the editor's, so a bridge that read it would proxy.
        environment["NO_PROXY"] = "[::1]"
        bridge, server, _project = bridge_with_environment(environment)
        bridge.initialize()

        status = bridge.call_tool("uaip_get_editor_status", {})
        forwarded = bridge.call_tool("uaip_execute", {"CommandName": _ECHO_COMMAND, "Params": {}})
        try:
            proxy_listener.accept()
            has_proxy_connection = True
        except BlockingIOError:
            has_proxy_connection = False

    assert status is not None and _status_result(status)["IsPortListening"] is True
    assert forwarded is not None and forwarded["Success"] is True
    assert server.commands_seen(_ECHO_COMMAND) == 1, "the editor did not receive the call directly"
    assert not has_proxy_connection, "the bridge connected to the proxy named by the environment"


class _HeaderRecordingFakeServer(FakeUeServer):
    """A fake editor that also keeps the header names and values of every request it receives."""

    def __init__(self, port: int, project_file: str, secret: str) -> None:
        super().__init__(port, project_file, secret)

        # Headers of every request, in arrival order, with lower-case names.
        self.request_headers: list[dict[str, str]] = []

    def _build_server(self) -> Any:
        """Build the HTTP server and wrap its handler so that each request's headers are recorded first."""
        http_server = super()._build_server()
        base_handler = http_server.RequestHandlerClass
        recording_server = self

        class _RecordingHandler(base_handler):  # type: ignore[valid-type, misc]
            """Records the headers, then handles the request as the base handler does."""

            def _record_and_handle(self) -> None:
                """Keep the headers of this request and hand it on."""
                headers = {name.lower(): value for name, value in self.headers.items()}
                with recording_server._lock:
                    recording_server.request_headers.append(headers)
                base_handler._handle(self)

            do_GET = _record_and_handle
            do_POST = _record_and_handle
            do_HEAD = _record_and_handle

        http_server.RequestHandlerClass = _RecordingHandler
        return http_server


# Headers a forwarding proxy adds. None of them may reach the editor from a bridge that does not use a proxy.
_FORWARDING_HEADER_NAMES: Final = (
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "forwarded",
    "x-real-ip",
    "via",
    "proxy-authorization",
    "proxy-connection",
)


@pytest.mark.rust_only
@pytest.mark.difference("X-20")
@pytest.mark.parametrize(
    "no_proxy_value",
    [
        pytest.param("[::1]", id="bracketed-ipv6-loopback"),
        pytest.param("[::1],localhost", id="bracketed-ipv6-loopback-and-localhost"),
        pytest.param("*", id="everything"),
        pytest.param(None, id="not-set"),
    ],
)
def test_no_proxy_in_any_form_changes_neither_the_connection_nor_the_request_headers(
    bridge_with_environment: EnvironmentBridgeFactory,
    no_proxy_value: str | None,
) -> None:
    """Whatever the exclusion list says, the editor is dialled directly and sees no forwarding header.

    The case without an exclusion list is the control: a bridge that read the list would behave differently between
    the cases, and one that read the proxy variables would connect to the named proxy in all of them.
    """
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as proxy_listener:
        proxy_listener.bind(("127.0.0.1", 0))
        proxy_listener.listen()
        proxy_listener.settimeout(0.0)
        proxy_url = f"http://127.0.0.1:{proxy_listener.getsockname()[1]}"
        environment = {name: proxy_url for name in _PROXY_VARIABLE_NAMES}
        if no_proxy_value is not None:
            environment["NO_PROXY"] = no_proxy_value
        bridge, server, _project = bridge_with_environment(environment, server_type=_HeaderRecordingFakeServer)
        assert isinstance(server, _HeaderRecordingFakeServer)
        bridge.initialize()

        status = bridge.call_tool("uaip_get_editor_status", {})
        forwarded = bridge.call_tool("uaip_execute", {"CommandName": _ECHO_COMMAND, "Params": {}})
        try:
            proxy_listener.accept()
            has_proxy_connection = True
        except BlockingIOError:
            has_proxy_connection = False

    assert status is not None and _status_result(status)["IsPortListening"] is True
    assert forwarded is not None and forwarded["Success"] is True
    assert server.commands_seen(_ECHO_COMMAND) == 1, "the editor did not receive the call directly"
    assert not has_proxy_connection, "the bridge connected to the proxy named by the environment"
    # The recorder is read first, so that an empty list cannot pass the absence check below.
    assert server.request_headers, "the editor recorded no request"
    assert all("host" in headers for headers in server.request_headers), "the recorder did not read the headers"
    for headers in server.request_headers:
        added = sorted(name for name in _FORWARDING_HEADER_NAMES if name in headers)
        assert not added, f"the editor received forwarding headers: {added}"


@pytest.mark.parametrize(
    ("uaip_version", "minimum_bridge_version", "is_refused"),
    [
        pytest.param("1.3.0", "1.0.0", False, id="compatible"),
        pytest.param(_TOO_OLD_UAIP_VERSION, "1.0.0", True, id="editor-too-old"),
        pytest.param("1.3.0", _UNSATISFIABLE_BRIDGE_REQUIREMENT, True, id="bridge-too-old"),
    ],
)
def test_a_too_old_editor_is_refused_and_a_too_new_bridge_requirement_is_reported(
    attached_bridge: AttachedBridgeFactory,
    uaip_version: str,
    minimum_bridge_version: str,
    is_refused: bool,
) -> None:
    """Both directions of the version contract refuse a forwarded call, while the bridge's own tools keep working."""
    bridge, server, _project = attached_bridge()
    server.uaip_version = uaip_version
    server.min_bridge_version = minimum_bridge_version
    bridge.initialize()

    first_call = _call_echo(bridge)
    second_call = _call_echo(bridge)
    status = bridge.call_tool("uaip_get_editor_status", {})

    assert status is not None and status["Success"] is True
    if not is_refused:
        assert not first_call.get("isError")
        assert not second_call.get("isError")
        assert server.commands_seen(_ECHO_COMMAND) == 2
        return
    # Only the wording of the first refusal is shared; what a repeated call says differs (see X-18).
    assert first_call["isError"] is True
    assert "version incompatible" in first_call["content"][0]["text"]
    assert second_call["isError"] is True
    assert server.commands_seen(_ECHO_COMMAND) == 0, "a refused call reached the editor"


@pytest.mark.python_only
@pytest.mark.difference("X-18")
@pytest.mark.parametrize(
    ("uaip_version", "minimum_bridge_version"),
    [
        pytest.param(_TOO_OLD_UAIP_VERSION, "1.0.0", id="editor-too-old"),
        pytest.param("1.3.0", _UNSATISFIABLE_BRIDGE_REQUIREMENT, id="bridge-too-old"),
    ],
)
def test_a_repeated_version_refusal_repeats_the_cached_text(
    attached_bridge: AttachedBridgeFactory,
    uaip_version: str,
    minimum_bridge_version: str,
) -> None:
    """The Python bridge names the cause once, then repeats a cached text without the cause."""
    bridge, server, _project = attached_bridge()
    server.uaip_version = uaip_version
    server.min_bridge_version = minimum_bridge_version
    bridge.initialize()

    first_call = _call_echo(bridge)
    second_call = _call_echo(bridge)

    assert first_call["isError"] is True
    assert first_call["content"][0]["text"].startswith("UAIP version incompatible")
    assert second_call["isError"] is True
    assert "incompatible with this Bridge" in second_call["content"][0]["text"]
    assert server.commands_seen(_ECHO_COMMAND) == 0


@pytest.mark.rust_only
@pytest.mark.difference("X-18")
@pytest.mark.parametrize(
    ("uaip_version", "minimum_bridge_version", "decline_reason"),
    [
        pytest.param(_TOO_OLD_UAIP_VERSION, "1.0.0", "UaipVersionUnsupported", id="editor-too-old"),
        pytest.param("1.3.0", _UNSATISFIABLE_BRIDGE_REQUIREMENT, "BridgeVersionUnsupported", id="bridge-too-old"),
    ],
)
def test_a_version_refusal_names_the_side_that_is_unsupported(
    attached_bridge: AttachedBridgeFactory,
    uaip_version: str,
    minimum_bridge_version: str,
    decline_reason: str,
) -> None:
    """The Rust bridge refuses as PreconditionFailed in an envelope, naming the side and the way out, every time."""
    bridge, server, _project = attached_bridge()
    server.uaip_version = uaip_version
    server.min_bridge_version = minimum_bridge_version
    bridge.initialize()

    refusals = [
        bridge.call_tool("uaip_execute", {"CommandName": _ECHO_COMMAND, "Params": {}}),
        bridge.call_tool("uaip_execute", {"CommandName": _ECHO_COMMAND, "Params": {}}),
    ]

    for refusal in refusals:
        assert refusal is not None
        assert refusal["Success"] is False
        assert refusal["ErrorCode"] == "PreconditionFailed"
        assert refusal["Result"]["DeclineReason"] == decline_reason
        assert refusal["RecommendedAction"]


def test_the_version_check_skip_is_ignored_after_startup(
    bridge_with_environment: EnvironmentBridgeFactory,
    tmp_path: Path,
) -> None:
    """Asking for the skip through the settings file and a reload does not switch the version check off."""
    bridge, server, _project = bridge_with_environment({})
    server.uaip_version = _TOO_OLD_UAIP_VERSION
    bridge.initialize()
    (tmp_path / "bridge" / "config.json").write_text(
        json.dumps(
            {
                "launch_attended": True,
                "skip_version_check": True,
                _SKIP_VERSION_CHECK_VARIABLE: True,
            }
        ),
        encoding="utf-8",
    )

    # Whether the reload takes the file is not what is checked; only that the skip it asks for never happens.
    bridge.call_tool("uaip_reload_config", {})
    refused = _call_echo(bridge)
    status = bridge.call_tool("uaip_get_editor_status", {})

    assert refused["isError"] is True
    assert "version incompatible" in refused["content"][0]["text"]
    assert server.commands_seen(_ECHO_COMMAND) == 0
    assert status is not None and "VersionCheckSkipped" not in _status_result(status)


def test_the_version_check_skip_set_at_startup_lets_an_old_editor_through(
    bridge_with_environment: EnvironmentBridgeFactory,
) -> None:
    """Control for the test above: the same old editor is accepted when the variable is set as the bridge starts."""
    bridge, server, _project = bridge_with_environment({_SKIP_VERSION_CHECK_VARIABLE: "true"})
    server.uaip_version = _TOO_OLD_UAIP_VERSION
    bridge.initialize()

    forwarded = _call_echo(bridge)

    assert not forwarded.get("isError")
    assert server.commands_seen(_ECHO_COMMAND) == 1


@pytest.mark.parametrize("identity_fault", ["wrong_secret", "other_project"])
def test_an_active_version_check_skip_does_not_skip_the_identity_checks(
    bridge_with_environment: EnvironmentBridgeFactory,
    tmp_path: Path,
    identity_fault: str,
) -> None:
    """With the version check switched off, an editor that fails the identity checks still gets nothing forwarded."""
    bridge, server, _project = bridge_with_environment({_SKIP_VERSION_CHECK_VARIABLE: "1"})
    if identity_fault == "wrong_secret":
        # The editor signs its proof with a secret other than the one in the instance-secret file.
        server.secret = "not-the-secret-in-the-file"
    else:
        # The editor has no proof to give and reports a project file that is not the project the bridge serves.
        server.has_instance_proof = False
        server.project_file = str(tmp_path / "SomewhereElse" / "SomewhereElse.uproject")
    bridge.initialize()

    refused = _call_echo(bridge)

    assert refused["isError"] is True, "an editor that failed an identity check was used because the skip was on"
    assert server.commands_seen(_ECHO_COMMAND) == 0


@pytest.mark.parametrize("has_instance_proof", [True, False])
def test_an_active_version_check_skip_still_forwards_to_the_right_editor(
    bridge_with_environment: EnvironmentBridgeFactory,
    has_instance_proof: bool,
) -> None:
    """Control for the test above: the right editor gets the command, whether a proof or its project identifies it."""
    bridge, server, _project = bridge_with_environment({_SKIP_VERSION_CHECK_VARIABLE: "1"})
    server.has_instance_proof = has_instance_proof
    bridge.initialize()

    forwarded = _call_echo(bridge)

    assert not forwarded.get("isError")
    assert server.commands_seen(_ECHO_COMMAND) == 1


@pytest.mark.rust_only
@pytest.mark.difference("X-19")
def test_an_active_version_check_skip_is_reported_in_the_status(
    bridge_with_environment: EnvironmentBridgeFactory,
) -> None:
    """A skip that is in force is visible: the status says so, and an unreadable value is reported as ignored."""
    skipping_bridge, _skipping_server, _skipping_project = bridge_with_environment(
        {_SKIP_VERSION_CHECK_VARIABLE: "1"}
    )
    skipping_bridge.initialize()
    skipping_status = skipping_bridge.call_tool("uaip_get_editor_status", {})
    # Both bridges are installed to the same place, and a running executable cannot be replaced.
    skipping_bridge.kill()
    unreadable_bridge, unreadable_server, _unreadable_project = bridge_with_environment(
        {_SKIP_VERSION_CHECK_VARIABLE: "yes"}
    )
    unreadable_server.uaip_version = _TOO_OLD_UAIP_VERSION
    unreadable_bridge.initialize()

    unreadable_status = unreadable_bridge.call_tool("uaip_get_editor_status", {})
    unreadable_call = _call_echo(unreadable_bridge)

    assert skipping_status is not None and _status_result(skipping_status)["VersionCheckSkipped"] is True
    assert unreadable_status is not None
    assert "VersionCheckSkipped" not in _status_result(unreadable_status)
    assert _SKIP_VERSION_CHECK_VARIABLE in _status_result(unreadable_status)["IgnoredSettings"]
    assert unreadable_call["isError"] is True, "a value that is not a strict boolean switched the check off"
    assert unreadable_server.commands_seen(_ECHO_COMMAND) == 0
