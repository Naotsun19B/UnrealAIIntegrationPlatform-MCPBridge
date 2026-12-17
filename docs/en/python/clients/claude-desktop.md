**[日本語](../../../ja/python/clients/claude-desktop.md)** | [Back to Installing the Python bridge](../installation.md)

# Claude Desktop

> This page is for the **Python bridge** (1.x), the recommended bridge for UAIP 1.3.x and earlier. For the new bridge that starts with UAIP 2.0.0, see [the page for it](../../clients/claude-desktop.md).

Claude Desktop is the standalone desktop chat app. MCP support is via `claude_desktop_config.json`.

---

## Config file location

| OS | Path |
|---|---|
| Windows | `%APPDATA%\Claude\claude_desktop_config.json` |
| macOS | `~/Library/Application Support/Claude/claude_desktop_config.json` |

If the file doesn't exist, create it.

---

## Configuration

Paste the snippet the installer printed:

```json
{
  "mcpServers": {
    "uaip-MyGame": {
      "command": "C:/Projects/MyGame/Plugins/UAIPMCPBridge/.venv/Scripts/python.exe",
      "args": [
        "C:/Projects/MyGame/Plugins/UAIPMCPBridge/thin_proxy.py"
      ],
      "env": {
        "UAIP_UE_EDITOR_PATH": "C:/Program Files/Epic Games/UE_5.8/Engine/Binaries/Win64/UnrealEditor.exe",
        "UAIP_UPROJECT_PATH":  "C:/Projects/MyGame/MyGame.uproject"
      }
    }
  }
}
```

- Replace `uaip-MyGame` with your own server key
- Use **absolute paths with forward slashes** in JSON
- `command` points at the venv Python the installer created, so a system-wide Python on `PATH` is not required

Save the file and **quit Claude Desktop completely** (system tray → Quit), then relaunch.

---

## AI usage guides

Claude Desktop doesn't have a per-project rules system. You have two options:

- **Inline**: paste the content of `Plugins/UAIPMCPBridge/install/guides/usage.md` at the start of each conversation
- **System prompt** (Claude Pro / Team): set a project-wide custom instruction containing the usage guidelines

The CLI-based [Claude Code](claude-code.md) handles this better. Consider it if you do a lot of UAIP work.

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
| Server icon is red | Click it to see the stderr from `thin_proxy.py`. Common cause: Python not on `PATH` — use the absolute `python.exe` path |
| AI doesn't know about UAIP commands | The usage guides aren't loaded. Paste `usage.md` inline at the start of the conversation |

See [Troubleshooting](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/troubleshooting.md) for the full error code reference.
