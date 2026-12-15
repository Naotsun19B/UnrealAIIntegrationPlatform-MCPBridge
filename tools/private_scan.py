# Copyright 2026 Naotsun. Licensed under the MIT License.

"""
Shape-only scan for references that must not appear in a public repository.

This script only checks the *shape* of a leak (planning-document ids, a
private working directory name, absolute paths of a developer machine, an
e-mail address, a bare credential value). The list of concrete private
identifiers is intentionally not stored here, because the list itself would
be a leak. A stricter, list-based scan is run elsewhere before publishing.

Usage:
    python tools/private_scan.py [FILE ...]

Without file arguments, every tracked file (or, outside a git work tree,
every file under the current directory) is scanned. Exit code 0 means no
findings, 1 means at least one finding, 2 means a usage or I/O error.
"""

import argparse
import re
import subprocess
import sys
from pathlib import Path
from typing import Final, NamedTuple

EXIT_OK: Final = 0
EXIT_FOUND: Final = 1
EXIT_ERROR: Final = 2

# Directory names that are never scanned.
_SKIPPED_DIRECTORY_NAMES: Final = frozenset({".git", "target", "__pycache__"})

# Upper bound for one reported excerpt, in characters.
_MAX_EXCERPT_CHARS: Final = 160

# Matches the value of an authentication keyword so a finding never prints it.
_AUTH_TOKEN_PATTERN: Final = re.compile(r"(?i)((?:bearer|authorization|token)\W{0,8})\b[0-9a-f]{32}\b")

# Patterns written so that their own source text does not match them
# (for example "[.]" instead of an escaped dot), which keeps this file clean
# under its own scan.
_PATTERNS: Final[dict[str, re.Pattern[str]]] = {
    "private_work_directory": re.compile(r"[.](?:ai-work|agents[/\\]{1,2}workflow\b)"),
    "decision_id": re.compile(r"\bD-\d{3}\b"),
    "backlog_id": re.compile(r"\bB-\d{3}\b"),
    "task_id": re.compile(r"\bT-\d{3}\b"),
    "decision_journal_id": re.compile(r"\bDEC-\d{3}\b"),
    "requirement_id": re.compile(r"\b(?:N?FR)-\d+\b"),
    "phase_label": re.compile(r"\bPhase [0-9]\b"),
    "dated_decision_record": re.compile(r"\b\d{4}-\d{2}-\d{2}-(?:[A-Z]\w+|[a-z0-9]+(?:-[a-z0-9]+)*)[.]md\b"),
    "windows_user_home_path": re.compile(r"\b[A-Za-z]:[/\\]{1,2}Users[/\\]{1,2}[^/\\\s\"'<>]+"),
    "unix_user_home_path": re.compile(r"(?:^|[\s\"'=(])/(?:home|Users)/[A-Za-z0-9_.-]+/"),
    "drive_absolute_path": re.compile(r"(?:^|[\s\"'=(])[A-Za-z]:[/\\]{1,2}(?:[A-Za-z0-9_. -]+[/\\])"),
    "email_address": re.compile(r"[A-Za-z0-9_.+-]+@(?:[A-Za-z0-9-]+[.])+[A-Za-z]{2,}"),
    "auth_token_value": _AUTH_TOKEN_PATTERN,
}

# E-mail address suffixes that are public by design and therefore not findings.
_ALLOWED_EMAIL_SUFFIXES: Final = ("@users.noreply.github.com", "@example.com", "@example.org")

# Path prefixes where a generic drive-letter path is test data (argument-parsing
# vectors and fixtures), not a leak. Only the drive-path pattern is relaxed.
_DRIVE_PATH_FIXTURE_PREFIXES: Final = ("contracts/", "conformance/", "test-support/")

# Invented locations used by the unit tests, doc comments, and config.json.example,
# written as the drive and the first directory. Anything that is not listed here is
# reported, so a real path of a developer machine cannot hide among the examples.
# Add an entry only for a location that exists on nobody's machine in particular.
_FICTIONAL_DRIVE_ROOTS: Final = frozenset({
    "c:/a", "c:/a b", "c:/deploy", "c:/else", "c:/first", "c:/game", "c:/my logs", "c:/other",
    "c:/p", "c:/path", "c:/program files", "c:/project", "c:/projects", "c:/python", "c:/ue",
    "c:/ue2", "c:/work",
    "d:/a", "d:/a -x", "d:/a b", "d:/mine", "d:/my commandlet", "d:/my projects", "d:/p",
    "d:/proj", "d:/q",
})

