# Copyright 2026 Naotsun. Licensed under the MIT License.

"""Sorts every node id of the frozen Python bridge's tests into its Rust-side destination.

Run from this directory:

    python classify_porting.py --write   # regenerate ../porting_table.md and ../porting_nodes.tsv
    python classify_porting.py --check   # fail when a node id has no destination or a table is stale

The sort is by rule, not by hand per node: every node id takes the destination of its test file (FILE_RULES),
and a node-level rule (NODE_RULES) may override it when the id of one test names a different mechanism.
"""

from __future__ import annotations

import argparse
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Final

# Directory of this script; the generated files sit one level up, next to the node id list.
_HERE: Final = Path(__file__).resolve().parent
_CONFORMANCE_DIRECTORY: Final = _HERE.parent

# One node id per line, as collected from the frozen Python bridge's tests.
NODE_IDS_PATH: Final = _CONFORMANCE_DIRECTORY / "python_test_node_ids.txt"

# Generated per-file table with the rules.
TABLE_PATH: Final = _CONFORMANCE_DIRECTORY / "porting_table.md"

# Generated per-node table: node id, destination, Rust-side reference.
NODES_PATH: Final = _CONFORMANCE_DIRECTORY / "porting_nodes.tsv"

# Destination names (the three classes of the porting rule, plus the combined one).
CONFORMANCE: Final = "Conformance"
RUST_UNIT: Final = "Rust unit"
BOTH: Final = "Conformance + Rust unit"
PYTHON_ONLY: Final = "Python only"


@dataclass(frozen=True)
class Rule:
    """Where the node ids of one Python test file go."""

    # One of CONFORMANCE, RUST_UNIT, BOTH, PYTHON_ONLY.
    destination: str

    # Rust test modules (path under src/, without .rs) that carry the cases, separated by commas.
    rust_modules: str

    # Conformance test files (under conformance/tests) or baseline samples that carry the cases.
    conformance: str

    # Why a Python-only file is not moved, or what the other columns rely on.
    reason: str

    # What the existing Rust tests do not cover yet, or an empty string when nothing is missing.
    gap: str = ""


_INSTALLER_REASON: Final = (
    "Tests the Python installer, which the single binary replaces by install and repair; the invariants it carries "
    "are re-tested as contract tests when install and repair are built"
)
_GUIDE_CHECKER_REASON: Final = (
    "Tests the Python guide checker script and its packaging, which stays a repository tool and is not part of the "
    "bridge binary"
)
_PYTHON_PACKAGING_REASON: Final = "Tests how the Python sources are imported and packaged; nothing of it exists in a binary"

