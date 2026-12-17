![Platform](https://img.shields.io/badge/Platform-Windows%20x64-blue)
[![License: MIT](https://img.shields.io/badge/License-MIT-green)](LICENSE)
![UAIP](https://img.shields.io/badge/UAIP-1.3.0%2B-0e1128)

**[日本語](docs/ja/overview.md)**

# UAIP MCP Bridge

The MCP bridge for the [Unreal AI Integration Platform (UAIP)](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document) plugin. It connects AI clients such as Claude Code, Codex CLI and Cursor to the Unreal Editor.

The bridge is a single Windows executable written in Rust. It speaks MCP over stdio to the AI client and forwards tool calls over loopback HTTP to the UAIP server inside the editor. It also launches the editor when one is needed. No Python or other runtime is required.

> [!IMPORTANT]
> **This bridge is a release candidate, for those who want to try it early.** The official version starts with UAIP 2.0.0.
> With UAIP 1.3.x, the recommended bridge is still the **Python bridge**: download [MCP Bridge (Python) 1.3.1](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases/tag/MCPBridge-v1.3.1) and follow [its documentation](docs/en/python/README.md).

## Which bridge should I use?

| Your situation | Bridge |
|---|---|
| UAIP 1.3.x and earlier, everyday work | [Python bridge](docs/en/python/README.md) |
| UAIP 1.3.x, and you want to try the new bridge | This bridge (release candidate), installed **next to** the Python bridge |
| UAIP 2.0.0 and later (not released yet) | This bridge (official version) |

The release candidates work with UAIP 1.3.0 and later, with some [limits](docs/en/compatibility.md#limits-with-uaip-13x).

## Try the release candidate

1. Download the zip from [Releases](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases), [verify it](docs/en/installation.md#verify-the-download), and extract it outside the `Plugins` folder.
2. Install it into **its own folder** with `--dest`. Without `--dest` it replaces the Python bridge:

   ```powershell
   .\uaip-mcp-bridge.exe install --project "C:\Projects\MyGame\MyGame.uproject" --dest "C:\Projects\MyGame\Plugins\UAIPMCPBridgeRust"
   ```

3. Keep a copy of the UAIP entry in your AI client's configuration, then replace its contents with the printed snippet.
4. Restart the AI client and ask: **"Run a UAIP HealthCheck"**.

To go back, restore the old entry. See [Installation](docs/en/installation.md) for the details.

## Documentation

| Document | Description |
|---|---|
| [Installation](docs/en/installation.md) | Verify, install, register, update, and go back to the Python bridge |
| &nbsp;&nbsp;↳ [Claude Code](docs/en/clients/claude-code.md) / [Codex CLI](docs/en/clients/codex.md) / [Claude Desktop](docs/en/clients/claude-desktop.md) / [Cursor](docs/en/clients/cursor.md) / [Windsurf](docs/en/clients/windsurf.md) / [Copilot](docs/en/clients/copilot.md) | Configuration and verification per client |
| [Usage](docs/en/usage.md) | Tools, scenarios, guest mode, editor status, timeouts, reloading |
| [Configuration](docs/en/configuration.md) | Every key of `config.json` |
| [Compatibility](docs/en/compatibility.md) | Supported UAIP versions, limits with 1.3.x, differences from the Python bridge |
| [Troubleshooting](docs/en/troubleshooting.md) | Startup, installation and connection problems |
| [Development](docs/en/development.md) | Building from source and releasing |
| **[Python bridge (1.x)](docs/en/python/README.md)** | Download, installation, usage, configuration, troubleshooting and changelog of the Python bridge |

The plugin itself (commands, capabilities, safety) is documented in the [plugin documentation repository](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document).

## Feedback

Report problems with the release candidate in [Issues](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/issues). Include the output of `uaip-mcp-bridge.exe version`, the UAIP version, the Unreal Engine version, and the AI client. Remove tokens and personal paths before you post.

## License

[MIT](LICENSE). The licenses of the libraries linked into the executable are in `THIRD-PARTY-LICENSES.html` inside the zip. The UAIP plugin is a separate product with its own license.
