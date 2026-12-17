# Copyright 2026 Naotsun. Licensed under the MIT License.

"""The uaip_read_guide tool: where the plugin's guides are found and which names are refused.

The tool is new in the Rust bridge, so every test is rust_only and names the registered difference it stands for
(harness/known_differences.py). The plugin is looked up on every call, so the tests write the plugin files after the
bridge has started.
"""

from __future__ import annotations

import json
import os
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

import pytest

from harness.bridge_process import BridgeProcess
from harness.fake_ue_server import FakeUeServer
from harness.project_fixture import ProjectFixture

AttachedBridgeFactory = Callable[..., tuple[BridgeProcess, FakeUeServer, Any]]

# Name of the descriptor file that marks a plugin directory.
_PLUGIN_DESCRIPTOR_NAME: Final = "UnrealAIIntegrationPlatform.uplugin"

# Plugin version the descriptors carry; it differs from the bridge's on purpose and is not a mismatch.
_PLUGIN_VERSION: Final = "9.0.0"

# Name of the guide the tests write.
_GUIDE_NAME: Final = "overview"

# Content of the guide in the layer that must win.
_WINNING_CONTENT: Final = "winning guide"

# Names that must never reach the file system.
_REFUSED_NAMES: Final[tuple[str, ...]] = (
    "../Secret",
    "..\\Secret",
    "index.md",
    "C:\\x",
    "Index",
    "a/b",
)


def _write_plugin_without_guides(plugin_directory: Path, version: str) -> None:
    """Write a plugin directory that holds a descriptor of the given version and no Guides directory."""
    plugin_directory.mkdir(parents=True, exist_ok=True)
    (plugin_directory / _PLUGIN_DESCRIPTOR_NAME).write_text(
        json.dumps({"FileVersion": 3, "VersionName": version}),
        encoding="utf-8",
    )


def _write_plugin(plugin_directory: Path, content: str) -> None:
    """Write a plugin directory that holds the guide used by the tests."""
    guides_directory = plugin_directory / "Guides"
    guides_directory.mkdir(parents=True, exist_ok=True)
    (plugin_directory / _PLUGIN_DESCRIPTOR_NAME).write_text(
        json.dumps({"FileVersion": 3, "VersionName": _PLUGIN_VERSION}),
        encoding="utf-8",
    )
    (guides_directory / f"{_GUIDE_NAME}.md").write_text(content, encoding="utf-8")


def _read_guide(bridge: BridgeProcess, arguments: dict[str, Any]) -> dict[str, Any]:
    """Call uaip_read_guide and return the envelope the bridge put in the text content."""
    response = bridge.request("tools/call", {"name": "uaip_read_guide", "arguments": arguments})
    assert response is not None
    return json.loads(response["result"]["content"][0]["text"])


def _add_plugin_directory(project: ProjectFixture, directory: Path) -> None:
    """Make the project list a directory in AdditionalPluginDirectories."""
    project.project_file.write_text(
        json.dumps({"FileVersion": 3, "AdditionalPluginDirectories": [str(directory)]}),
        encoding="utf-8",
    )


@pytest.mark.rust_only
@pytest.mark.difference("X-11")
def test_the_guide_is_found_in_layer_order(attached_bridge: AttachedBridgeFactory, tmp_path: Path) -> None:
    """A plugin under the project's Plugins directory wins over one in an additional plugin directory."""
    bridge, _server, project = attached_bridge()
    bridge.initialize()
    project_plugin = project.directory / "Plugins" / "Uaip"
    additional_directory = tmp_path / "Additional"
    _write_plugin(project_plugin, _WINNING_CONTENT)
    _write_plugin(additional_directory / "Uaip", "losing guide")
    _add_plugin_directory(project, additional_directory)

    envelope = _read_guide(bridge, {"Name": _GUIDE_NAME})

    assert envelope["Success"] is True
    assert envelope["Result"]["Content"] == _WINNING_CONTENT
    assert os.path.samefile(envelope["Result"]["Source"]["PluginDirectory"], project_plugin)


