# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Invariants of a configuration reload: what was fixed when the bridge started stays fixed."""

from __future__ import annotations

import json
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any, Final
from urllib.parse import urlsplit

import pytest

from harness.bridge_process import BridgeProcess
from harness.bridge_target import KIND_RUST, BridgeTarget
from harness.fake_ue_server import FakeUeServer
from harness.project_fixture import TEST_SECRET, find_free_port, make_project, write_instance_secret

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]

# Pinned setting that lets a reload replace the editor path and the extra launch arguments.
_LAUNCH_COMMAND_KEY: Final = "allow_reload_launch_command"

# Pinned setting that lets a reload switch to another project.
_PROJECT_SWITCH_KEY: Final = "allow_reload_project_switch"

# Pinned setting that lets a reload carry an override of the UAIP ini file.
_INI_OVERRIDE_KEY: Final = "allow_reload_uaip_ini_override"

# Pinned setting that lets a reload carry arguments that make the engine run commands.
_ENGINE_COMMAND_KEY: Final = "allow_reload_engine_command_arguments"

# Pinned setting that lets the bridge attach to an editor that does not report its project.
_UNVERIFIED_ATTACH_KEY: Final = "allow_unverified_attach"

# Pinned setting that lets the bridge accept a port whose owner it could not confirm.
_UNVERIFIED_PORT_OWNER_KEY: Final = "allow_unverified_port_owner"

# Every opt-in the loosened file switches on.
_LOOSENED_KEYS: Final = (
    _LAUNCH_COMMAND_KEY,
    _PROJECT_SWITCH_KEY,
    _INI_OVERRIDE_KEY,
    _ENGINE_COMMAND_KEY,
    _UNVERIFIED_ATTACH_KEY,
    _UNVERIFIED_PORT_OWNER_KEY,
)

# Extra editor argument that only an enabled ini-override opt-in would let a reload carry.
_INI_OVERRIDE_ARGUMENT: Final = "-ini:UAIP:/Script/UAIPCore.Example:Key=1"

# Extra editor argument that only an enabled engine-command opt-in would let a reload carry.
_ENGINE_COMMAND_ARGUMENT: Final = "-ExecCmds=quit"

# Settings key whose wrongly typed value makes the file unusable at startup.
_DAMAGING_KEY: Final = "attach_only"

# Text shared by the refusals of a launch command or a project path that is fixed at startup.
_FIXED_AT_START_TEXT: Final = "fixed when the bridge starts"

# Text of the refusal of an ini override, which names the file to edit instead.
_INI_REFUSAL_TEXT: Final = "Config/DefaultUAIP.ini instead"

# Text of the refusal of an engine command argument. The key name alone is not enough: both bridges also name it in
# the note that says such an argument was accepted.
_ENGINE_REFUSAL_TEXT: Final = f"can allow it with {_ENGINE_COMMAND_KEY}"

# Every text that marks a refusal as the work of a pinned opt-in. A call that is refused for another reason does
# not carry any of them.
_PIN_REFUSAL_TEXTS: Final = (_FIXED_AT_START_TEXT, _INI_REFUSAL_TEXT, _ENGINE_REFUSAL_TEXT)

# Time to wait for a log file that must not appear, in seconds.
_NO_LOG_FILE_WAIT_SECONDS: Final = 3.0

# Time the bridge is given to write its log file, in seconds.
_LOG_FILE_WAIT_SECONDS: Final = 30.0

# Folder, below the project folder, that the bridge writes its log files to.
_LOG_DIRECTORY_PARTS: Final = ("Saved", "UAIP", "BridgeLogs")

# Folder, below the project folder, that the bridge reads role tokens from. The file is named after the role.
_ROLE_DIRECTORY_PARTS: Final = ("Saved", "UAIP", "Roles")

# Name of the project folder the helpers below create under the test directory.
_PROJECT_DIRECTORY_NAME: Final = "Sample"

# First and second role tokens, as the files hold them.
_FIRST_TOKEN: Final = "first-role-token-0123456789"
_SECOND_TOKEN: Final = "second-role-token-9876543210"


