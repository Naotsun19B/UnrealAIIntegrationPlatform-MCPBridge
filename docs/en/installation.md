**[日本語](../ja/installation.md)** | [Back to README](../../README.md)

# Installation

How to verify the download, install the bridge, register it in your AI client, update it, and go back to the Python bridge.

> [!IMPORTANT]
> **This bridge is a release candidate.** The official version starts with UAIP 2.0.0. With UAIP 1.3.x, the recommended bridge is still the Python one ([Connection Methods](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/connections.md)). Read [Compatibility](compatibility.md) first.

---

## Trying the release candidate next to the Python bridge

Follow this section if you already use the Python bridge with UAIP 1.3.x. The steps further down explain each part in detail.

> [!WARNING]
> **Always pass `--dest`.** Without it, `install` deploys to `Plugins/UAIPMCPBridge/`, the folder of the Python bridge, and cleans up the Python bridge's files (`.venv`, `thin_proxy.py` and so on). With another folder, the Python bridge stays as it is and you can go back at any time.

1. [Download and verify the zip](#step-1--download-and-verify-the-bridge-zip), and extract it outside the `Plugins` folder.
2. Show the plan. Nothing is changed yet. Check that the deploy target is the new folder:

   ```powershell
   .\uaip-mcp-bridge.exe install --project "C:\Projects\MyGame\MyGame.uproject" --dest "C:\Projects\MyGame\Plugins\UAIPMCPBridgeRust" --dry-run
   ```

3. Run the same command without `--dry-run`. `install` may print that copies of the usage guides are no longer used and that your instructions should point at `uaip_read_guide`. **Do not follow that with UAIP 1.3.x**: the plugin does not ship the guides yet ([details](compatibility.md#usage-guides)).
4. Keep a copy of the current UAIP entry in your AI client's configuration. Then **replace** its contents (`command`, `args`, `env`) with those of the snippet `install` printed, and keep the entry's name. Do not register both bridges for one project: only one bridge at a time can launch and manage the editor.
5. If you changed settings in `Plugins/UAIPMCPBridge/config.json` (a port, a role and so on), set the same values in the new folder's `config.json`. They are not copied.
6. Restart the AI client, and ask it to run a UAIP HealthCheck.

### Going back to the Python bridge

1. Close the AI client.
2. Put back the entry you saved in step 4.
3. Start the AI client again. Once it works, you can delete `Plugins/UAIPMCPBridgeRust/`.

### When you move to UAIP 2.0.0

UAIP 2.0.0 refuses release candidates of the bridge. Install the official 2.0.0 version of the bridge together with the plugin.

---

The sections below explain each step in detail.

## Prerequisites

- The UAIP plugin is placed under your project's `Plugins` folder (or the engine's `Engine/Plugins` folder). `install` finds it by the file `UnrealAIIntegrationPlatform.uplugin`, so the name of the folder that contains it does not matter
- The **UnrealAIIntegrationPlatform** plugin is enabled in the UE project
- One of the supported AI clients (Claude Code, Codex CLI, Claude Desktop, Cursor, Windsurf, GitHub Copilot)

## Step 1 — Download and verify the Bridge zip

Download the bridge zip from [Releases](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases) and check it before you extract it.

### Verify the download

- **sha256**: the release page publishes the sha256 of the zip next to the zip. Compare it with `Get-FileHash <archive>.zip -Algorithm SHA256`.
- **Attestation**: a zip released while this repository is public carries a GitHub artifact attestation that ties it to the workflow run that built it. `2.0.0-rc.2` and earlier were built before the repository was public and have none; check their sha256 only. With the GitHub CLI:

  ```powershell
  gh attestation verify <archive>.zip --repo Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge
  ```

- **Mark of the Web**: a file downloaded in a browser carries a "downloaded from the internet" mark, and extracting the zip passes the mark on to the executable. After you have verified the sha256 and the attestation, open the zip's file properties and choose **Unblock** before extracting, or run `Unblock-File` on the executable.
- **Smart App Control**: the executable is **not code-signed**, so Windows Smart App Control may refuse to start it. Smart App Control cannot be turned off for one file: it is on or off for the whole PC. If it blocks the bridge, either build the executable yourself from the tagged source with `cargo build --release --locked` (a file you built is not marked as downloaded), or turn Smart App Control off in Windows Security > App & browser control > Smart App Control settings. Turning it off cannot be undone without reinstalling Windows, so decide this yourself. `install` and `repair` print this guidance when they see the mark or Smart App Control; they never remove the mark for you. See also [Troubleshooting](troubleshooting.md#the-bridge-executable-does-not-start-windows-blocked-it).

Extract the zip anywhere outside your project's and engine's `Plugins` folders (for example `Downloads`). The extracted folder is only the source of the `install` command, not the final location.

## Step 2 — Run `install`

From the extracted folder:

```powershell
.\uaip-mcp-bridge.exe install --project "C:\Projects\MyGame\MyGame.uproject"
```

`install` copies `uaip-mcp-bridge.exe` and `compatibility.json` into the deploy target, creates `config.json` (an existing `config.json` is merged and your values are kept), and prints an MCP client registration snippet. It prints a plan first and asks `y/N` when something would be replaced or removed.

| Option | Meaning |
|---|---|
| `--project <.uproject>` | The project to install for. Without it, `install` walks up from the current directory to the first `.uproject` (it stops if one folder holds several). With neither, it asks you to pass `--project` |
| `--dest <folder>` | The deploy target. The default is `UAIPMCPBridge/` next to the UAIP plugin folder: `<Project>/Plugins/UAIPMCPBridge/` for a UAIP in the project, `Engine/Plugins/Marketplace/UAIPMCPBridge/` for a UAIP in the engine |
| `--dry-run` | Show the plan only. Nothing is changed |
| `--yes` | Skip the confirmation (needed when the input is not a terminal, such as in a script) |

`install` stops and asks for `--dest` when no UAIP plugin is found, or when more than one is found in the same layer. It also stops, without deleting anything, when the target is a link (junction or symbolic link), overlaps the plugin, `Plugins` or project folder, or does not look like a bridge install. If the target cannot be written (an engine under `Program Files`, for example), run it as administrator or pass a writable `--dest`; it never raises its own privileges.

An engine-wide install shares the deploy target and `config.json` across every project. The registration snippet therefore always carries `UAIP_UPROJECT_PATH` in `env` so each registration names its own project.

#### How `install` finds the editor

`install` reads `EngineAssociation` from the `.uproject` and looks for that engine's editor. It does not scan drives.

- A version such as `5.9`: the `InstalledDirectory` under `SOFTWARE\EpicGames\Unreal Engine\<version>` in `HKEY_LOCAL_MACHINE`, then in `HKEY_CURRENT_USER`; if neither exists, `Epic Games\UE_<version>` under Program Files.
- A source build (a `{GUID}`): the entry under `SOFTWARE\Epic Games\Unreal Engine\Builds`.
- A candidate is used only when `Engine\Binaries\Win64\UnrealEditor.exe` exists in it.

When it finds the editor, `install` writes the path to `editor_path` in `config.json` only if the key is missing, `null` or an empty string. A value you set is never changed (`repair` also fills an empty `editor_path`). When it finds nothing, `install` still succeeds and prints that you should set `editor_path` in `config.json`, or the `UAIP_UE_EDITOR_PATH` environment variable, to the full path of `UnrealEditor.exe`. `--dry-run` shows the detection in its plan. The environment variable overrides `config.json`. There is no `-EnginePath` option; edit `config.json` to point at another engine.

What `install` does, in order (a new executable is placed before the old files are cleaned up, so a working bridge remains wherever it fails):

| Step | Action |
|---|---|
| 1 | Refuse, changing nothing, if a bridge is running from the deploy target (it prints the PID and asks you to close the AI client first). A process that cannot be inspected also stops it |
| 2 | Place the new executable (the old one is renamed aside, and restored on failure) |
| 3 | Start the placed executable with `version` as a self-check |
| 4 | Create or merge `config.json`; a broken one (0 bytes, not valid JSON, over 1 MiB) is moved to `config.json.broken.<time>` and recreated. If `editor_path` is missing, `null` or an empty string, it is filled with the editor that [the detection below](#how-install-finds-the-editor) found (a value you already set is never changed) |
| 5 | Remove the files of a 1.x bridge (`thin_proxy.py`, `.venv`, the old installer and so on). Only files known from the 1.x packages are removed, after the plan is shown; other files are left |
| 6 | Print guidance about the old `~/.claude/uaip/guides/` copies (see [Migrating from the 1.x bridge](#migrating-from-the-1x-bridge)) |
| 7 | Print guidance about the Mark of the Web and Smart App Control, if either applies |

### Update or repair

`repair` runs against an existing deploy target; if there is none it tells you to use `install`. To move to a newer release, extract the new zip and run its executable:

```powershell
.\uaip-mcp-bridge.exe repair --project "C:\Projects\MyGame\MyGame.uproject"
```

Close the AI client first: while a bridge is running from the target, `repair` stops and names the process. Run from the deployed executable itself, `repair` skips replacing the executable and only repairs `config.json` and cleans up. `version` shows the executable's version, its build commit, the embedded `compatibility.json`, and any difference from the deployed copy:

```powershell
.\uaip-mcp-bridge.exe version
```

Exit codes of `install`, `repair` and `version`:

| Code | Meaning |
|---|---|
| `0` | Success (including a `--dry-run` that only showed the plan) |
| `1` | Unexpected failure |
| `2` | A missing argument or precondition: no `.uproject`, several, no UAIP plugin, no deploy target to repair, an unsafe target, or a folder that cannot be written |
| `3` | No confirmation: the input is not a terminal and `--yes` was not given, or you answered N |
| `4` | A bridge is running, or a process that might be one cannot be ruled out |
| `5` | Failed midway: the executable could not be placed or did not start (the old one is restored), or the clean-up stopped partway. The report lists what was removed and what remains |

### Migrating from the 1.x bridge

> This section is for moving to **UAIP 2.0.0** with the official version. To try a release candidate with UAIP 1.3.x, do not replace the Python bridge and do not follow item 2 below: see [Trying the release candidate next to the Python bridge](#trying-the-release-candidate-next-to-the-python-bridge).

`install` / `repair` replace a 1.x deployment in place: the 1.x files are removed after the new executable is in place and has started. Then:

1. Update your MCP client registration. The 1.x snippet (a Python in `command` and a script path in `args`) no longer works; use the snippet `install` printed (Step 4). `args` is gone. `UAIP_UE_EDITOR_PATH` in `env` is no longer needed once `editor_path` is in `config.json` (`install` fills it when it can find the engine); if you keep it, it takes precedence.
2. The AI usage guides are no longer deployed. They ship inside the plugin and the bridge serves them through the `uaip_read_guide` tool. Existing copies such as `~/.claude/uaip/guides/` are not deleted (you may have edited them), but nothing updates them any more. If your AI instructions (`CLAUDE.md` or similar) point at those files, change them to say: read a guide with `uaip_read_guide`.
3. `check-guides` is gone, and the shell installers (`install.ps1`, `install.sh`, `install.cmd`) are not shipped.
4. `allow_reload_bridge_code` is accepted and ignored (the bridge now reports it in `uaip_get_editor_status`); `install` / `repair` remove it from `config.json`.

See [Changes coming in 2.0.0](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/upcoming-2.0.md) for the full list of differences.

## Step 3 — Pick an MCP server key

The server key is how this bridge instance is identified in your AI client's config. The snippet `install` prints uses `uaip`. If you already have a UAIP entry, keep its key. If you register several projects in one place, give each a different key, for example:

| Plugin location | Key format | Example |
|---|---|---|
| Project plugin (bridge under `<Project>/Plugins/`) | `uaip-<ProjectName>` | `uaip-MyGame` |
| Engine plugin (bridge under `<Engine>/Engine/Plugins/`) | `uaip-<engine-folder>` | `uaip-UE_5.9` |

Any unique name works — the key only affects how the AI client lists the server.

## Step 4 — Register the MCP server in your AI client

`install` printed a JSON snippet with the executable path and `UAIP_UPROJECT_PATH`. Paste it as-is into your client's config file.

```json
{
  "mcpServers": {
    "<key>": {
      "command": "<bridge-root>/uaip-mcp-bridge.exe",
      "env": {
        "UAIP_UPROJECT_PATH": "<absolute path to your.uproject>"
      }
    }
  }
}
```

> `install` looks for the editor from the project's `EngineAssociation` and writes it to `editor_path` in `config.json` (see [How `install` finds the editor](#how-install-finds-the-editor)). If it printed that it found none, and you do not use [guest mode](usage.md#guest-mode-connections) (`attach_only`), set `editor_path` in `config.json`, or add `"UAIP_UE_EDITOR_PATH": "<absolute path to UnrealEditor.exe>"` to `env`.

Pick your client and follow its dedicated page for the file location and per-client conventions:

| Client | Page | Notes |
|---|---|---|
| **Claude Code** (CLI / VS Code extension) | [claude-code.md](clients/claude-code.md) | Best support; `.mcp.json` per project or `~/.claude.json` global |
| **Codex CLI** | [codex.md](clients/codex.md) | OpenAI's official CLI. `~/.codex/config.toml` (TOML) |
| **Claude Desktop** | [claude-desktop.md](clients/claude-desktop.md) | `claude_desktop_config.json` |
| **Cursor** | [cursor.md](clients/cursor.md) | `~/.cursor/mcp.json` or `.cursor/mcp.json` |
| **Windsurf** | [windsurf.md](clients/windsurf.md) | `~/.codeium/windsurf/mcp_config.json` |
| **GitHub Copilot (VS Code)** | [copilot.md](clients/copilot.md) | `.vscode/mcp.json` |

Each per-client page has the exact config, how the AI reads the usage guides (the `uaip_read_guide` tool), and the verification step ("ask the AI to run HealthCheck").
