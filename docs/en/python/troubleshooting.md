**[日本語](../../ja/python/troubleshooting.md)** | [Back to the Python bridge](README.md)

# Troubleshooting the Python bridge

> This page is for the **Python bridge** (1.x), the recommended bridge for UAIP 1.3.x and earlier. For the new bridge that starts with UAIP 2.0.0, see [Troubleshooting](../troubleshooting.md).

## MCP setup troubleshooting

| Symptom | Likely cause | Fix |
|---|---|---|
| `install.ps1` is blocked by execution policy | PowerShell execution policy | Use `install.cmd`, or run `Set-ExecutionPolicy -Scope CurrentUser RemoteSigned` then re-run |
| Installer cannot find the UAIP plugin, or finds more than one | Wrong `.uproject` / engine path, the plugin is outside `Plugins`, or several copies exist | Re-run with the correct `-ProjectPath` / `-EnginePath`, or pass `-UAIPPluginDir` with the folder that contains `UnrealAIIntegrationPlatform.uplugin`. Each refusal is listed in [Troubleshooting](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/troubleshooting.md) |
| Tool not found in AI client | MCP server not connected | Check the key and the `thin_proxy.py` path in the snippet; restart the client |
| Timeout after ~120 s on first command | Editor failed to start | Verify `UAIP_UE_EDITOR_PATH` / `UAIP_UPROJECT_PATH` in the MCP `env` block |
| Python error on startup | Missing dependencies in venv | Run the installer deployed inside the bridge (`<bridge-root>/install/install.ps1`). This is a repair (1.3.0 and later): it rebuilds the venv and keeps `config.json` settings. It does not update the bridge |
| `PolicyViolation` on a command | Capability not granted, or SafetyPolicy flag off | See [Safety & Capabilities](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/safety.md) |
| `CommandNotFound` | Wrong command name | `uaip_list_commands(ProviderPrefix="UAIP.Core")` |
| Bridge does not start at all (no tools ever become available) | `config.json` exists but cannot be parsed (bad JSON, wrong encoding, over the 1 MiB size limit) — the bridge refuses to start on a config nobody chose rather than silently falling back to defaults, and exits before any MCP tool call is possible | Check your MCP client's **server log**, not the AI's context — the bridge prints the exact path and reason to stderr and exits with code 2 before it can answer any tool call, so there is no `uaip_get_editor_status` response to read this from |

For broader diagnostics, see [Troubleshooting](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/troubleshooting.md).

## "The editor won't start when I run a command"

The MCP Bridge launches the editor on the first call. If it doesn't come up:

1. Check the bridge config: `Plugins/UAIPMCPBridge/config.json` — `editor_path` and `uproject_path` must be absolute and correct. Or, more commonly, the MCP client `env` block (`UAIP_UE_EDITOR_PATH` / `UAIP_UPROJECT_PATH`) which takes precedence.
2. Try launching the editor manually with the same `uproject` to confirm UE itself opens. If it doesn't, that's an engine issue, not UAIP.
3. Check Python is on `PATH` and `python --version` reports 3.10+.
4. If you see "Editor restart limit exceeded", you hit the 3-restarts-per-60-s guard. Wait 60 s and retry.

## "The first call times out, but subsequent calls work"

Initial editor startup can take 30–90 s (shader recompile, plugin load). The default MCP timeout for the first call is generous, but very heavy projects can still exceed it. Either pre-warm by launching the editor yourself before the first AI call, or retry — the bridge keeps the editor alive after a timeout.

## "MCP appears stuck — should I kill the editor?"

**No, don't `taskkill` the editor**, and don't assume it needs restarting just because a call didn't come back. `taskkill` still terminates every UE editor instance on the host (including other projects), so it remains a bad idea for that reason alone — but it no longer leaves `mcp_proxy.lock` behind. The bridge notices the editor disappeared from the port and releases the lock itself (unless it is mid a self-requested restart), so a stale lock is not something you need to clean up by hand anymore. The right sequence:

1. **Call `uaip_get_editor_status()` first** — it probes the connection without triggering auto-launch and returns `State` + `RecommendedAction`. See [Check editor status](usage.md#check-editor-status-uaip_get_editor_status).
2. If `State` is `UNRESPONSIVE` (port open, game thread not answering), `RecommendedAction` starts with `WAIT:` — **do not restart or kill anything.** A long-running command (see [Long-running commands and the 120 s async timeout](usage.md#long-running-commands-and-the-120-s-async-timeout)) is most likely still executing. Re-check periodically instead.
3. Only when `RecommendedAction` actually suggests recovering — e.g. `State` is `CRASHED` (`RETRY:`) or `PORT_OCCUPIED` (`CHECK CONFIGURATION:`) — act on it: `uaip_execute(CommandName="UAIP.Editor.Workspace.RestartEditor")` handles a clean restart for you.
4. If MCP itself is unresponsive (not just the editor), restart only the bridge process; the editor can stay running.
5. Only as an absolute last resort, manually `Stop-Process` the specific editor PID after closing the AI client — and only after `uaip_get_editor_status` has ruled out `UNRESPONSIVE`.

## "The MCP Bridge installer says 'The deployment was refused (exit N)'"

Nothing was deleted. The reason is printed just above that line. Find the exit code below.

| Exit | Meaning | Fix |
|---|---|---|
| 13 | The UAIP plugin was not found | Place it under the `Plugins` folder shown, or pass `-UAIPPluginDir` / `--uaip-plugin-dir` with the folder that directly contains `UnrealAIIntegrationPlatform.uplugin` |
| 14 | Two or more UAIP copies were found | Move the copies you do not use out of `Plugins`, or pass `-UAIPPluginDir` / `--uaip-plugin-dir` with one of the listed paths |
| 15 | The extracted package and the deploy target contain one another | Extract the release zip outside the deploy target (for example into Downloads) and run the installer from there |
| 16 | The deploy target would fall outside the search root (the plugin sits directly in `Plugins`, or directly under a drive root) | Move the plugin files into their own folder under `Plugins`, or place the plugin folder at least one level below the drive root |
| 17 | A folder could not be read while searching | Fix the access to that folder, or pass `-UAIPPluginDir` / `--uaip-plugin-dir` to skip the search |
| 18 | The existing deploy target is not a directory or does not look like a bridge | Check what is in that folder and move it away, then run the installer again |
| 19 | The deploy target cannot be used safely (it is a link, overlaps the plugin, search root or project folder, or its path has unsupported characters) | If it is a link, remove only the link and run again: `cmd /c rmdir "<path>"` from PowerShell, `cmd //c rmdir "<path>"` from Git Bash, `rm "<path>"` (no trailing slash) on macOS / Linux. Do not use PowerShell's `rmdir`, which is `Remove-Item` |

`-UAIPPluginDir` belongs to `install.ps1` / `install.cmd`; `--uaip-plugin-dir` belongs to `install.sh`. See [Installation](installation.md#running-the-installer-from-the-deploy-target).