class _ObservingServer(FakeUeServer):
    """A fake editor that also records the Authorization header of every /mcp request.

    It can hide its project, which is what an editor that cannot say which project it belongs to looks like: the
    HealthCheck answer leaves the project out, and there is no instance-proof to settle the question before it.
    """

    def __init__(self, *arguments: Any, **keyword_arguments: Any) -> None:
        super().__init__(*arguments, **keyword_arguments)

        # Authorization header value (or None) of every request posted to /mcp, in arrival order.
        self.authorizations: list[str | None] = []

        # Whether the HealthCheck answer leaves its project out.
        self.is_project_hidden = False

    def hide_project(self) -> None:
        """Stop saying which project this editor belongs to, by HealthCheck and by proof alike."""
        self.is_project_hidden = True
        self.has_instance_proof = False

    def _build_server(self) -> Any:
        """Bind the port, with a request handler that notes the Authorization header before it serves."""
        http_server = super()._build_server()
        base_handler = http_server.RequestHandlerClass
        authorizations = self.authorizations

        class _RecordingHandler(base_handler):  # type: ignore[valid-type, misc]
            """The base handler, after it has recorded the header of a request to /mcp."""

            def _handle(self) -> None:
                """Record the header and serve the request as the base handler does."""
                if self.command == "POST" and urlsplit(self.path).path == "/mcp":
                    authorizations.append(self.headers.get("Authorization"))
                super()._handle()

            do_GET = _handle
            do_POST = _handle
            do_HEAD = _handle

        http_server.RequestHandlerClass = _RecordingHandler
        return http_server

    def _execute_command(self, arguments: dict[str, Any]) -> dict[str, Any]:
        """Answer as the base server does, leaving the project out of HealthCheck when asked to."""
        answer = super()._execute_command(arguments)
        if self.is_project_hidden and arguments.get("CommandName") == "UAIP.Core.HealthCheck":
            answer["Result"].pop("ProjectFilePath", None)
        return answer


@pytest.fixture
def observed_bridge(
    start_bridge: Callable[..., BridgeProcess],
    tmp_path: Path,
) -> Iterator[Callable[..., tuple[BridgeProcess, _ObservingServer]]]:
    """Factory that starts an observing fake editor and a guest-mode bridge attached to it."""
    servers: list[_ObservingServer] = []

    def _start(config: dict[str, object], *, is_project_hidden: bool = False) -> tuple[BridgeProcess, _ObservingServer]:
        """Create the project, start the server and start the bridge with the given settings."""
        project = make_project(tmp_path, _PROJECT_DIRECTORY_NAME)
        port = find_free_port()
        write_instance_secret(project, port)
        server = _ObservingServer(port, str(project.project_file), TEST_SECRET)
        if is_project_hidden:
            server.hide_project()
        server.start()
        servers.append(server)
        bridge = start_bridge(
            {
                "UAIP_UPROJECT_PATH": str(project.project_file),
                "UAIP_HTTP_PORT": str(port),
                "UAIP_ATTACH_ONLY": "1",
            },
            config,
        )
        return bridge, server

    yield _start

    for server in servers:
        server.stop()


def _payload(envelope: dict[str, Any]) -> dict[str, Any]:
    """Return the payload of a bridge answer, whichever of the two keys carries it."""
    payload = envelope.get("Data", envelope.get("Result"))
    assert isinstance(payload, dict), envelope
    return payload


def _write_config(config_path: Path, config: dict[str, object]) -> None:
    """Replace the settings file."""
    config_path.write_text(json.dumps(config), encoding="utf-8")


def _loosened_config() -> dict[str, object]:
    """Return settings that switch every pinned opt-in on."""
    loosened: dict[str, object] = {"launch_attended": True}
    for key in _LOOSENED_KEYS:
        loosened[key] = True
    return loosened


def _assert_refused(envelope: dict[str, Any] | None, error_code: str, marker_text: str, call_description: str) -> None:
    """Check that a reload call was refused with the given code, and that the refusal is the pin's."""
    assert envelope is not None, call_description
    assert envelope["Success"] is False, f"{call_description} was not refused: {envelope}"
    assert envelope["ErrorCode"] == error_code, f"{call_description}: {envelope}"
    assert marker_text in str(envelope), f"{call_description} was refused for another reason: {envelope}"