FILE_RULES: Final[dict[str, Rule]] = {
    "test_agent_launch_argument_cases_sync.py": Rule(
        CONFORMANCE, "config/launch_args", "contracts/agent_launch_argument_cases.json (shared data)",
        "The shared case table is read by both bridges and by the contract check in the repository CI",
    ),
    "test_artifact_inliner_integration.py": Rule(
        BOTH, "http/artifact_fetch,tools/artifacts", "tests/test_http_transport.py",
        "Fetch with GET and the inline switches are seen through HTTP; the id search and limits are unit tests",
        "Inline of a real payload through the whole tool path (10 MiB limit, SVG refusal) has no conformance test",
    ),
    "test_artifact_inliner_should_inline.py": Rule(
        RUST_UNIT, "http/artifact_fetch,tools/artifacts", "", "Pure decision of which artifact kinds are inlined",
    ),
    "test_bridge_deploy_parity.py": Rule(PYTHON_ONLY, "", "", _INSTALLER_REASON),
    "test_bridge_lazy_import_list.py": Rule(PYTHON_ONLY, "", "", _PYTHON_PACKAGING_REASON),
    "test_bridge_log_file.py": Rule(
        BOTH, "log/file,log/mod", "baseline/log/", "Layout is compared with the baseline sample; the rest is unit",
    ),
    "test_bridge_log_file_gaps.py": Rule(
        BOTH, "log/file", "baseline/log/", "Layout is compared with the baseline sample; the rest is unit",
    ),
    "test_bridge_self_version_check.py": Rule(
        PYTHON_ONLY, "config/compat", "",
        "Checks the Python module against its own manifest at import time; the binary embeds the manifest and "
        "config/compat tests it",
    ),
    "test_check_guides_adversarial.py": Rule(PYTHON_ONLY, "", "", _GUIDE_CHECKER_REASON),
    "test_check_guides_apply.py": Rule(PYTHON_ONLY, "", "", _GUIDE_CHECKER_REASON),
    "test_check_guides_cli_contract.py": Rule(PYTHON_ONLY, "", "", _GUIDE_CHECKER_REASON),
    "test_check_guides_hashing.py": Rule(PYTHON_ONLY, "", "", _GUIDE_CHECKER_REASON),
    "test_check_guides_migrate.py": Rule(PYTHON_ONLY, "", "", _GUIDE_CHECKER_REASON),
    "test_check_guides_release_packaging.py": Rule(PYTHON_ONLY, "", "", _GUIDE_CHECKER_REASON),
    "test_command_timeout_seconds.py": Rule(
        RUST_UNIT, "config/load", "", "Timeout profile parsing and validation are pure functions",
    ),
    "test_config_attach_only.py": Rule(RUST_UNIT, "config/load", "", "Settings parsing is a pure function"),
    "test_config_editor_extra_args.py": Rule(
        RUST_UNIT, "config/load,config/extra_arguments_split,config/launch_args", "contracts/extra_args_split_cases.json",
        "Splitting and screening are pure functions driven by the shared case tables",
    ),
    "test_config_file_reading.py": Rule(RUST_UNIT, "config/load", "", "File reading limits are a pure function of bytes"),
    "test_config_inline_artifacts.py": Rule(RUST_UNIT, "config/load,tools/artifacts", "", "Settings parsing"),
    "test_config_launch_attended.py": Rule(RUST_UNIT, "config/load", "", "Settings parsing"),
    "test_config_project_derived_paths.py": Rule(RUST_UNIT, "config/load", "", "Path derivation is a pure function"),
    "test_config_strict_bool_settings.py": Rule(
        RUST_UNIT, "config/load", "", "Strict boolean parsing is a table of inputs and outcomes",
    ),
    "test_config_timeouts.py": Rule(RUST_UNIT, "config/load", "", "Settings parsing"),
    "test_deploy_plan.py": Rule(PYTHON_ONLY, "", "", _INSTALLER_REASON),
    "test_diagnostic_log_full_sweep.py": Rule(
        BOTH, "log/redact,log/mod", "baseline/log/", "Masking is unit; the layout is compared with the baseline",
    ),
    "test_diagnostic_log_secret_sweep.py": Rule(
        BOTH, "log/redact,log/mod", "baseline/log/", "Masking is unit; the layout is compared with the baseline",
    ),
    "test_editor_launcher_attended.py": Rule(
        BOTH, "platform/windows/launch,config/load", "tests/test_editor_launch.py::test_attended_launch_omits_unattended",
        "Process-level behavior is conformance, the decision is unit",
    ),
    "test_editor_launcher_bat_hold_gaps.py": Rule(
        BOTH, "platform/windows/launch", "tests/test_editor_launch.py::test_launch_arguments (bat)",
        "Process-level behavior is conformance, the decision is unit",
    ),
    "test_editor_launcher_cmd_wrapper.py": Rule(
        BOTH, "platform/windows/launch", "tests/test_editor_launch.py::test_launch_arguments (bat)",
        "Quoting is unit; the wrapper really starting an editor is conformance",
    ),
    "test_editor_launcher_extra_args.py": Rule(
        BOTH, "platform/windows/launch,config/extra_arguments_split", "tests/test_editor_launch.py::test_extra_arguments_come_last",
        "Process-level behavior is conformance, the decision is unit",
    ),
    "test_editor_launcher_wait_for_ready.py": Rule(
        BOTH, "lifecycle/actor,lifecycle/monitor", "tests/test_editor_launch.py",
        "Waiting for the port is unit with a fake clock; a real launch is conformance",
    ),
    "test_editor_probe.py": Rule(
        RUST_UNIT, "http/probe", "", "Decision of the ping outcome",
        "http/probe.rs has no unit test: the mapping of a ping answer or failure to a probe outcome",
    ),
    "test_engine_command_classification.py": Rule(
        RUST_UNIT, "config/launch_args", "contracts/agent_launch_argument_cases.json", "Classification table",
    ),
    "test_error_classification.py": Rule(RUST_UNIT, "tools/errors", "", "Error classification is a pure function"),
    "test_http_client_401_status_attribute.py": Rule(
        BOTH, "http/client", "tests/test_http_transport.py", "A 401 is seen in the response and in the error value",
        "http/client has no test that a 401 answer is kept as a status and not as a transport error",
    ),
    "test_http_client_instance_proof.py": Rule(
        BOTH, "http/instance_proof,http/client", "tests/test_http_transport.py::test_first_request_is_the_identity_proof_is_observed",
        "The proof exchange is unit with shared vectors; its position in the request order is conformance",
    ),
    "test_http_client_timeouts.py": Rule(
        BOTH, "http/client", "tests/test_http_transport.py", "Timeout values are unit; a real slow server is conformance",
        "http/client has no test that connect, read and total timeouts are the configured ones",
    ),
    "test_install_config_file_helper.py": Rule(PYTHON_ONLY, "", "", _INSTALLER_REASON),
    "test_installer_deploy_guard.py": Rule(PYTHON_ONLY, "", "", _INSTALLER_REASON),
    "test_installer_environment_probing.py": Rule(PYTHON_ONLY, "", "", _INSTALLER_REASON),
    "test_installer_exclude_parity.py": Rule(PYTHON_ONLY, "", "", _INSTALLER_REASON),
    "test_installer_inventory.py": Rule(PYTHON_ONLY, "", "", _INSTALLER_REASON),
    "test_instance_proof.py": Rule(RUST_UNIT, "http/instance_proof", "contracts/instance_proof_vectors.json", "Shared vectors"),
    "test_lifecycle_attach_only.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/state", "", "Guest decisions"),
    "test_lifecycle_config_reload.py": Rule(RUST_UNIT, "lifecycle/actor,tools/reload_config", "", "Reload decisions"),
    "test_lifecycle_crash_connection_error.py": Rule(RUST_UNIT, "lifecycle/monitor,tools/errors", "", "Decision"),
    "test_lifecycle_crash_reporter_monitor_arg.py": Rule(RUST_UNIT, "lifecycle/crash_dialog", "", "Argument parsing"),
    "test_lifecycle_crash_reporter_parent_alive.py": Rule(RUST_UNIT, "lifecycle/crash_dialog", "", "Decision"),
    "test_lifecycle_dismiss_crash_dialogs.py": Rule(RUST_UNIT, "lifecycle/crash_dialog", "", "Decision"),
    "test_lifecycle_gate_runtime.py": Rule(RUST_UNIT, "lifecycle/state", "", "Gate decision"),
    "test_lifecycle_gates.py": Rule(RUST_UNIT, "lifecycle/state", "", "Gate decisions of the transition table"),
    "test_lifecycle_identity_check.py": Rule(RUST_UNIT, "lifecycle/identity", "", "Identity decision"),
    "test_lifecycle_identity_proof_first.py": Rule(
        RUST_UNIT, "lifecycle/identity,lifecycle/actor", "tests/test_http_transport.py::test_first_request_is_the_identity_proof_is_observed",
        "Order of the proof before any authenticated request; the order is also seen from outside",
    ),
    "test_lifecycle_instance_proof.py": Rule(RUST_UNIT, "lifecycle/identity,http/instance_proof", "", "Decision"),
    "test_lifecycle_launch_branches.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/launch", "", "Launch branches"),
    "test_lifecycle_launch_completion.py": Rule(RUST_UNIT, "lifecycle/actor", "", "Launch completion"),
    "test_lifecycle_launch_failure_gaps.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/launch", "", "Launch failures"),
    "test_lifecycle_launch_identity_timing_log.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/identity", "", "Log wording"),
    "test_lifecycle_lock.py": Rule(
        BOTH, "lifecycle/lock_record,platform/windows/lock", "baseline/lock/", "Lock record bytes are compared with the baseline",
    ),
    "test_lifecycle_lock_release_gaps.py": Rule(
        BOTH, "lifecycle/actor,platform/windows/lock", "baseline/lock/", "Lock release",
    ),
    "test_lifecycle_lock_subprocess.py": Rule(
        BOTH, "platform/windows/lock", "baseline/lock/",
        "Two processes on one lock needs a real second process; the handle rules are unit tests",
        "No Windows integration test that a second process cannot take the lock and that the child does not inherit it",
    ),
    "test_lifecycle_lost_port.py": Rule(RUST_UNIT, "lifecycle/monitor,lifecycle/actor", "", "Decision"),
    "test_lifecycle_lost_port_branches.py": Rule(RUST_UNIT, "lifecycle/monitor,lifecycle/actor", "", "Decision"),
    "test_lifecycle_monitor_proof_first.py": Rule(RUST_UNIT, "lifecycle/monitor,lifecycle/identity", "", "Decision"),
    "test_lifecycle_passthrough.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/monitor", "", "Decision"),
    "test_lifecycle_peer_replacement.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/version_cache", "", "Decision"),
    "test_lifecycle_port_occupied_reason.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/identity", "", "Reason wording"),
    "test_lifecycle_readopt_live_popen_record.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/state", "", "Decision"),
    "test_lifecycle_reload_flag.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/state", "", "Decision"),
    "test_lifecycle_reload_followups.py": Rule(RUST_UNIT, "lifecycle/actor", "", "Decision"),
    "test_lifecycle_replacement_gaps.py": Rule(RUST_UNIT, "lifecycle/actor", "", "Decision"),
    "test_lifecycle_request_error_launch_wait_expired.py": Rule(RUST_UNIT, "lifecycle/actor,tools/errors", "", "Decision"),
    "test_lifecycle_request_error_port_occupied_no_resend.py": Rule(
        RUST_UNIT, "lifecycle/actor,tools/errors", "", "Decision; no resend is also checked from outside by the invariants table",
    ),
    "test_lifecycle_request_error_restart_decision.py": Rule(RUST_UNIT, "lifecycle/actor,tools/errors", "", "Decision"),
    "test_lifecycle_request_error_skip_identity.py": Rule(RUST_UNIT, "lifecycle/actor", "", "Decision"),
    "test_lifecycle_request_error_unresponsive_observe.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/state", "", "Decision"),
    "test_lifecycle_restart_expectation.py": Rule(RUST_UNIT, "lifecycle/restart_wait,lifecycle/actor", "", "Decision"),
    "test_lifecycle_state.py": Rule(RUST_UNIT, "lifecycle/state", "", "Transition table"),
    "test_lifecycle_status_snapshot.py": Rule(RUST_UNIT, "tools/get_editor_status,lifecycle/state", "", "Snapshot shape"),
    "test_lifecycle_stranded_worker.py": Rule(
        RUST_UNIT, "lifecycle/actor", "", "Launch generation and cancelled launch workers",
    ),
    "test_lifecycle_surviving_descendants_zero_one.py": Rule(RUST_UNIT, "lifecycle/actor,lifecycle/survivors", "", "Decision"),
    "test_lifecycle_survivor_record_gaps.py": Rule(
        BOTH, "lifecycle/survivors", "baseline/survivors/", "Survivors bytes are compared with the baseline",
    ),
    "test_lifecycle_survivors.py": Rule(
        BOTH, "lifecycle/survivors", "baseline/survivors/", "Survivors bytes are compared with the baseline",
    ),
    "test_lifecycle_terminate_owned_process_log.py": Rule(RUST_UNIT, "lifecycle/actor", "", "Log wording"),
    "test_lifecycle_unverified_attach_warning_wording.py": Rule(RUST_UNIT, "lifecycle/identity,lifecycle/actor", "", "Wording"),
    "test_port_owner.py": Rule(RUST_UNIT, "platform/windows/tcp_table,platform/windows/process", "", "Table decoding and decision"),
    "test_release_notes_template.py": Rule(
        PYTHON_ONLY, "", "", "Tests a release-notes template of the Python packaging; the binary release has its own",
    ),
    "test_session_injection_contract.py": Rule(
        CONFORMANCE, "tools/execute", "contracts/tool_schemas.json; tests/test_tools_and_envelope.py",
        "Shared contract data; the unit side is tools/execute",
    ),
    "test_status_advice_real_snapshot.py": Rule(RUST_UNIT, "tools/get_editor_status", "", "Advice text from a snapshot"),
    "test_thin_proxy_connection_error_after_restart_wording.py": Rule(RUST_UNIT, "tools/errors", "", "Wording"),
    "test_thin_proxy_diagnostic_log.py": Rule(RUST_UNIT, "log/mod,log/untrusted", "", "Log lines"),
    "test_thin_proxy_editor_status_ownership.py": Rule(RUST_UNIT, "tools/get_editor_status", "", "Status by ownership"),
    "test_thin_proxy_ensure_editor_refusal_prefix.py": Rule(RUST_UNIT, "tools/errors", "", "Prefix rule"),
    "test_thin_proxy_jsonrpc_conversion.py": Rule(
        BOTH, "tools/envelope,mcp/framing", "tests/test_framing.py", "Envelope conversion is unit; framing is conformance",
    ),
    "test_thin_proxy_main_fingerprint.py": Rule(
        BOTH, "tools/executable", "", "Replacement detection of the executable is unit",
        "No test that the running bridge notices its own executable replaced (end to end through serve)",
    ),
    "test_thin_proxy_modal_dialog_recovery.py": Rule(RUST_UNIT, "tools/reload_config,tools/execute", "", "Decision"),
    "test_thin_proxy_progress.py": Rule(
        BOTH, "mcp/progress", "", "Token handling is unit; notifications are seen from outside",
        "No conformance test that progress notifications reach the client during a long call",
    ),
    "test_thin_proxy_reload_agent_launch_refusal.py": Rule(RUST_UNIT, "tools/reload_config,config/launch_args", "", "Decision"),
    "test_thin_proxy_reload_bridge_code.py": Rule(RUST_UNIT, "tools/executable,tools/reload_config", "", "Decision"),
    "test_thin_proxy_reload_config.py": Rule(RUST_UNIT, "tools/reload_config,config/load", "", "Decision"),
    "test_thin_proxy_reload_engine_command_args.py": Rule(RUST_UNIT, "config/launch_args,tools/reload_config", "", "Decision"),
    "test_thin_proxy_reload_followups.py": Rule(RUST_UNIT, "tools/reload_config", "", "Decision"),
    "test_thin_proxy_reload_gate.py": Rule(RUST_UNIT, "tools/reload_config,lifecycle/state", "", "Decision"),
    "test_thin_proxy_reload_launch_pinning.py": Rule(RUST_UNIT, "config/pinned,tools/reload_config", "", "Pinned keys"),
    "test_thin_proxy_reload_ownership.py": Rule(RUST_UNIT, "tools/reload_config,lifecycle/actor", "", "Decision"),
    "test_thin_proxy_reload_pinning_gaps.py": Rule(RUST_UNIT, "config/pinned,tools/reload_config", "", "Pinned keys"),
    "test_thin_proxy_reload_project_pinning.py": Rule(RUST_UNIT, "config/pinned,tools/reload_config", "", "Pinned keys"),
    "test_thin_proxy_reload_refusal_source.py": Rule(RUST_UNIT, "tools/reload_config", "", "Refusal source record"),
    "test_thin_proxy_reload_uaip_ini_override.py": Rule(RUST_UNIT, "config/launch_args,tools/reload_config", "", "Decision"),
    "test_thin_proxy_reload_uproject_path_embedding.py": Rule(RUST_UNIT, "tools/reload_config,config/launch_args", "", "Decision"),
    "test_thin_proxy_request_editor_exit.py": Rule(RUST_UNIT, "lifecycle/actor,tools/reload_config", "", "Decision"),
    "test_thin_proxy_response_shape.py": Rule(
        BOTH, "tools/envelope,tools/execute", "tests/test_tools_and_envelope.py", "Envelope is unit; forwarded shape is conformance",
    ),
    "test_thin_proxy_restart_await.py": Rule(RUST_UNIT, "lifecycle/restart_wait,lifecycle/actor", "", "Two-stage wait decisions"),
    "test_thin_proxy_scenario_description.py": Rule(
        RUST_UNIT, "tools/run_scenario", "", "Description text of the scenario tool",
        "tools/run_scenario.rs has no unit test: the description text of the scenario tool",
    ),
    "test_thin_proxy_startup.py": Rule(
        BOTH, "cli/mod,config/load", "tests/test_stdio_lifecycle.py; tests/test_invariants.py",
        "Startup wiring is conformance; the decisions are unit",
        "cli/mod.rs has no unit test: subcommand dispatch and the fail-closed start on a damaged config",
    ),
    "test_thin_proxy_status_advice.py": Rule(RUST_UNIT, "tools/get_editor_status", "", "Advice text"),
    "test_thin_proxy_version_check_401.py": Rule(
        RUST_UNIT, "lifecycle/version_cache,http/client", "",
        "Decision",
        "lifecycle/version_cache has no test that a 401 during the version check is not cached as a verdict",
    ),
    "test_thin_proxy_version_check_rate_limit.py": Rule(
        RUST_UNIT, "lifecycle/version_cache", "", "Decision",
        "lifecycle/version_cache has no test of the check-rate limit",
    ),
    "test_tool_schema_contract.py": Rule(
        CONFORMANCE, "mcp/schema", "contracts/tool_schemas.json; tests/test_tools_and_envelope.py", "Shared contract data",
    ),
    "test_untrusted_text.py": Rule(RUST_UNIT, "log/untrusted", "", "Pure function"),
    "test_unverified_attach_no_filesystem_access.py": Rule(RUST_UNIT, "lifecycle/identity", "", "Decision"),
    "test_unverified_attach_real_config_reload.py": Rule(RUST_UNIT, "lifecycle/actor,tools/reload_config", "", "Decision"),
    "test_version_compatibility.py": Rule(RUST_UNIT, "config/compat,lifecycle/version_cache", "", "Pure function"),
}

