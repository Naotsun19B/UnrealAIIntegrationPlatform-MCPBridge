**[日本語](../../../ja/python/clients/windsurf.md)** | [Back to Installing the Python bridge](../installation.md)

# Windsurf

> This page is for the **Python bridge** (1.x), the recommended bridge for UAIP 1.3.x and earlier. For the new bridge that starts with UAIP 2.0.0, see [the page for it](../../clients/windsurf.md).

[Windsurf](https://codeium.com/windsurf) is Codeium's AI-first IDE. MCP support is enabled via `mcp_config.json`.

---

## Config file location

| Scope | Path |
|---|---|
| User-wide | `~/.codeium/windsurf/mcp_config.json` |

Windsurf currently only supports a single user-wide config — multiple UE projects share the same MCP server entries.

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

For multiple projects, add an entry per project under `mcpServers` with distinct keys (`uaip-GameA`, `uaip-GameB`, …).

---

## AI usage guides (`.windsurfrules`)

Windsurf reads `.windsurfrules` at the workspace root. Append the content of `usage.md`:

```powershell
Get-Content Plugins/UAIPMCPBridge/install/guides/usage.md | Add-Content .windsurfrules
```

For more context (scenarios, capabilities, etc.), repeat for the other `.md` files in the `guides/` folder.

---

## Verification

1. Restart Windsurf
2. Open the Cascade panel
3. Look for the MCP server status at the top of the panel — it should show `uaip-MyGame ✓`
4. Ask: **"Run a UAIP HealthCheck."**

---

## Troubleshooting

| Symptom | Fix |
|---|---|
| Server doesn't appear in Cascade | JSON syntax error or wrong path. Validate JSON, restart Windsurf |
| Server appears in red | Check the Windsurf logs (`~/.codeium/windsurf/logs/`) for stderr from `thin_proxy.py` |
| Tool calls succeed but the AI ignores UAIP context | `.windsurfrules` not in the workspace root, or content not appended. Re-run the `Add-Content` command |
| Editor doesn't launch | Verify `UAIP_UE_EDITOR_PATH` and `UAIP_UPROJECT_PATH` |

See [Troubleshooting](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/troubleshooting.md) for the full error code reference.