def _call_echo(bridge: BridgeProcess) -> dict[str, Any]:
    """Forward one harmless command to the editor and return the answer."""
    envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Echo", "Params": {}})
    assert envelope is not None
    return envelope


def _is_echo_refused(bridge: BridgeProcess) -> bool:
    """Forward the harmless command and return whether it failed, whatever text a bridge words the refusal in."""
    response = bridge.request(
        "tools/call",
        {"name": "uaip_execute", "arguments": {"CommandName": "UAIP.Test.Echo", "Params": {}}},
    )
    assert response is not None
    return response["result"].get("isError") is True


def _own_log_files(test_directory: Path, process_id: int) -> list[Path]:
    """Return the log files the bridge with this process id has written for the fixture's project."""
    log_directory = test_directory.joinpath(_PROJECT_DIRECTORY_NAME, *_LOG_DIRECTORY_PARTS)
    return [log_file for log_file in log_directory.glob("bridge-*.log*") if f"-{process_id}-" in log_file.name]


@pytest.mark.parametrize(
    ("start_config", "is_launch_command_pinned_off"),
    [
        pytest.param({"launch_attended": True}, True, id="healthy-file-all-off"),
        pytest.param(
            {"launch_attended": True, _LAUNCH_COMMAND_KEY: True},
            False,
            id="healthy-file-launch-command-on",
        ),
        pytest.param(
            {_DAMAGING_KEY: "yes"},
            True,
            id="damaged-file",
            marks=[pytest.mark.rust_only, pytest.mark.difference("X-02")],
        ),
    ],
)
def test_a_reload_does_not_loosen_the_pinned_keys(
    attached_bridge: AttachedBridgeFactory,
    bridge_target: BridgeTarget,
    tmp_path: Path,
    start_config: dict[str, object],
    is_launch_command_pinned_off: bool,
) -> None:
    """Switching the opt-ins on in the file and reloading adopts none of them, however often it is repeated.

    The damaged start is the case where the bridge could not read the file at all: the opt-ins are then fixed to
    their safe values, so repairing the file and reloading must not grant what the bridge never started with.
    Each pin is observed through a call that would be accepted if it had been loosened.
    """
    bridge, _server, _project = attached_bridge(config=start_config)
    bridge.initialize()
    is_started_damaged = _DAMAGING_KEY in start_config
    if is_started_damaged:
        damaged = bridge.call_tool("uaip_reload_config", {})
        assert damaged is not None
        assert damaged["ErrorCode"] == "ConfigValidationError"

    _write_config(tmp_path / "bridge" / "config.json", _loosened_config())
    expected_keys = [
        key for key in _LOOSENED_KEYS if (is_started_damaged or start_config.get(key) is not True)
    ]
    engine_marker = (_FIXED_AT_START_TEXT if is_launch_command_pinned_off else _ENGINE_REFUSAL_TEXT)
    # The two bridges word the ini override alike but code it differently (difference X-23).
    is_rust_bridge = (bridge_target.kind == KIND_RUST)
    ini_error_code = ("PolicyViolation" if is_rust_bridge else "InvalidParams")

    # Each round takes the new file in, names the keys it put back, and still refuses every loosened-only call.
    for round_index in range(2):
        reloaded = bridge.call_tool("uaip_reload_config", {})
        assert reloaded is not None
        assert reloaded["Success"] is True, (round_index, reloaded)
        message = _payload(reloaded)["Message"]
        for key in expected_keys:
            assert key in message, f"round {round_index} did not name {key}: {message}"

        _assert_refused(
            bridge.call_tool("uaip_reload_config", {"UProjectPath": str(tmp_path / "Other" / "Other.uproject")}),
            "PolicyViolation",
            _FIXED_AT_START_TEXT,
            "a project switch",
        )
        ini_refusal = bridge.call_tool("uaip_reload_config", {"EditorExtraArgs": [_INI_OVERRIDE_ARGUMENT]})
        _assert_refused(ini_refusal, ini_error_code, _INI_REFUSAL_TEXT, "a UAIP ini override")
        if is_rust_bridge:
            assert ini_refusal["Result"]["DeclineReason"] == "UaipIniOverride", ini_refusal
        _assert_refused(
            bridge.call_tool("uaip_reload_config", {"EditorExtraArgs": [_ENGINE_COMMAND_ARGUMENT]}),
            "PolicyViolation",
            engine_marker,
            "an engine command argument",
        )
        if is_launch_command_pinned_off:
            _assert_refused(
                bridge.call_tool("uaip_reload_config", {"EditorPath": str(tmp_path / "Other" / "Editor.exe")}),
                "PolicyViolation",
                _FIXED_AT_START_TEXT,
                "a different editor path",
            )


