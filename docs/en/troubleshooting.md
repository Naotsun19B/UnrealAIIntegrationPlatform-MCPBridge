**[日本語](../ja/troubleshooting.md)** | [Back to README](../../README.md)

# Troubleshooting

Problems with the bridge itself. For the error codes and behavior of commands, see the plugin's [Troubleshooting](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/troubleshooting.md).

## MCP setup troubleshooting

| Symptom | Likely cause | Fix |
|---|---|---|
| The executable does not start, or Windows warns about it | The downloaded file carries the Mark of the Web, or Smart App Control blocks the unsigned executable | See [Verify the download](installation.md#verify-the-download) and [Troubleshooting](#the-bridge-executable-does-not-start-windows-blocked-it) |
| `install` cannot find the UAIP plugin, or finds more than one | Wrong `--project`, the plugin is outside `Plugins`, or several copies exist | Re-run with the correct `--project`, or pass `--dest` (exit code 2). Each exit code is listed in [Step 2](installation.md#step-2--run-install) and in [Troubleshooting](troubleshooting.md) |
| Tool not found in AI client | MCP server not connected | Check the key and the `command` path in the snippet; restart the client |
| Timeout after ~120 s on first command | Editor failed to start | Verify `editor_path` in `config.json` (or `UAIP_UE_EDITOR_PATH`, which overrides it) and `UAIP_UPROJECT_PATH` in the MCP `env` block. If `install` printed that it found no editor, set `editor_path` yourself |
| `install` / `repair` stops with exit code 4 | A bridge is running from the deploy target | Close the AI client (and any process the message names), then run it again |
| `PolicyViolation` on a command | Capability not granted, or SafetyPolicy flag off | See [Safety & Capabilities](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/safety.md) |
| `CommandNotFound` | Wrong command name | `uaip_list_commands(ProviderPrefix="UAIP.Core")` |
| Every tool answers `ConfigValidationError` except `uaip_get_editor_status` and `uaip_reload_config` | `config.json` exists but cannot be used (bad JSON, wrong encoding, over the 1 MiB size limit, an invalid value), or the required `editor_path` / `uproject_path` is not set. The bridge does not fall back to defaults silently: it runs fail-closed, launches no editor and forwards no command | Call `uaip_get_editor_status` and read `Config.Error` (the bridge also prints the path and reason to stderr, which your MCP client's **server log** shows). Fix `config.json` and call `uaip_reload_config`; if the file is damaged, close the AI client and run `repair` |

For broader diagnostics, see [Troubleshooting](troubleshooting.md).

## "The editor won't start when I run a command"

The MCP Bridge launches the editor on the first call. If it doesn't come up:

1. Check the bridge config: `Plugins/UAIPMCPBridge/config.json` — `editor_path` and `uproject_path` must be absolute and correct (`install` fills `editor_path` from the project's `EngineAssociation` when it finds the engine; if it printed that it found none, set it yourself). Or, more commonly, the MCP client `env` block (`UAIP_UE_EDITOR_PATH` / `UAIP_UPROJECT_PATH`) which takes precedence.
2. Try launching the editor manually with the same `uproject` to confirm UE itself opens. If it doesn't, that's an engine issue, not UAIP.
3. Run `uaip-mcp-bridge.exe version` from the deploy target. If it does not start, see [The bridge executable does not start](#the-bridge-executable-does-not-start-windows-blocked-it) below.
4. If you see "Editor restart limit exceeded", you hit the 3-restarts-per-60-s guard. Wait 60 s and retry.

## "The first call times out, but subsequent calls work"

Initial editor startup can take 30–90 s (shader recompile, plugin load). The default MCP timeout for the first call is generous, but very heavy projects can still exceed it. Either pre-warm by launching the editor yourself before the first AI call, or retry — the bridge keeps the editor alive after a timeout.

## "No response at all while the editor is showing a dialog"

Commands run inside the editor's ticker callback, and a modal dialog stops the game thread with that ticker on it. **Nothing is answered for as long as the dialog is up.** The dialog is sometimes behind another window, so from the AI's side this looks like a frozen editor.

Look at the editor and close the dialog; responses resume.

There is a feature that softens this (`[UAIP.CommandPump]`). With it enabled, commands that only read state — `HealthCheck` and the like — are answered while the dialog is up, and commands that change the editor wait their turn instead of failing, running once the dialog closes. **It is off by default**; see the [configuration reference](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/config.md).

A progress bar (slow task) is different: nothing is answered there even with the feature on. Cutting into an operation that is halfway through would corrupt state, so that case is refused on purpose.

## "MCP appears stuck — should I kill the editor?"

**No, don't `taskkill` the editor**, and don't assume it needs restarting just because a call didn't come back. `taskkill` still terminates every UE editor instance on the host (including other projects), so it remains a bad idea for that reason alone — but it no longer leaves `mcp_proxy.lock` behind. The bridge notices the editor disappeared from the port and releases the lock itself (unless it is mid a self-requested restart), so a stale lock is not something you need to clean up by hand anymore. The right sequence:

1. **Call `uaip_get_editor_status()` first** — it probes the connection without triggering auto-launch and returns `State` + `RecommendedAction`. See [Check editor status](usage.md#check-editor-status-uaip_get_editor_status).
2. If `State` is `UNRESPONSIVE` (port open, game thread not answering), `RecommendedAction` starts with `WAIT:` — **do not restart or kill anything.** A long-running command (see [Long-running commands and the 120 s async timeout](usage.md#long-running-commands-and-the-120-s-async-timeout)) is most likely still executing. Re-check periodically instead.
3. Only when `RecommendedAction` actually suggests recovering — e.g. `State` is `CRASHED` (`RETRY:`) or `PORT_OCCUPIED` (`CHECK CONFIGURATION:`) — act on it: `uaip_execute(CommandName="UAIP.Editor.Workspace.RestartEditor")` handles a clean restart for you.
4. If MCP itself is unresponsive (not just the editor), restart only the bridge process; the editor can stay running.
5. Only as an absolute last resort, manually `Stop-Process` the specific editor PID after closing the AI client — and only after `uaip_get_editor_status` has ruled out `UNRESPONSIVE`.

## The bridge executable does not start (Windows blocked it)

`uaip-mcp-bridge.exe` is **not code-signed**, so Windows can refuse or warn about it. Symptoms: the AI client reports that the MCP server failed to start, SmartScreen asks for confirmation, or `install` / `repair` stops at its self-check (exit code 5) and prints the same guidance.

| Cause | What to do |
|---|---|
| **Mark of the Web** — a file downloaded in a browser carries a "downloaded from the internet" mark, and extracting the zip passes it on to the executable | First verify the download (see [Verify the download](installation.md#verify-the-download): the sha256 on the release page and `gh attestation verify`). Then open the zip's file properties and choose **Unblock** before extracting, or run `Unblock-File -LiteralPath "<path>\uaip-mcp-bridge.exe"`. The bridge never removes the mark itself |
| **Smart App Control** — on a PC where it is on, an executable that is not signed or not known to Microsoft can be refused outright. It cannot be turned off for one file | Either build the executable yourself from the tagged source (`cargo build --release --locked`; a file you built carries no download mark), or turn Smart App Control off in Windows Security > App & browser control > Smart App Control settings. Turning it off cannot be undone without reinstalling Windows, so decide this yourself. "Evaluation" mode may switch itself on later |
| **sha256 or attestation does not match** | Do not run the file. Download it again from the release page; if it still does not match, report it |

## `install` / `repair` stopped with an exit code

Nothing is changed unless the report says so. The reason is printed above the exit.

| Exit | Meaning | Fix |
|---|---|---|
| 0 | Success (also a `--dry-run` that only showed the plan) | — |
| 1 | Unexpected failure | Read the message; report it if it is not clear |
| 2 | A missing argument or precondition: no `.uproject` (or several), no UAIP plugin found (or several in one layer), no deploy target to `repair`, an unsafe target (a link, overlapping the plugin, `Plugins` or project folder, or not a bridge), or a folder that cannot be written | Pass `--project` / `--dest`. For a link target, remove only the link. For a folder that cannot be written (an engine under `Program Files`), run as administrator or pass a writable `--dest` |
| 3 | No confirmation: the input is not a terminal and `--yes` was not given, or you answered N | Run it in a terminal, or pass `--yes` |
| 4 | A bridge is running from the deploy target, or a process that might be one cannot be inspected (its PID is shown) | Close the AI client (and anything the message names), then run it again |
| 5 | Failed midway: the executable could not be placed or did not start (the old one is restored), or the clean-up stopped partway | Read the list of what was removed and what remains. If the executable did not start, see the section above |

See [Installation](installation.md) for the options.