# Node-level overrides: (file name, substring of the test name, replacement rule). The first match wins.
NODE_RULES: Final[tuple[tuple[str, str, Rule], ...]] = (
    (
        "test_lifecycle_lock_subprocess.py", "AcrossProcesses",
        Rule(
            RUST_UNIT, "platform/windows/lock", "",
            "Needs a second real process: a Windows integration test of the Rust crate, not a bridge-level conformance test",
            "A Windows integration test where a second process is refused the lock while the holder lives",
        ),
    ),
    (
        "test_lifecycle_lock_subprocess.py", "AfterForcedTermination",
        Rule(
            RUST_UNIT, "platform/windows/lock", "",
            "Needs a second real process: a Windows integration test of the Rust crate",
            "A Windows integration test where the lock is free again once the holder is killed",
        ),
    ),
)


def _load_node_ids() -> list[str]:
    """Read the node id list."""
    return [line.strip() for line in NODE_IDS_PATH.read_text(encoding="utf-8").splitlines() if line.strip()]


def _rule_for(node_id: str) -> Rule:
    """Return the rule of a node id, applying a node-level override first."""
    file_part, _separator, test_part = node_id.partition("::")
    file_name = file_part.removeprefix("tests/")
    for rule_file, needle, rule in NODE_RULES:
        if rule_file == file_name and needle in test_part:
            return rule
    return FILE_RULES[file_name]