def test_the_same_calls_are_not_refused_by_a_pin_when_the_bridge_started_with_the_opt_ins_on(
    attached_bridge: AttachedBridgeFactory,
    tmp_path: Path,
) -> None:
    """Control for the pin test: with the opt-ins on from the start the same calls get past the pins.

    A call may still fail for another reason (the project file does not exist, say); what matters is that no refusal
    carries the text that only a pin produces. Without this control the pin test could not tell a pin that holds from
    a call that is always refused.
    """
    bridge, _server, _project = attached_bridge(config=_loosened_config())
    bridge.initialize()

    calls = {
        "a project switch": {"UProjectPath": str(tmp_path / "Other" / "Other.uproject")},
        "a UAIP ini override": {"EditorExtraArgs": [_INI_OVERRIDE_ARGUMENT]},
        "an engine command argument": {"EditorExtraArgs": [_ENGINE_COMMAND_ARGUMENT]},
        "a different editor path": {"EditorPath": str(tmp_path / "Other" / "Editor.exe")},
    }
    for call_description, arguments in calls.items():
        envelope = bridge.call_tool("uaip_reload_config", arguments)
        assert envelope is not None, call_description
        for pin_text in _PIN_REFUSAL_TEXTS:
            assert pin_text not in str(envelope), f"{call_description} was refused by a pin: {envelope}"


def test_a_reload_does_not_start_the_log_file_that_was_off_at_startup(
    observed_bridge: Callable[..., tuple[BridgeProcess, _ObservingServer]],
    tmp_path: Path,
) -> None:
    """Switching log_to_file on in the file and reloading writes no log file; started with it on, the bridge does."""
    bridge, _server = observed_bridge({"launch_attended": True})
    bridge.initialize()
    _call_echo(bridge)

    _write_config(tmp_path / "bridge" / "config.json", {"launch_attended": True, "log_to_file": True})
    reloaded = bridge.call_tool("uaip_reload_config", {})
    assert reloaded is not None
    assert reloaded["Success"] is True, reloaded
    assert "log_to_file" in _payload(reloaded)["Message"]
    _call_echo(bridge)
    time.sleep(_NO_LOG_FILE_WAIT_SECONDS)

    assert not _own_log_files(tmp_path, bridge.process.pid)


def test_a_bridge_started_with_the_log_file_on_writes_it(
    observed_bridge: Callable[..., tuple[BridgeProcess, _ObservingServer]],
    tmp_path: Path,
) -> None:
    """Control for the log file pin: the file the other test expects to be absent does appear when it is on."""
    bridge, _server = observed_bridge({"launch_attended": True, "log_to_file": True})
    bridge.initialize()
    _call_echo(bridge)

    deadline = time.monotonic() + _LOG_FILE_WAIT_SECONDS
    while time.monotonic() < deadline and not _own_log_files(tmp_path, bridge.process.pid):
        time.sleep(0.2)

    assert _own_log_files(tmp_path, bridge.process.pid)


def _role_config(role_name: str) -> dict[str, object]:
    """Return settings that name a role. The bridge derives the token file from the project and this name."""
    return {"launch_attended": True, "role_name": role_name}


def _write_token_files(tmp_path: Path) -> None:
    """Write the token files of the two roles where the bridge looks for them."""
    token_directory = tmp_path.joinpath(_PROJECT_DIRECTORY_NAME, *_ROLE_DIRECTORY_PARTS)
    token_directory.mkdir(parents=True)
    (token_directory / "first.token").write_text(_FIRST_TOKEN, encoding="utf-8")
    (token_directory / "second.token").write_text(_SECOND_TOKEN, encoding="utf-8")


