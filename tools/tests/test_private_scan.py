# Copyright 2026 Naotsun. Licensed under the MIT License.

"""
Tests for the private information scan.

Every leaked value is assembled at run time, so this file stays clean under the scan
it tests.
"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import private_scan  # noqa: E402


def find_pattern_names(text: str, path: str = "src/sample.rs") -> list[str]:
    """Return the names of the patterns that the text triggers."""
    return [finding.pattern_name for finding in private_scan.scan_text(path, text)]


class PrivateScanTests(unittest.TestCase):
    """Detection of each kind of leak, and the values that are not leaks."""

    def test_planning_references_are_reported(self) -> None:
        """Document ids, phase labels, and the planning directory are all reported."""
        samples = {
            "decision_id": "D-" + "123",
            "backlog_id": "B-" + "123",
            "phase_label": "Phase " + "3",
            "private_work_directory": "." + "ai-work",
        }
        for pattern_name, text in samples.items():
            with self.subTest(pattern_name=pattern_name):
                self.assertEqual(find_pattern_names(f"// see {text} for details"), [pattern_name])

    def test_workflow_paths_are_reported(self) -> None:
        """Detect the workflow directory and dated decision records after renaming."""
        for separator in ("/", "\\", "\\\\"):
            path_text = separator.join((".agents", "workflow", "knowledge"))
            self.assertEqual(find_pattern_names(path_text), ["private_work_directory"])
        self.assertEqual(find_pattern_names("2026-09-25-" + "some-decision.md"), ["dated_decision_record"])

    def test_unlisted_drive_path_is_reported(self) -> None:
        """A path that is not an invented example is reported with either separator."""
        for separator in ("/", "\\", "\\\\"):
            path_text = separator.join(("F:", "Some Games", "Work", "a.uproject"))
            with self.subTest(separator=separator):
                self.assertEqual(find_pattern_names(f'"{path_text}"'), ["drive_absolute_path"])

    def test_invented_directory_on_another_drive_is_reported(self) -> None:
        """The drive letter is part of the allowed location."""
        path_text = "/".join(("F:", "Projects", "Sample", "a.uproject"))
        self.assertEqual(find_pattern_names(f'"{path_text}"'), ["drive_absolute_path"])

    def test_invented_drive_path_is_allowed(self) -> None:
        """The example locations are accepted with either separator and in any case."""
        for path_text in ("C:/UE/Editor.exe", "C:\\UE\\Editor.exe", "c:\\\\ue\\\\Editor.exe"):
            with self.subTest(path_text=path_text):
                self.assertEqual(find_pattern_names(f'"{path_text}"'), [])

    def test_user_home_path_is_reported(self) -> None:
        """A home directory is reported even where drive paths are fixture data."""
        path_text = "\\".join(("C:", "Users", "someone", "file.txt"))
        self.assertIn("windows_user_home_path", find_pattern_names(path_text, "conformance/sample.py"))

    def test_email_address_is_reported_and_package_version_is_not(self) -> None:
        """An address is reported, while 'package@version' is not an address."""
        self.assertEqual(find_pattern_names("someone" + "@" + "mail.invalid"), ["email_address"])
        self.assertEqual(find_pattern_names("cargo install cargo-about@0.9.3"), [])


if __name__ == "__main__":
    unittest.main()
