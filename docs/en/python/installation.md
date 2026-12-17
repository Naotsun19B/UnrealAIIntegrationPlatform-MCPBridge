**[日本語](../../ja/python/installation.md)** | [Back to the Python bridge](README.md)

# Installing the Python bridge

> This page is for the **Python bridge** (1.x), the recommended bridge for UAIP 1.3.x and earlier. For the new bridge that starts with UAIP 2.0.0, see [Installation](../installation.md).

The MCP Bridge is the recommended transport for AI client integration. A thin Python proxy (`thin_proxy.py`) sits between the AI client and the UE Editor, translating MCP tool calls into UAIP HTTP requests internally. The AI client ↔ Bridge link is MCP over stdio; the Bridge ↔ UE Editor link is loopback HTTP.

If you only want the shortest path to a working setup, see [Quickstart](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/quickstart.md).

> The MCP Bridge is distributed **separately from the plugin** as `UAIP-MCPBridge-<version>.zip` on the [Releases](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases) page of this repository. Per Fab packaging rules, it is not bundled with the plugin itself. A single zip works for every supported UE version.

> **Since UAIP 1.2.0**: the bridge verifies the editor's identity — via [instance proof](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/security.md#instance-proof) — before attaching a role token's credential to a request, on the first request of a new connection and again after any reconnect, restart, or config reload. This needs no setup of its own, but it does mean `uproject_path` (already unconditionally required in `config.json`, see [Configuration](configuration.md#configjson)) is also what the bridge reads the per-launch secret file under; a role configured with `role_token` / `role_name` genuinely needs it correct, not just present.

## Prerequisites

- The UAIP plugin is placed under your project's `Plugins` folder (or the engine's `Engine/Plugins` folder). The installer finds it by the file `UnrealAIIntegrationPlatform.uplugin`, so the name of the folder that contains it does not matter
- The **UnrealAIIntegrationPlatform** plugin is enabled in the UE project
- Python 3.10 or newer is installed and available on `PATH`
- One of the supported AI clients (Claude Code, Codex CLI, Claude Desktop, Cursor, Windsurf, GitHub Copilot)

## Step 1 — Download and extract the Bridge zip

Download `UAIP-MCPBridge-<version>.zip` from the [Releases](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases/tag/MCPBridge-v1.3.1) page of this repository and extract it anywhere — for example, a temporary `Downloads/UAIPMCPBridge/` folder. The extracted layout is the **installer source**, not the final deployment location.

> **Extract the zip outside the deploy target.** Use a folder such as `Downloads`, not the project's or the engine's `Plugins` folder. The zip's top-level folder is `UAIPMCPBridge/`, so extracting it into `Plugins` places it exactly on the deploy target. See [Running the installer from the deploy target](#running-the-installer-from-the-deploy-target) below.

## Step 2 — Run the installer

From the extracted folder, run `install/install.ps1` (Windows) or `install/install.cmd` (wrapper for restricted PowerShell execution policy):

```powershell
.\install\install.ps1
```

The installer is **interactive** when called without arguments: it asks whether to deploy as a project plugin sibling or an engine plugin sibling, then prompts for the corresponding path.

| Choice | Prompt | Deploys to |
|---|---|---|
| `1` Project install | `.uproject` path | `<Project>/Plugins/UAIPMCPBridge/` |
| `2` Engine install | Engine root | `<Engine>/Engine/Plugins/.../UAIPMCPBridge/` |

You can skip the prompts by passing the path directly:

```powershell
.\install\install.ps1 -ProjectPath "C:\Projects\MyGame\MyGame.uproject"
.\install\install.ps1 -EnginePath  "C:\Program Files\Epic Games\UE_5.8"
```

The installer searches `<Project>/Plugins` (project install) or `<Engine>/Engine/Plugins` (engine install) for `UnrealAIIntegrationPlatform.uplugin`. If the plugin lives elsewhere (for example under a directory listed in `AdditionalPluginDirectories`), or if more than one copy is found, pass the folder that directly contains that file. The bridge is then deployed next to that folder, as `<folder>/../UAIPMCPBridge/`:

```powershell
.\install\install.ps1 -UAIPPluginDir "C:\Projects\MyGame\Plugins\UnrealAIIntegrationPlatform"
```

On macOS / Linux (and Git Bash), `install.sh` takes `--uaip-plugin-dir "<folder>"` instead.

What the installer does:

| Step | Action |
|---|---|
| 1 | Locate the UAIP plugin (by `UnrealAIIntegrationPlatform.uplugin`, whatever the folder is called; or the folder you passed with `-UAIPPluginDir`) and resolve the deploy target |
| 2 | Copy bridge files into `<UAIP-parent>/UAIPMCPBridge/` |
| 3 | Verify Python 3.10+ is available |
| 4 | Create a Python virtual environment at `<bridge-root>/.venv/` |
| 5 | `pip install -r requirements.txt` into the venv |
| 6 | Write a default `<bridge-root>/config.json` |
| 7 | Print an MCP client registration snippet with auto-detected paths |

Once finished, the bridge lives at `<UAIP-parent>/UAIPMCPBridge/` (sibling to `UnrealAIIntegrationPlatform/`) and the venv Python is at `<bridge-root>/.venv/Scripts/python.exe` (Windows) or `<bridge-root>/.venv/bin/python` (macOS / Linux).

If the installer refuses to deploy ("The deployment was refused (exit N)"), nothing was deleted; see [Troubleshooting](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/troubleshooting.md) for each exit code.

### Running the installer from the deploy target

Which installer you run decides whether the result is an update or a repair:

| What you run | Result |
|---|---|
| The installer from a **freshly extracted zip, outside** the deploy target | A deploy or an **update**: the bridge files are replaced with the ones in that zip |
| The installer already **deployed** at `<bridge-root>/install/` (1.3.0 and later) | A **repair**. It prints "Repair mode: ...", keeps the deployed files, and rebuilds only `.venv/` and `config.json` (existing settings are kept). It does not update the bridge |
| An installer from a zip extracted **inside** `Plugins`, so that the package and the deploy target contain one another | Refused (exit 15). Extract the zip outside the deploy target and run it from there |

To move to a newer release, always extract the new zip outside the deploy target and run its installer. Do not extract a new zip over the deployed bridge: that leaves files of the old release behind and never rebuilds the venv.

> **Warning for the 1.2.0 installer**: it has no such protection. Run from inside the deploy target, it deletes its own files. Always run the 1.2.0 installer from outside.

> **Updating an existing install by hand?** Step 6 — adding newly introduced `config.json` keys and migrating values a previous installer left behind — only runs through the installer script. If you update the bridge by manually copying the new files over an existing deployment instead of re-running `install.ps1` / `install.sh`, `config.json` is left exactly as it was: new keys are not added and nothing is migrated. To bring `config.json` up to date, extract the new release zip outside the deploy target and run its installer (see [Step 2](#step-2--run-the-installer) above), or diff it against `config.json.example` by hand. Re-running the installer that is already deployed inside the bridge is a repair, not an update: it keeps the deployed files and your `config.json` settings.

## Step 3 — Pick an MCP server key

The server key is how this bridge instance is identified in your AI client's config. The installer chooses a sensible default and prints it; the value below is for reference if you need to pick a different one.

| Plugin location | Key format | Example |
|---|---|---|
| Project plugin (bridge under `<Project>/Plugins/`) | `uaip-<ProjectName>` | `uaip-MyGame` |
| Engine plugin (bridge under `<Engine>/Engine/Plugins/`) | `uaip-<engine-folder>` | `uaip-UE_5.8` |

Any unique name works — the key only affects how the AI client lists the server.

## Step 4 — Register the MCP server in your AI client

The installer printed a JSON snippet with the venv Python path and auto-detected `UAIP_UE_EDITOR_PATH` / `UAIP_UPROJECT_PATH`. Paste it as-is into your client's config file.

```json
{
  "mcpServers": {
    "<key>": {
      "command": "<bridge-root>/.venv/Scripts/python.exe",
      "args":    ["<bridge-root>/thin_proxy.py"],
      "env": {
        "UAIP_UE_EDITOR_PATH": "<absolute path to UnrealEditor.exe>",
        "UAIP_UPROJECT_PATH":  "<absolute path to your.uproject>"
      }
    }
  }
}
```

> The installer puts the venv Python in `command` so MCP clients do not need a system-wide Python on `PATH`.

Pick your client and follow its dedicated page for the file location and per-client conventions:

| Client | Page | Notes |
|---|---|---|
| **Claude Code** (CLI / VS Code extension) | [claude-code.md](clients/claude-code.md) | Best support; `.mcp.json` per project or `~/.claude.json` global |
| **Codex CLI** | [codex.md](clients/codex.md) | OpenAI's official CLI. `~/.codex/config.toml` (TOML) |
| **Claude Desktop** | [claude-desktop.md](clients/claude-desktop.md) | `claude_desktop_config.json` |
| **Cursor** | [cursor.md](clients/cursor.md) | `~/.cursor/mcp.json` or `.cursor/mcp.json` |
| **Windsurf** | [windsurf.md](clients/windsurf.md) | `~/.codeium/windsurf/mcp_config.json` |
| **GitHub Copilot (VS Code)** | [copilot.md](clients/copilot.md) | `.vscode/mcp.json` |

Each per-client page has the exact config JSON, the deployment of the AI usage guides under `<bridge-root>/install/guides/`, and the verification step ("ask the AI to run HealthCheck").

Full installer / paths reference: `<bridge-root>/install/SETUP.md` (deployed alongside the bridge).
