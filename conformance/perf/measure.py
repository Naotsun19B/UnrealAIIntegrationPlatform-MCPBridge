# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Measure the memory of a bridge process from its start until the tools/list response arrives.

Reports Private Bytes and Working Set (Windows only, read through the process counters) as JSON on
standard output. Run it once per bridge and compare the two numbers.

Usage:
    python measure.py --command <bridge executable or script> [--command-argument <argument> ...]
"""

from __future__ import annotations

import argparse
import ctypes
import json
import subprocess
import sys
import time
from ctypes import wintypes
from typing import Final

# Seconds to wait for the tools/list response before giving up.
_RESPONSE_TIMEOUT_SECONDS: Final[float] = 60.0

# Access rights needed to read the memory counters of a process.
_PROCESS_QUERY_LIMITED_INFORMATION: Final[int] = 0x1000


class _ProcessMemoryCountersEx(ctypes.Structure):
    """The PROCESS_MEMORY_COUNTERS_EX structure of the Windows API."""

    # Field layout copied from the Windows API; the names stay as the API spells them.
    _fields_ = [
        ("cb", wintypes.DWORD),
        ("PageFaultCount", wintypes.DWORD),
        ("PeakWorkingSetSize", ctypes.c_size_t),
        ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
        ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t),
        ("PeakPagefileUsage", ctypes.c_size_t),
        ("PrivateUsage", ctypes.c_size_t),
    ]


def read_memory(process_id: int) -> dict[str, int]:
    """Return the Private Bytes and Working Set of a process, in bytes."""
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    psapi = ctypes.WinDLL("psapi", use_last_error=True)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    process_handle = kernel32.OpenProcess(_PROCESS_QUERY_LIMITED_INFORMATION, False, process_id)
    if not process_handle:
        raise OSError(ctypes.get_last_error(), "OpenProcess failed")
    try:
        counters = _ProcessMemoryCountersEx()
        counters.cb = ctypes.sizeof(counters)
        if not psapi.GetProcessMemoryInfo(process_handle, ctypes.byref(counters), counters.cb):
            raise OSError(ctypes.get_last_error(), "GetProcessMemoryInfo failed")
        return {"PrivateBytes": counters.PrivateUsage, "WorkingSet": counters.WorkingSetSize}
    finally:
        kernel32.CloseHandle(process_handle)


def measure(command_line: list[str]) -> dict[str, object]:
    """Start the bridge, complete the handshake, ask for tools/list and report the memory at that point."""
    started_at = time.perf_counter()
    process = subprocess.Popen(
        command_line,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )
    assert process.stdin is not None and process.stdout is not None
    try:
        requests = [
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": {"name": "measure", "version": "0"},
                },
            },
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
        ]
        for request in requests:
            process.stdin.write((json.dumps(request) + "\n").encode("utf-8"))
        process.stdin.flush()

        deadline = started_at + _RESPONSE_TIMEOUT_SECONDS
        while time.perf_counter() < deadline:
            line = process.stdout.readline()
            if not line:
                break
            if json.loads(line).get("id") == 2:
                elapsed_seconds = time.perf_counter() - started_at
                memory = read_memory(process.pid)
                return {"SecondsToToolsList": round(elapsed_seconds, 3), **memory}
        raise TimeoutError("tools/list was not answered")
    finally:
        process.kill()
        process.wait()


def main() -> None:
    """Parse the arguments, measure once and print the result."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--command", required=True)
    parser.add_argument("--command-argument", action="append", default=[])
    arguments = parser.parse_args()

    result = measure([arguments.command, *arguments.command_argument])
    json.dump(result, sys.stdout, indent=2)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
