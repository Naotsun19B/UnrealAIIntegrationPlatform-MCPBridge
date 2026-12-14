"""Checks run by the release workflow before an archive is published.

Subcommands:
  tag      the tag matches Cargo.toml, and a stable tag has a released UAIP floor
  paths    the executable holds none of the build machine's paths
  archive  the archive holds exactly the allowed files
"""

import argparse
import json
import re
import sys
import zipfile
from pathlib import Path
from typing import Final

# The lowest uaip_min_version a stable (non pre-release) tag may ship with.
STABLE_FLOOR: Final = (2, 0, 0)

# The files an archive may hold, and must hold.
ARCHIVE_FILES: Final = {
    "uaip-mcp-bridge.exe",
    "compatibility.json",
    "config.json.example",
    "LICENSE",
    "THIRD-PARTY-LICENSES.html",
    "README.txt",
}

# Matches a semantic version with an optional pre-release suffix.
VERSION_PATTERN: Final = re.compile(r"^(\d+)\.(\d+)\.(\d+)(-[0-9A-Za-z.-]+)?$")


def parse_version(text: str) -> tuple[tuple[int, ...], str | None] | None:
    """Splits a version into its numeric parts and pre-release suffix, or returns None if malformed."""
    match = VERSION_PATTERN.match(text)
    if match is None:
        return None
    return tuple(int(match.group(group_index)) for group_index in (1, 2, 3)), match.group(4)


def check_tag(arguments: argparse.Namespace) -> list[str]:
    """Returns the problems found between the tag, Cargo.toml and the compatibility manifest."""
    tag = arguments.tag
    if not tag.startswith("v"):
        return [f"tag '{tag}' does not start with 'v'"]
    tag_version = parse_version(tag[1:])
    if tag_version is None:
        return [f"tag '{tag}' is not v<major>.<minor>.<patch>[-<pre-release>]"]

    cargo = Path(arguments.cargo_toml).read_text(encoding="utf-8")
    package = re.search(r"\[package\](.*?)(?:\n\[|\Z)", cargo, re.S)
    version = (
        re.search(r'^version\s*=\s*"([^"]+)"', package.group(1), re.M)
        if package
        else None
    )
    if version is None:
        return ["could not read the package version from Cargo.toml"]
    problems: list[str] = []
    if version.group(1) != tag[1:]:
        problems.append(f"tag '{tag}' does not match Cargo.toml version '{version.group(1)}'")

    if tag_version[1] is None:
        manifest = json.loads(Path(arguments.compatibility).read_text(encoding="utf-8"))
        floor = parse_version(str(manifest.get("uaip_min_version", "")))
        if floor is None or floor[1] is not None or floor[0] < STABLE_FLOOR:
            problems.append(
                "a stable tag needs compatibility.json uaip_min_version of "
                + ".".join(map(str, STABLE_FLOOR))
                + " or later; found "
                + repr(manifest.get("uaip_min_version"))
            )
    return problems


def check_paths(arguments: argparse.Namespace) -> list[str]:
    """Returns the build paths found inside the executable."""
    data = Path(arguments.exe).read_bytes()
    problems: list[str] = []
    for raw in arguments.forbidden:
        if len(raw) < 4:
            continue
        variants = {raw, raw.replace("\\", "/"), raw.replace("/", "\\")}
        for variant in variants:
            for encoded in (variant.encode("utf-8"), variant.encode("utf-16-le")):
                if encoded.lower() in data.lower():
                    problems.append(f"the executable contains a build path ({variant!r})")
                    break
            else:
                continue
            break
    return problems


def check_archive(arguments: argparse.Namespace) -> list[str]:
    """Returns the files the archive holds beyond, or lacks from, the allowed set."""
    with zipfile.ZipFile(arguments.zip) as archive:
        names = set(archive.namelist())
    problems = [
        f"unexpected file in the archive: {name}"
        for name in sorted(names - ARCHIVE_FILES)
    ]
    problems += [
        f"missing file in the archive: {name}"
        for name in sorted(ARCHIVE_FILES - names)
    ]
    return problems


def main() -> int:
    """Runs the selected check and returns the process exit code."""
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    tag = commands.add_parser("tag")
    tag.add_argument("--tag", required=True)
    tag.add_argument("--cargo-toml", default="Cargo.toml")
    tag.add_argument("--compatibility", default="compatibility.json")
    tag.set_defaults(run=check_tag)
    paths = commands.add_parser("paths")
    paths.add_argument("--exe", required=True)
    paths.add_argument("--forbidden", action="append", default=[])
    paths.set_defaults(run=check_paths)
    archive = commands.add_parser("archive")
    archive.add_argument("--zip", required=True)
    archive.set_defaults(run=check_archive)

    arguments = parser.parse_args()
    problems = arguments.run(arguments)
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    return (1 if problems else 0)


if __name__ == "__main__":
    sys.exit(main())