def _reference(rule: Rule) -> str:
    """Join the Rust and conformance references of a rule into one cell."""
    parts = []
    if rule.rust_modules:
        parts.append("rust:" + rule.rust_modules)
    if rule.conformance:
        parts.append("conformance:" + rule.conformance)
    if not parts:
        parts.append("none:" + rule.reason)
    return " | ".join(parts)


def _render_table(node_ids: list[str]) -> str:
    """Build the markdown of the per-file table."""
    per_file = Counter(node_id.partition("::")[0].removeprefix("tests/") for node_id in node_ids)
    per_destination: Counter[str] = Counter(_rule_for(node_id).destination for node_id in node_ids)
    lines = [
        "# Python test porting table",
        "",
        "Generated by `porting/classify_porting.py`. Do not edit by hand; edit the rules in the script and run it again.",
        "",
        f"Source: the {len(node_ids)} node ids of the frozen Python bridge's tests in `python_test_node_ids.txt`"
        f" ({len(per_file)} files). Every node id has one row in `porting_nodes.tsv`.",
        "",
        "## Classes",
        "",
        "1. Conformance: a black-box test in `conformance/tests/`, or shared contract data under `contracts/` or a baseline sample under `baseline/`, covers it",
        "2. Rust unit: a unit test in the named module of `src/` covers it",
        "3. Conformance + Rust unit: both; the conformance side sees the process or the bytes, the unit side the decision",
        "4. Python only: removed, with a reason (the Python installer, the guide checker and the Python packaging have no counterpart in the binary)",
        "",
        "## Rules",
        "",
        "- Every node id takes the destination of its test file (the table below)",
        "- Exceptions: the two nodes of `test_lifecycle_lock_subprocess.py` that need a second real process go to Rust unit "
        "(Windows integration tests of the crate), not to a conformance test",
        "- A module name such as `lifecycle/actor` means the tests in `src/lifecycle/actor.rs`",
        "- A node is covered by the modules of its file as a whole. The table does not map one Python test to one Rust test; "
        "the Rust tests are organized by behavior, and the invariants table (`invariants_table.md`) names the individual tests",
        "- The Gap column lists what the existing Rust tests do not cover yet; each item is owed as a unit test or a conformance test",
        "",
        "| Test file | Node ids | Destination | Rust modules | Conformance / samples | Reason | Gap |",
        "|---|---:|---|---|---|---|---|",
    ]
    for file_name in sorted(per_file):
        rule = FILE_RULES[file_name]
        lines.append(
            f"| `{file_name}` | {per_file[file_name]} | {rule.destination} | {rule.rust_modules or '-'} | "
            f"{rule.conformance or '-'} | {rule.reason} | {rule.gap or '-'} |"
        )
    lines.extend(["", "## Totals by destination (after node-level overrides)", "", "| Destination | Node ids |", "|---|---:|"])
    for destination in (CONFORMANCE, BOTH, RUST_UNIT, PYTHON_ONLY):
        lines.append(f"| {destination} | {per_destination[destination]} |")
    lines.append("")
    return "\n".join(lines)


