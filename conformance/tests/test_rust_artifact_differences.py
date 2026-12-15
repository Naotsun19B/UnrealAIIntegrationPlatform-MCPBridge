# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Expectations for artifact inlining and for a connection that is lost after the request was sent.

Every test is rust_only and names the registered difference it stands for (harness/known_differences.py).
"""

from __future__ import annotations

import base64
import json
from collections.abc import Callable
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess, parse_envelope
from harness.fake_ue_server import ARTIFACTS_COMMAND, DISCONNECT_COMMAND, FakeUeServer

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]

# Bytes of a body that is accepted for inlining.
_SMALL_BODY: Final[bytes] = b"\x89PNG\r\n\x1a\nfake image body"

# Largest body the bridge inlines: 10 MiB.
_INLINE_LIMIT_BYTES: Final = 10 * 1024 * 1024

# Settings that give the bridge a short command budget, in the order the bridge requires.
_SHORT_BUDGET_CONFIG: Final[dict[str, object]] = {
    "health_poll_interval_seconds": 1,
    "unresponsive_timeout_seconds": 2,
    "command_timeout_seconds": 4,
    "handshake_timeout_seconds": 3,
    "http_startup_timeout_seconds": 10,
}


def _call_artifacts_command(bridge: BridgeProcess) -> dict[str, Any]:
    """Call the test command that lists the registered artifacts and return the MCP result the bridge passed on.

    The inlining keys are added next to the result's content, outside the UAIP envelope, so the outer JSON is
    returned here.
    """
    response = bridge.request(
        "tools/call",
        {"name": "uaip_execute", "arguments": {"CommandName": ARTIFACTS_COMMAND, "Params": {}}},
    )
    assert response is not None
    return json.loads(response["result"]["content"][0]["text"])


def _inline_config() -> dict[str, object]:
    """Return a config that turns inlining on for images."""
    return {"inline_artifacts": {"image": True}}


@pytest.mark.rust_only
@pytest.mark.difference("X-07")
def test_inline_is_off_by_default(attached_bridge: AttachedBridgeFactory) -> None:
    """Without the setting nothing is inlined and no failure is reported either."""
    bridge, server, _project = attached_bridge()
    bridge.initialize()
    server.add_artifact("image/png", _SMALL_BODY)

    forwarded_result = _call_artifacts_command(bridge)

    assert "InlinedArtifacts" not in forwarded_result
    assert "InlineFailures" not in forwarded_result


@pytest.mark.rust_only
@pytest.mark.difference("X-07")
def test_an_image_is_inlined_when_enabled(attached_bridge: AttachedBridgeFactory) -> None:
    """With the setting an image is returned as base64 next to its entry."""
    bridge, server, _project = attached_bridge(config=_inline_config())
    bridge.initialize()
    artifact_id = server.add_artifact("image/png", _SMALL_BODY)

    forwarded_result = _call_artifacts_command(bridge)

    assert forwarded_result["InlinedArtifacts"] == [
        {
            "ArtifactId": artifact_id,
            "ContentType": "image/png",
            "DataBase64": base64.b64encode(_SMALL_BODY).decode("ascii"),
        },
    ]


@pytest.mark.rust_only
@pytest.mark.difference("X-07")
def test_an_svg_image_is_never_inlined(attached_bridge: AttachedBridgeFactory) -> None:
    """An SVG can carry script, so it is reported in InlineFailures even when images are inlined."""
    bridge, server, _project = attached_bridge(config=_inline_config())
    bridge.initialize()
    artifact_id = server.add_artifact("image/svg+xml", b"<svg xmlns='http://www.w3.org/2000/svg'/>")

    forwarded_result = _call_artifacts_command(bridge)

    assert "InlinedArtifacts" not in forwarded_result
    assert [failure["ArtifactId"] for failure in forwarded_result["InlineFailures"]] == [artifact_id]
    assert forwarded_result["InlineFailures"][0]["Reason"] == "ExcludedByPolicy"


@pytest.mark.rust_only
@pytest.mark.difference("X-12")
@pytest.mark.parametrize("has_content_length", [True, False])
def test_a_body_over_ten_mebibytes_is_refused_even_without_a_content_length(
    attached_bridge: AttachedBridgeFactory,
    has_content_length: bool,
) -> None:
    """The limit holds whether or not the editor announces the size; the artifact is reported as TooLarge."""
    bridge, server, _project = attached_bridge(config=_inline_config())
    bridge.initialize()
    artifact_id = server.add_artifact(
        "image/png",
        b"\x00" * (_INLINE_LIMIT_BYTES + 1),
        has_content_length=has_content_length,
    )

    forwarded_result = _call_artifacts_command(bridge)

    assert parse_envelope(json.dumps(forwarded_result))["Success"] is True
    assert "InlinedArtifacts" not in forwarded_result
    assert [failure["ArtifactId"] for failure in forwarded_result["InlineFailures"]] == [artifact_id]
    assert forwarded_result["InlineFailures"][0]["Reason"] == "TooLarge"


@pytest.mark.rust_only
@pytest.mark.difference("X-06")
def test_a_connection_lost_after_sending_is_not_resent(attached_bridge: AttachedBridgeFactory) -> None:
    """When the editor drops the connection after receiving a command, the call fails once and is not repeated."""
    bridge, server, _project = attached_bridge(config=_SHORT_BUDGET_CONFIG)
    bridge.initialize()

    response = bridge.request(
        "tools/call",
        {"name": "uaip_execute", "arguments": {"CommandName": DISCONNECT_COMMAND, "Params": {}}},
    )

    assert response is not None
    envelope = parse_envelope(response["result"]["content"][0]["text"])
    assert envelope["Success"] is False
    assert envelope["ErrorCode"] == "ExecutionFailed"
    assert server.commands_seen(DISCONNECT_COMMAND) == 1
    assert envelope.get("Result", {}).get("EditorRestarted", False) is False