@pytest.mark.rust_only
@pytest.mark.difference("X-11")
def test_a_plugin_under_an_excluded_directory_is_ignored(
    attached_bridge: AttachedBridgeFactory,
) -> None:
    """A copy of the plugin below Binaries is not a candidate, so the search finds nothing."""
    bridge, _server, project = attached_bridge()
    bridge.initialize()
    _write_plugin(project.directory / "Plugins" / "Binaries" / "Uaip", _WINNING_CONTENT)

    envelope = _read_guide(bridge, {"Name": _GUIDE_NAME})

    assert envelope["Success"] is False
    assert envelope["ErrorCode"] == "PreconditionFailed"


@pytest.mark.rust_only
@pytest.mark.difference("X-11")
def test_two_plugins_in_one_layer_list_the_other_as_a_candidate(
    attached_bridge: AttachedBridgeFactory,
) -> None:
    """The first plugin in path order is used and the other one is named in OtherCandidates."""
    bridge, _server, project = attached_bridge()
    bridge.initialize()
    first_plugin = project.directory / "Plugins" / "A" / "Uaip"
    second_plugin = project.directory / "Plugins" / "B" / "Uaip"
    _write_plugin(first_plugin, _WINNING_CONTENT)
    _write_plugin(second_plugin, "other guide")

    envelope = _read_guide(bridge, {"Name": _GUIDE_NAME})

    assert envelope["Success"] is True
    assert os.path.samefile(envelope["Result"]["Source"]["PluginDirectory"], first_plugin)
    assert len(envelope["Result"]["Source"]["OtherCandidates"]) == 1


@pytest.mark.rust_only
@pytest.mark.difference("X-11")
def test_a_traversing_guide_name_is_refused(attached_bridge: AttachedBridgeFactory) -> None:
    """A name that could leave the Guides directory is refused as InvalidParams and reads no file."""
    bridge, _server, project = attached_bridge()
    bridge.initialize()
    _write_plugin(project.directory / "Plugins" / "Uaip", _WINNING_CONTENT)
    (project.directory / "Plugins" / "Secret.md").write_text("secret text", encoding="utf-8")

    for refused_name in _REFUSED_NAMES:
        envelope = _read_guide(bridge, {"Name": refused_name})

        assert envelope["Success"] is False, refused_name
        assert envelope["ErrorCode"] == "InvalidParams", refused_name
        assert "secret text" not in json.dumps(envelope), refused_name


@pytest.mark.rust_only
@pytest.mark.difference("X-11")
def test_an_unknown_guide_name_is_refused(attached_bridge: AttachedBridgeFactory) -> None:
    """A well-formed name with no guide behind it is InvalidParams, and listing still works."""
    bridge, _server, project = attached_bridge()
    bridge.initialize()
    _write_plugin(project.directory / "Plugins" / "Uaip", _WINNING_CONTENT)

    unknown = _read_guide(bridge, {"Name": "no-such-guide"})
    listing = _read_guide(bridge, {})

    assert unknown["Success"] is False
    assert unknown["ErrorCode"] == "InvalidParams"
    assert listing["Success"] is True
    assert [guide["Name"] for guide in listing["Result"]["Guides"]] == [_GUIDE_NAME]


@pytest.mark.rust_only
@pytest.mark.difference("X-11")
@pytest.mark.parametrize("arguments", [{}, {"Name": "index"}])
def test_a_plugin_version_without_guides_says_to_go_on(
    attached_bridge: AttachedBridgeFactory,
    arguments: dict[str, Any],
) -> None:
    """UAIP 1.3.x ships no guides, so the answer is a success that says so and tells the caller to continue."""
    bridge, _server, project = attached_bridge()
    bridge.initialize()
    _write_plugin_without_guides(project.directory / "Plugins" / "Uaip", "1.3.1")

    envelope = _read_guide(bridge, arguments)

    assert envelope["Success"] is True, envelope
    assert envelope["Result"]["GuidesShipped"] is False
    assert "continue" in envelope["Result"]["Message"]


@pytest.mark.rust_only
@pytest.mark.difference("X-11")
def test_missing_guides_of_a_version_that_ships_them_are_a_failure(attached_bridge: AttachedBridgeFactory) -> None:
    """A 2.0.0 plugin without its Guides directory is damaged, and the answer does not hide it."""
    bridge, _server, project = attached_bridge()
    bridge.initialize()
    _write_plugin_without_guides(project.directory / "Plugins" / "Uaip", "2.0.0")

    envelope = _read_guide(bridge, {"Name": "index"})

    assert envelope["Success"] is False
    assert envelope["ErrorCode"] == "PreconditionFailed"