def _render_nodes(node_ids: list[str]) -> str:
    """Build the tab-separated per-node table."""
    lines = ["node_id\tdestination\treference"]
    for node_id in node_ids:
        rule = _rule_for(node_id)
        lines.append(f"{node_id}\t{rule.destination}\t{_reference(rule)}")
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    """Entry point: write or check the generated tables."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args()

    node_ids = _load_node_ids()
    unknown_files = sorted({node_id.partition("::")[0].removeprefix("tests/") for node_id in node_ids} - set(FILE_RULES))
    if unknown_files:
        print("No rule for: " + ", ".join(unknown_files))
        return 1

    table_text = _render_table(node_ids)
    nodes_text = _render_nodes(node_ids)
    if arguments.write:
        TABLE_PATH.write_text(table_text, encoding="utf-8", newline="\n")
        NODES_PATH.write_text(nodes_text, encoding="utf-8", newline="\n")
        print(f"Wrote {len(node_ids)} node rows.")
        return 0
    if arguments.check:
        is_current = (
            TABLE_PATH.read_text(encoding="utf-8") == table_text and
            NODES_PATH.read_text(encoding="utf-8") == nodes_text
        )
        print("The tables are current." if is_current else "The tables are stale; run with --write.")
        return (0 if is_current else 1)
    parser.print_help()
    return 2


if __name__ == "__main__":
    sys.exit(main())
