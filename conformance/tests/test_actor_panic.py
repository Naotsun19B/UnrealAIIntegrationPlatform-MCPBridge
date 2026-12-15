# Copyright 2026 Naotsun. Licensed under the MIT License.

"""What the Rust bridge does after its lifecycle actor panics while it handles one message.

The Python bridge has no way to make that happen, so every test here is rust_only and needs the executable built
with the panic-injection feature (see conftest.py). A normal build contains no trace of the entry: it never reads
the variable that arms the panic.
"""

from __future__ import annotations

from collections.abc import Callable
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess
from harness.fake_ue_server import FakeUeServer

pytestmark = [pytest.mark.rust_only, pytest.mark.difference("X-04")]

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]

# Command the fake editor answers when it is reached.
_ECHO_COMMAND: Final = "UAIP.Test.Echo"

# Text of the internal error the lifecycle gives to a request it cannot handle.
_INTERNAL_ERROR_TEXT: Final = "The editor lifecycle could not handle the request."

# Time the bridge gets to end after stdin closed, in seconds.
_EXIT_TIMEOUT_SECONDS: Final = 30.0

# Time a call that is answered at once gets, in seconds.
_CALL_TIMEOUT_SECONDS: Final = 60.0


def _call_echo(bridge: BridgeProcess) -> dict[str, Any] | None:
    """Ask the bridge to forward one command to the editor and return the envelope."""
    return bridge.call_tool(
        "uaip_execute",
        {"CommandName": _ECHO_COMMAND, "Params": {}},
        timeout_seconds=_CALL_TIMEOUT_SECONDS,
    )


def test_requests_after_a_panic_are_internal_errors(attached_bridge: AttachedBridgeFactory) -> None:
    """Once the actor has panicked, every request fails as an internal error and none reaches the editor."""
    bridge, server, _project = attached_bridge(is_panic_injection=True)
    bridge.initialize()

    first_envelope = _call_echo(bridge)
    second_envelope = _call_echo(bridge)

    for envelope in (first_envelope, second_envelope):
        assert envelope is not None
        assert envelope["Success"] is False
        assert envelope["ErrorCode"] == "InternalError"
        assert envelope["ErrorMessage"] == _INTERNAL_ERROR_TEXT
        assert envelope["RecommendedAction"].startswith("CHECK BRIDGE LOG: ")
    assert server.commands_seen(_ECHO_COMMAND) == 0, "a request reached the editor after the actor panicked"


def test_the_bridge_still_ends_after_a_panic(attached_bridge: AttachedBridgeFactory) -> None:
    """A faulted lifecycle still runs the exit path: stdin closing ends the bridge, and an attached editor is left alone."""
    bridge, server, _project = attached_bridge(is_panic_injection=True)
    bridge.initialize()
    assert _call_echo(bridge) is not None

    bridge.close_stdin()
    exit_code = bridge.wait_exit(_EXIT_TIMEOUT_SECONDS)

    assert exit_code is not None, "the bridge kept running after stdin closed"
    assert "CRITICAL uaip.panic: A panic at " in bridge.stderr_text, "the panic must go through the bridge's own log"
    assert "RUST_BACKTRACE" not in bridge.stderr_text, "the default panic output is not masked"
    # The editor was attached, not launched by the bridge, so the exit path must not have touched it.
    assert server.commands_seen(_ECHO_COMMAND) == 0
