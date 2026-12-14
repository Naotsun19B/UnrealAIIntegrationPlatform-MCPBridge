# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Regenerate the fixed samples of what the Python bridge writes to disk.

The samples are produced by calling the Python bridge's own code, then normalised so that nothing
machine specific (temporary directories, process ids, times) remains. The Rust bridge is compared
against these files byte for byte after the same normalisation.

Usage:
    python generate_baseline.py --python-bridge-directory <directory of thin_proxy.py>
"""

from __future__ import annotations

import argparse
import json
import logging
import os
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import Any, Final

# Where the samples are written by default: the directory this script is in.
_DEFAULT_OUTPUT_DIRECTORY: Final[Path] = Path(__file__).resolve().parent

# Placeholder project files. They never exist on disk; only their text is recorded. The second one has
# non-ASCII characters, and the third a character outside the Basic Multilingual Plane, which JSON writes
# as a surrogate pair.
_PROJECT_PATHS: Final[dict[str, str]] = {
    "ascii": "C:\\Projects\\Sample\\Sample.uproject",
    "non_ascii": "C:\\Projects\\\u30b5\u30f3\u30d7\u30eb \u30d7\u30ed\u30b8\u30a7\u30af\u30c8\\Sample.uproject",
    "surrogate_pair": "C:\\Projects\\Emoji \U0001f600\\Sample.uproject",
}

# Directory name used for the log sample; it has non-ASCII and non-BMP characters.
_LOG_PROJECT_DIRECTORY_NAME: Final[str] = "\u30b5\u30f3\u30d7\u30eb \U0001f600"

# Values that replace the ones that change from run to run.
_FIXED_BRIDGE_PID: Final[int] = 4242
_FIXED_CREATED_AT: Final[str] = "2026-01-01T00:00:00Z"
_FIXED_EDITOR_PID: Final[int] = 5252
_FIXED_EDITOR_CREATION_TIME: Final[int] = 133000000000000000
_FIXED_EDITOR_IMAGE_NAME: Final[str] = "UnrealEditor.exe"
_FIXED_HTTP_PORT: Final[int] = 8765

# Length of the local time stamp (with milliseconds) at the start of each log line.
_LOG_TIMESTAMP_LENGTH: Final[int] = 23


def _write_text(path: Path, text: str) -> None:
    """Write text as UTF-8 with LF line ends, whatever the platform."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)


def _lock_samples(lifecycle_module: Any, output_directory: Path) -> None:
    """Write the lock payload the bridge builds for each placeholder project."""
    for label, project_path in _PROJECT_PATHS.items():
        manager = lifecycle_module.LifecycleManager.__new__(lifecycle_module.LifecycleManager)
        manager._config = SimpleNamespace(uproject_path=project_path, http_port=_FIXED_HTTP_PORT)
        lock_record = json.loads(manager._build_lock_payload())
        # Process id and time change on every run, so they are replaced with fixed values.
        lock_record["bridge_pid"] = _FIXED_BRIDGE_PID
        lock_record["created_at"] = _FIXED_CREATED_AT
        # The Python bridge writes the record with json.dumps defaults, so non-ASCII characters are escaped.
        _write_text(output_directory / "lock" / f"{label}.lock.json", json.dumps(lock_record))


def _survivor_samples(lifecycle_module: Any, output_directory: Path) -> None:
    """Write the survivor record file for each placeholder project, through the bridge's own writer."""
    editor_identity = lifecycle_module.ProcessIdentity(
        pid=_FIXED_EDITOR_PID,
        creation_time=_FIXED_EDITOR_CREATION_TIME,
        executable_name=_FIXED_EDITOR_IMAGE_NAME,
    )
    survivor_records = frozenset({lifecycle_module.SurvivorRecord(editor_identity, "LAUNCHED")})
    for label, project_path in _PROJECT_PATHS.items():
        payload = lifecycle_module._serialize_survivor_records(survivor_records, project_path)
        with tempfile.TemporaryDirectory() as temporary_directory:
            # Written and read back through the real replace-based writer so the bytes on disk are what is kept.
            record_path = Path(temporary_directory) / f"mcp_proxy.lock{lifecycle_module._SURVIVOR_FILE_SUFFIX}"
            lifecycle_module._replace_survivor_record_file(record_path, payload)
            written_text = record_path.read_bytes().decode("utf-8")
        _write_text(output_directory / "survivors" / f"{label}.survivors.json", written_text)


def _shape_of(file_name: str) -> str:
    """Replace the variable parts of a log file name with their kinds."""
    name_parts = file_name.removesuffix(".log").split("-")
    return f"{name_parts[0]}-<date>-<time>-<pid>-<{len(name_parts[4])} hex>.log"


def _log_samples(log_module: Any, output_directory: Path) -> None:
    """Write the log file the bridge opens for a project in a non-ASCII directory, normalised."""
    with tempfile.TemporaryDirectory() as temporary_directory:
        project_file = Path(temporary_directory) / _LOG_PROJECT_DIRECTORY_NAME / "Sample.uproject"
        project_file.parent.mkdir(parents=True)
        log_path = log_module.open_bridge_log_file(str(project_file), "1.3.0", _FIXED_HTTP_PORT, False)
        assert log_path is not None
        logging.getLogger("conformance.baseline").warning(
            "Sample warning with non-ASCII text: %s",
            "\u30c6\u30b9\u30c8",
        )
        log_module.close_bridge_log_file()
        raw_text = log_path.read_text(encoding="utf-8")
        log_directory_name = log_path.parent.relative_to(Path(temporary_directory)).as_posix()
        log_file_name = log_path.name
        temporary_text = str(Path(temporary_directory))

    normalised_lines: list[str] = []
    for line in raw_text.splitlines():
        normalised_line = "<TIMESTAMP>" + line[_LOG_TIMESTAMP_LENGTH:]
        normalised_line = normalised_line.replace(temporary_text, "<TEMP>")
        normalised_line = normalised_line.replace(f"pid={os.getpid()}", "pid=<PID>")
        normalised_lines.append(normalised_line)
    _write_text(output_directory / "log" / "bridge.log.txt", "\n".join(normalised_lines) + "\n")

    # The location and file-name pattern are part of the contract, so they are kept.
    layout = {
        "RelativeDirectory": log_directory_name.replace(_LOG_PROJECT_DIRECTORY_NAME, "<ProjectDirectory>"),
        "FileNamePattern": "bridge-<yyyyMMdd>-<HHmmss>-<pid>-<8 hex>.log",
        "ObservedFileNameShape": _shape_of(log_file_name),
    }
    _write_text(output_directory / "log" / "layout.json", json.dumps(layout, indent=2, ensure_ascii=False) + "\n")


def main() -> None:
    """Parse the arguments and regenerate every sample."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python-bridge-directory", required=True, type=Path)
    parser.add_argument("--output", type=Path, default=_DEFAULT_OUTPUT_DIRECTORY)
    arguments = parser.parse_args()

    # The bridge modules are imported here, after the directory is on the path, because it is an argument.
    sys.path.insert(0, str(arguments.python_bridge_directory.resolve()))
    import bridge_log_file
    import lifecycle_manager

    _lock_samples(lifecycle_manager, arguments.output)
    _survivor_samples(lifecycle_manager, arguments.output)
    _log_samples(bridge_log_file, arguments.output)


if __name__ == "__main__":
    main()
