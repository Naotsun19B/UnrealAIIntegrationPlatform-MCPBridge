**[日本語](../../ja/python/README.md)** | [Back to README](../../../README.md)

# Python bridge (1.x)

The MCP bridge written in Python. **It is the recommended bridge for UAIP 1.3.x and earlier.** The [new bridge](../../../README.md) replaces it with UAIP 2.0.0.

## Download

**[MCP Bridge (Python) 1.3.1](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases/tag/MCPBridge-v1.3.1)** — `UAIP-MCPBridge-1.3.1.zip`

Older versions are on the [Releases](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases) page, under the tags `MCPBridge-v<X.Y.Z>`. Versions 1.3.1 and earlier were first published in the UAIP documentation repository and moved here unchanged.

## Documentation

| Document | Description |
|---|---|
| [Installation](installation.md) | Prerequisites, the installer, the server key, and registration |
| &nbsp;&nbsp;↳ [Claude Code](clients/claude-code.md) / [Codex CLI](clients/codex.md) / [Claude Desktop](clients/claude-desktop.md) / [Cursor](clients/cursor.md) / [Windsurf](clients/windsurf.md) / [Copilot](clients/copilot.md) | Configuration and verification per client |
| [Usage](usage.md) | Scenarios, guest mode, editor status, timeouts, reloading |
| [Configuration](configuration.md) | Every key of `config.json` |
| [Troubleshooting](troubleshooting.md) | Startup, installation and connection problems |
| [Changelog](changelog.md) | What changed in each version |

The plugin itself (commands, capabilities, safety) is documented in the [plugin documentation repository](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document).

## Source code and license

The zip contains the whole source code of the Python bridge. This repository holds only its documentation and its releases; the Rust code here is the new bridge. The Python bridge is provided under the MIT License, whose text is in the zip.