# Characters that may precede a drive letter inside a match, and the separators after it.
_DRIVE_PATH_TRIM_CHARS: Final = " \t\"'=(/"


class Finding(NamedTuple):
    """One suspicious line in one file."""

    # File the finding was found in.
    path: str

    # One-based line number of the finding.
    line_number: int

    # Name of the pattern that matched.
    pattern_name: str

    # Shortened, credential-redacted excerpt of the matching line.
    excerpt: str


def _redact(line: str) -> str:
    """Return the line with authentication values masked and its length capped."""
    redacted_line = _AUTH_TOKEN_PATTERN.sub(r"\1<redacted>", line.strip())
    return redacted_line[:_MAX_EXCERPT_CHARS]


def _to_drive_root(matched_text: str) -> str:
    """Return a matched drive path as a lower-case 'c:/first directory' key."""
    with_single_separators = re.sub(r"[/\\]+", "/", matched_text)
    return with_single_separators.strip(_DRIVE_PATH_TRIM_CHARS).lower()


def _is_allowed(path: str, pattern_name: str, matched_text: str) -> bool:
    """Return whether a match is a public-by-design value or fixture data."""
    if pattern_name == "drive_absolute_path":
        return (
            path.startswith(_DRIVE_PATH_FIXTURE_PREFIXES)
            or _to_drive_root(matched_text) in _FICTIONAL_DRIVE_ROOTS
        )
    if pattern_name == "email_address":
        return matched_text.lower().endswith(_ALLOWED_EMAIL_SUFFIXES)
    return False


def scan_text(path: str, text: str) -> list[Finding]:
    """Scan the text of one file and return its findings."""
    findings: list[Finding] = []
    for line_index, line in enumerate(text.splitlines()):
        for pattern_name, pattern in _PATTERNS.items():
            for match in pattern.finditer(line):
                if _is_allowed(path, pattern_name, match.group(0)):
                    continue
                findings.append(
                    Finding(
                        path=path,
                        line_number=line_index + 1,
                        pattern_name=pattern_name,
                        excerpt=_redact(line),
                    ),
                )
                break
    return findings


def _list_tracked_files() -> list[Path] | None:
    """Return tracked and untracked-but-not-ignored files, or None outside git."""
    try:
        completed = subprocess.run(
            ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
            capture_output=True,
            check=True,
        )
    except (OSError, subprocess.CalledProcessError):
        return None
    decoded_output = completed.stdout.decode("utf-8", errors="replace")
    return [Path(name) for name in decoded_output.split("\0") if name]


def _walk_files() -> list[Path]:
    """Return every file under the current directory except skipped directories."""
    return [path for path in Path(".").rglob("*") if path.is_file()]


def _read_text(path: Path) -> str | None:
    """Return the file text, or None for a binary or unreadable file."""
    try:
        raw_bytes = path.read_bytes()
    except OSError:
        return None
    if b"\0" in raw_bytes:
        return None
    return raw_bytes.decode("utf-8", errors="replace")


def main(arguments_list: list[str]) -> int:
    """Run the scan and print findings; return the process exit code."""
    parser = argparse.ArgumentParser(description="Shape-only scan for private references.")
    parser.add_argument("files", nargs="*", help="files to scan (default: all tracked files)")
    parsed_arguments = parser.parse_args(arguments_list)

    if parsed_arguments.files:
        paths = [Path(name) for name in parsed_arguments.files]
    else:
        tracked_paths = _list_tracked_files()
        paths = (tracked_paths if tracked_paths is not None else _walk_files())

    findings: list[Finding] = []
    scanned_count = 0
    for path in paths:
        if (_SKIPPED_DIRECTORY_NAMES & set(path.parts)) or not path.is_file():
            continue

        text = _read_text(path)
        if text is None:
            continue

        scanned_count += 1
        findings.extend(scan_text(path.as_posix(), text))

    for finding in findings:
        print(f"{finding.path}:{finding.line_number}: [{finding.pattern_name}] {finding.excerpt}")
    print(f"private_scan: {scanned_count} files scanned, {len(findings)} findings")
    return (EXIT_FOUND if findings else EXIT_OK)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
