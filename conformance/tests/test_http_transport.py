# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Baseline: how the bridge talks HTTP to the editor (connection reuse, artifact requests, proof order)."""

from __future__ import annotations

from collections.abc import Callable
from typing import Any

from harness.bridge_process import BridgeProcess
from harness.fake_ue_server import FakeUeServer
from harness.observations import ObservationRecorder

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]


def test_connection_reuse_is_observed(
    attached_bridge: AttachedBridgeFactory,
    observe: ObservationRecorder,
) -> None:
    """Several commands in a row. The number of connections used against a keep-alive server is recorded."""
    bridge, server, _project = attached_bridge()
    bridge.initialize()

    for _ in range(3):
        envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Echo"})
        assert envelope is not None and envelope["Success"] is True

    seen = [request for request in server.requests if request["Path"] != "/__fake/stats"]
    observe.record(
        "connection_reuse",
        {
            "Connections": server.connection_count,
            "Requests": [[request["Method"], request["Path"], request["Connection"]] for request in seen],
        },
    )
    assert any(request["Path"] == "/mcp" for request in seen)


def test_first_request_is_the_identity_proof_is_observed(
    attached_bridge: AttachedBridgeFactory,
    observe: ObservationRecorder,
) -> None:
    """Record whether /uaip/instance-proof is asked before the first /mcp request."""
    bridge, server, _project = attached_bridge()
    bridge.initialize()

    bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Echo"})

    order = [request["Path"] for request in server.requests]
    observe.record("proof_before_mcp", {"RequestPaths": order})
    assert "/mcp" in order


def test_artifact_is_fetched_with_get_not_head(
    attached_bridge: AttachedBridgeFactory,
    observe: ObservationRecorder,
) -> None:
    """With inlining enabled, the artifact size is read from a streaming GET, never from a HEAD request."""
    bridge, server, _project = attached_bridge(config={"inline_artifacts": {"text": True}})
    bridge.initialize()

    envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Artifact"})

    artifact_requests = [
        [request["Method"], request["Connection"]]
        for request in server.requests
        if request["Path"].startswith("/uaip/artifacts/")
    ]
    observe.record("artifact_requests", {"Requests": artifact_requests, "Envelope": envelope})
    assert envelope is not None
    assert all(method != "HEAD" for method, _connection in artifact_requests)


def test_server_without_keep_alive_still_works(attached_bridge: AttachedBridgeFactory) -> None:
    """A server that closes every connection after one response does not break the bridge."""
    bridge, _server, _project = attached_bridge(is_keep_alive=False)
    bridge.initialize()

    for _ in range(2):
        envelope = bridge.call_tool("uaip_execute", {"CommandName": "UAIP.Test.Echo"})
        assert envelope is not None and envelope["Success"] is True
