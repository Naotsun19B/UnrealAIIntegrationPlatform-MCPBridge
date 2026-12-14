# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Comparison helpers for the differences between the Python bridge and the Rust bridge that are intended.

Both bridges are held to the same expectations except for the differences below. A test that compares a JSON
value with an expectation uses these helpers instead of comparing text, so that a difference that carries no
meaning does not fail the run:

- Key order of JSON objects: the Python bridge keeps the order it built, the Rust bridge may emit another one.
  JSON objects are unordered, so the comparison is by value.
- Compact output: the Rust bridge writes a response without the spaces after ':' and ','. The comparison parses
  both sides, so the spacing is not seen.
- Artifact body cap: the Rust bridge stops reading an artifact body at 10 MiB even when the editor sends no
  Content-Length, where the Python bridge downloads it whole. The artifact is skipped and the log carries the
  same "Skipping artifact <id>: size exceeds limit <bytes>." line the Python bridge writes for an announced
  oversize artifact, without the size, which is not known by then. Nothing in a response differs.

Differences that are NOT hidden here (they change meaning) are written as separate expectations marked with
``rust_only`` or ``python_only`` in the test itself.

Files written to disk (lock record, survivors file, log) are different: their bytes are a frozen format that
both bridges must read, so they are compared byte for byte with the samples under baseline/, never through
these helpers.

One expectation has no counterpart in the Python bridge at all: what happens after the lifecycle actor panics
(tests/test_actor_panic.py). The Python bridge has no entry that makes it panic, so those tests are ``rust_only``
and use the executable built with the panic-injection feature, selected by the harness (conftest.py).
"""

from __future__ import annotations

import json
from typing import Any, Final

# Every expectation that holds for one bridge only carries ``@pytest.mark.difference("<id>")``. The id must be a key
# of this table, and conftest.py refuses to collect a rust_only / python_only test without one, so no difference
# can exist without a source. The ids are local to this suite.
KNOWN_DIFFERENCES: Final[dict[str, str]] = {
    "X-01": "JSON-RPC framing: a batch is one -32600 error with a null id, an unknown tool is -32602.",
    "X-02": "Unusable settings: the Rust bridge still negotiates and refuses forwarded tools with a configuration "
            "error code; the Python bridge exits with code 2 before the handshake.",
    "X-03": "The tool list is exactly the eight tools of the contract, including uaip_read_guide.",
    "X-04": "The lifecycle actor panic path exists only in the Rust bridge (panic-injection build).",
    "X-05": "The response carries only Result (Data is removed in 2.0.0), and status reports the keys "
            "IgnoredSettings and VersionCheckSkipped.",
    "X-06": "ErrorCode of a failed forward: 401 is Unauthenticated, 403 is NotAllowed, a timeout is Timeout with "
            "Result.WorkAfterTimeout, a dropped connection after the send is ExecutionFailed and is not resent.",
    "X-07": "Artifacts are inlined into the response (InlinedArtifacts / InlineFailures); SVG is never inlined.",
    "X-08": "A caller-supplied SessionId is replaced whatever its letter case.",
    "X-09": "Bridge log files are masked case-insensitively and rotation never deletes the bridge's own file.",
    "X-10": "RestartEditor decline: Result.Remedy is removed, the remedy is appended to ErrorMessage and the "
            "commands to run are listed in SuggestedCommands.",
    "X-11": "uaip_read_guide and the initialize instructions exist only in the Rust bridge.",
    "X-12": "Artifact body cap of 10 MiB is enforced even without a Content-Length.",
    "X-13": "The installer is the executable's own install and repair commands; 1.x used Python and PowerShell "
            "installer scripts, so the Python bridge has no counterpart.",
}

# Name of the pytest marker that carries a difference id.
DIFFERENCE_MARKER: Final = "difference"


def parse_json_text(text: str) -> Any:
    """Parse a JSON text. The only place a text becomes a value, so every comparison goes through the parser."""
    return json.loads(text)


def canonical_json(value: Any) -> str:
    """Return a text of the value that does not depend on key order or spacing."""
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True)


def is_json_equivalent(actual: Any, expected: Any) -> bool:
    """Tell whether two JSON values are the same value.

    Strings are first parsed when they hold JSON text, so a compact text and a spaced text are equal.
    Object key order does not matter. Array order does.
    """
    actual_value = (parse_json_text(actual) if isinstance(actual, str) else actual)
    expected_value = (parse_json_text(expected) if isinstance(expected, str) else expected)
    return canonical_json(actual_value) == canonical_json(expected_value)


def assert_json_equivalent(actual: Any, expected: Any) -> None:
    """Assert that two JSON values (or JSON texts) are the same value, ignoring key order and spacing."""
    assert is_json_equivalent(actual, expected), (
        f"JSON values differ:\n  actual:   {canonical_json(actual)}\n  expected: {canonical_json(expected)}"
    )