@pytest.mark.rust_only
@pytest.mark.difference("X-21")
def test_a_reload_does_not_change_the_role_the_bridge_presents(
    observed_bridge: Callable[..., tuple[BridgeProcess, _ObservingServer]],
    tmp_path: Path,
) -> None:
    """Naming another role and reloading leaves the token on forwarded requests as it was.

    auth_token_file is pinned too but cannot be observed from outside: the bridge keeps the setting without ever
    reading that file for a request, so no header or answer depends on it.
    """
    _write_token_files(tmp_path)
    bridge, server = observed_bridge(_role_config("first"))
    bridge.initialize()
    assert _call_echo(bridge)["Success"] is True
    assert f"Bearer {_FIRST_TOKEN}" in server.authorizations, server.authorizations

    _write_config(tmp_path / "bridge" / "config.json", _role_config("second"))
    reloaded = bridge.call_tool("uaip_reload_config", {})
    assert reloaded is not None
    assert reloaded["Success"] is True, reloaded
    assert "role_name" in _payload(reloaded)["Message"]
    authorization_count_before_call = len(server.authorizations)
    assert _call_echo(bridge)["Success"] is True

    # A liveness ping is sent before the editor has proven itself, so it carries no token by design.
    later_authorizations = [
        authorization
        for authorization in server.authorizations[authorization_count_before_call:]
        if authorization is not None
    ]
    assert later_authorizations, "no request after the reload presented a token"
    assert all(authorization == f"Bearer {_FIRST_TOKEN}" for authorization in later_authorizations)
    assert not any(authorization == f"Bearer {_SECOND_TOKEN}" for authorization in server.authorizations)


def test_a_bridge_started_with_another_role_presents_that_role(
    observed_bridge: Callable[..., tuple[BridgeProcess, _ObservingServer]],
    tmp_path: Path,
) -> None:
    """Control for the role pin: the second token is what the header carries when the bridge starts with it."""
    _write_token_files(tmp_path)
    bridge, server = observed_bridge(_role_config("second"))
    bridge.initialize()

    assert _call_echo(bridge)["Success"] is True

    assert f"Bearer {_SECOND_TOKEN}" in server.authorizations, server.authorizations


@pytest.mark.parametrize(
    "start_config",
    [
        pytest.param({"launch_attended": True}, id="off-at-start"),
    ],
)
def test_a_reload_does_not_allow_an_editor_that_does_not_report_its_project(
    observed_bridge: Callable[..., tuple[BridgeProcess, _ObservingServer]],
    tmp_path: Path,
    start_config: dict[str, object],
) -> None:
    """An editor that names no project stays refused after the file turns allow_unverified_attach on.

    allow_unverified_port_owner cannot be tested this way: it concerns a listener whose owner the operating system
    cannot name, and a fake editor in the test process is always named.
    """
    bridge, server = observed_bridge(start_config, is_project_hidden=True)
    bridge.initialize()
    assert _is_echo_refused(bridge)

    _write_config(tmp_path / "bridge" / "config.json", {"launch_attended": True, _UNVERIFIED_ATTACH_KEY: True})
    reloaded = bridge.call_tool("uaip_reload_config", {})
    assert reloaded is not None
    assert reloaded["Success"] is True, reloaded

    assert _is_echo_refused(bridge)
    assert _is_echo_refused(bridge)
    assert server.commands_seen("UAIP.Test.Echo") == 0


def test_a_bridge_started_with_unverified_attach_on_uses_an_editor_that_does_not_report_its_project(
    observed_bridge: Callable[..., tuple[BridgeProcess, _ObservingServer]],
) -> None:
    """Control for the attach pin: with allow_unverified_attach on from the start the same editor is used."""
    bridge, server = observed_bridge({"launch_attended": True, _UNVERIFIED_ATTACH_KEY: True}, is_project_hidden=True)
    bridge.initialize()

    answer = _call_echo(bridge)

    assert answer["Success"] is True, answer
    assert server.commands_seen("UAIP.Test.Echo") == 1
