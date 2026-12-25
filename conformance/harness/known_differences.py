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
    "X-01": "JSON-RPC framing: a batch is one -32600 error with a null id, an unknown tool is -32602 and an "
            "unknown request method is -32601 (the Python SDK answers it with -32602).",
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
            "commands to run are listed in Result.SuggestedCommands.",
    "X-11": "uaip_read_guide and the initialize instructions exist only in the Rust bridge.",
    "X-12": "Artifact body cap of 10 MiB is enforced even without a Content-Length.",
    "X-13": "The installer is the executable's own install and repair commands; 1.x used Python and PowerShell "
            "installer scripts, so the Python bridge has no counterpart.",
    "X-14": "The Rust bridge launches the editor for a project path holding non-ASCII characters; the Python bridge "
            "refuses every path outside its ASCII allow list. Both refuse what the launch route would reinterpret.",
    "X-15": "A reload that meets a running call is TooManyRequests, and names an editor launch in progress in "
            "Result.DeclineReason; the Python bridge answers PreconditionFailed for both.",
    "X-16": "A console notification that ends the process runs the same cleanup as the end of stdin (exit code 0, "
            "no lock file left); the Python bridge is ended by the system without it.",
    "X-17": "Versions are ordered by Semantic Versioning: spellings only PEP 440 knows (a fourth number, a post release "
            "such as 1.3.0-1, a capital V, 2.0.0rc1) are refused. X.Y.Z, a v prefix and short forms agree in both.",
    "X-18": "A forwarded call refused for a version the editor or the bridge does not support: the Rust bridge answers "
            "PreconditionFailed in the response envelope, with Result.DeclineReason (UaipVersionUnsupported or "
            "BridgeVersionUnsupported) and a RecommendedAction, on every call; the Python bridge answers a bare tool "
            "error, and from the second call on it repeats a cached text that does not carry the first one's wording.",
    "X-19": "UAIP_BRIDGE_SKIP_VERSION_CHECK is on for 1 and true only; yes is not understood in the Rust bridge, "
            "which keeps checking, reports the variable in Result.IgnoredSettings and reports an active skip as "
            "Result.VersionCheckSkipped. The Python bridge also takes yes and reports neither key.",
    "X-20": "The Rust bridge never reads HTTP_PROXY, HTTPS_PROXY, ALL_PROXY or NO_PROXY and always dials the editor "
            "directly; the Python bridge's HTTP client honours them, so a proxy named there receives its requests.",
    "X-21": "role_name, role_token_file and auth_token_file are fixed when the Rust bridge starts, so a reload keeps "
            "the role it presents; the Python bridge derives them again on every reload.",
    "X-23": "An EditorExtraArgs element or a UProjectPath a reload refuses by a screening rule is PolicyViolation "
            "with the rule's category in Result.DeclineReason; the Python bridge gives no DeclineReason, and answers "
            "InvalidParams for the rules every launch applies (SafetyPolicy flags, -uaip- flags, UAIP ini overrides, "
            "the switches that replace the UAIP ini). A UProjectPath with a switch after whitespace names no "
            "category in either bridge.",
    "X-24": "A reload refused for the state of the editor or the bridge executable is NotAllowed (an editor the "
            "bridge did not launch, an unrecorded listener, an unverified replacement, a replaced executable) or, "
            "while the editor restarts itself, TooManyRequests; the Python bridge answers PreconditionFailed for the "
            "editor states, and PolicyViolation by default for its own replaced source files.",
    "X-25": "The restart status query ends at the first answer that asking again cannot change (also InvalidParams, "
            "Unauthenticated, AbilityUnavailable, UnsupportedOperation, NotAllowed, Conflict, InternalError); the "
            "Python bridge ends only on PolicyViolation, CapabilityNotAvailable and CommandNotFound and keeps asking "
            "on the others.",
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
