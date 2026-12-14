# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Records what a bridge actually did, so that the Python bridge's behavior becomes the baseline to compare against."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any


class ObservationRecorder:
    """Writes one JSON file per observation under <directory>/<bridge kind>/.

    When no directory was requested (--record-observations), recording is a no-op, so the tests behave the same.
    """

    def __init__(self, directory: Path | None, bridge_kind: str) -> None:
        # Directory observations are written to; None disables recording.
        self._directory = directory

        # Bridge kind used as the sub-directory name.
        self._bridge_kind = bridge_kind

    def record(self, name: str, value: Any) -> None:
        """Write value as JSON under the given observation name."""
        if self._directory is None:
            return
        target_directory = self._directory / self._bridge_kind
        target_directory.mkdir(parents=True, exist_ok=True)
        (target_directory / f"{name}.json").write_text(
            json.dumps(value, indent=2, sort_keys=True, ensure_ascii=False) + "\n",
            encoding="utf-8",
        )
