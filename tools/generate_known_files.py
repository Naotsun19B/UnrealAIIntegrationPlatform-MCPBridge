# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Build src/cli/known_files.json from the released 1.x bridge zips.

The install and repair commands delete only files that a 1.x release shipped. This script
reads each zip (nothing is extracted), strips the optional top-level `UAIPMCPBridge/` folder,
drops cache folders that are not part of a release and writes the union of the file paths,
with the first version that shipped each one.

Usage (the zips are downloaded beforehand, one folder per version):
    gh release download MCPBridge-v<version> --repo <documents repository> --dir <folder>/v<version>
    python -I tools/generate_known_files.py <folder> src/cli/known_files.json
"""

import json
import re
import sys
import zipfile
from pathlib import Path
from typing import Final

# Folders that appear in some zips by accident (a test run before packaging).
_EXCLUDED_FOLDER_NAMES: Final[frozenset[str]] = frozenset({".pytest_cache", "__pycache__"})

# The folder some zips wrap their content in.
_WRAPPER_FOLDER_NAME: Final[str] = "UAIPMCPBridge"

# The name of a per-version folder, for example "v1.3.0".
_VERSION_FOLDER_PATTERN: Final[re.Pattern[str]] = re.compile(r"^v(\d+)\.(\d+)\.(\d+)$")


def _version_key(version_folder: Path) -> tuple[int, int, int]:
    """Return the sort key of a per-version folder, so that 1.10.0 sorts after 1.2.0."""
    folder_match = _VERSION_FOLDER_PATTERN.match(version_folder.name)
    if folder_match is None:
        raise SystemExit(f"Not a version folder: {version_folder}")
    return (int(folder_match[1]), int(folder_match[2]), int(folder_match[3]))


def _file_paths_of(zip_path: Path) -> set[str]:
    """Return the release's file paths, relative to the bridge folder and with '/' separators."""
    file_paths: set[str] = set()
    with zipfile.ZipFile(zip_path) as archive:
        for entry in archive.infolist():
            if entry.is_dir():
                continue

            parts = entry.filename.split("/")
            if parts[0] == _WRAPPER_FOLDER_NAME:
                parts = parts[1:]

            if not parts or parts[0] in _EXCLUDED_FOLDER_NAMES or "__pycache__" in parts:
                continue

            file_paths.add("/".join(parts))
    return file_paths


def main() -> int:
    """Read every version folder under the first argument and write the JSON named by the second."""
    if len(sys.argv) != 3:
        print(__doc__)
        return 2

    zips_root = Path(sys.argv[1])
    output_path = Path(sys.argv[2])
    first_version_by_path: dict[str, str] = {}
    versions: list[str] = []
    version_folders = sorted(
        (folder for folder in zips_root.iterdir() if folder.is_dir()),
        key=_version_key,
    )
    for version_folder in version_folders:
        zip_files = sorted(version_folder.glob("*.zip"))
        if len(zip_files) != 1:
            raise SystemExit(f"Expected exactly one zip in {version_folder}")

        version = version_folder.name[1:]
        versions.append(version)
        for file_path in sorted(_file_paths_of(zip_files[0])):
            first_version_by_path.setdefault(file_path, version)

    known_files_document = {
        "source_versions": versions,
        "files": [
            {"path": file_path, "first_version": first_version_by_path[file_path]}
            for file_path in sorted(first_version_by_path)
        ],
    }
    output_text = json.dumps(known_files_document, indent=2) + "\n"
    output_path.write_text(output_text, encoding="utf-8", newline="\n")
    print(f"{len(first_version_by_path)} files from {len(versions)} versions")
    return 0


if __name__ == "__main__":
    sys.exit(main())
