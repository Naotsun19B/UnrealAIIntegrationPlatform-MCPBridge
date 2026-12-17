**[日本語](../../ja/clients/claude-desktop.md)** | [Back to Installation](../installation.md)

# Claude Desktop

Claude Desktop is the standalone desktop chat app. MCP support is via `claude_desktop_config.json`.

> [!NOTE]
> **Trying a release candidate with UAIP 1.3.x?** The folder is the one you passed to `--dest` (for example `Plugins/UAIPMCPBridgeRust/`), not `Plugins/UAIPMCPBridge/` as in the examples below. UAIP 1.3.x does not ship the usage guides, so `uaip_read_guide` only tells the AI to go on without them: **keep the guide files you have and the instructions that point at them**. What this page says about deleting them applies to UAIP 2.0.0 and later.

---

## Config file location

| OS | Path |
|---|---|
| Windows | `%APPDATA%\Claude\claude_desktop_config.json` |
| macOS | `~/Library/Application Support/Claude/claude_desktop_config.json` |

If the file doesn't exist, create it.

---

## Configuration

Paste the snippet `install` printed:

```json
{
  "mcpServers": {
    "uaip-MyGame": {
      "command": "C:/Projects/MyGame/Plugins/UAIPMCPBridge/uaip-mcp-bridge.exe",
      "env": {
        "UAIP_UE_EDITOR_PATH": "C:/Program Files/Epic Games/UE_5.9/Engine/Binaries/Win64/UnrealEditor.exe",
        "UAIP_UPROJECT_PATH":  "C:/Projects/MyGame/MyGame.uproject"
      }
    }
  }
}
```

- Replace `uaip-MyGame` with your own server key
- Use **absolute paths with forward slashes** in JSON
- `command` is the bridge executable itself; no Python or other runtime is needed. `install` finds the editor from the project's `EngineAssociation` and writes it to `editor_path` in `config.json`, so `UAIP_UE_EDITOR_PATH` in the snippet is optional (it overrides `config.json`); add it, or set `editor_path`, if `install` said it found no editor (not needed in guest mode)

Save the file and **quit Claude Desktop completely** (system tray → Quit), then relaunch.

---

## AI usage guides

The usage guides ship inside the plugin, and the bridge serves them through the `uaip_read_guide` tool: the AI reads the index (`Name: "index"`) and then only the guide a task needs. The bridge's own instructions already tell the AI to do this, so there is nothing to copy or paste into the conversation or a custom instruction. Copies of the guides made for an earlier bridge (`Plugins/UAIPMCPBridge/install/guides/`, `usage.md`, `.cursor/uaip/guides/` and so on) are no longer updated by anything, and `check-guides` no longer exists; delete them, and remove any instruction that points at them.

---

## Verification

1. Quit and relaunch Claude Desktop
2. In a new chat, the bottom of the input box should show **🔌 1 MCP server connected**
3. Ask: **"Run a UAIP HealthCheck."**
4. First call launches the editor (30–60 s); subsequent calls are fast

---

## Troubleshooting

| Symptom | Fix |
|---|---|
| 🔌 shows 0 servers | Config file path or JSON syntax error. Validate JSON, restart Claude Desktop |
| Server icon is red | Click it to see the stderr. Run `<path-to>/uaip-mcp-bridge.exe version` directly: if it does not start, Windows may have blocked it (see [Troubleshooting](../troubleshooting.md#the-bridge-executable-does-not-start-windows-blocked-it)); otherwise check the `command` path |
| AI doesn't know about UAIP commands | Ask it to read the guide index with `uaip_read_guide` (UAIP 2.0.0 and later), or to start with `uaip_list_commands` |

See [Troubleshooting](../troubleshooting.md) for the full error code reference.
