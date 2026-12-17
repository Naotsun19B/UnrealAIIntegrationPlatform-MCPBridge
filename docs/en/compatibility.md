**[日本語](../ja/compatibility.md)** | [Back to README](../../README.md)

# Compatibility

Which UAIP version each bridge works with, what is limited with UAIP 1.3.x, and what differs from the Python bridge.

## Versions

| Bridge | UAIP 1.3.x | UAIP 2.0.0 and later |
|---|---|---|
| **Python bridge 1.3.x** ([download](python/README.md)) | **Recommended** | Replaced by this bridge |
| **This bridge, release candidates** (`2.0.0-rc.*`) | Can be tried | Refused; install the official version |
| **This bridge, 2.0.0** (not released yet) | Not supported | **Required** |

- Release candidates accept UAIP **1.3.0 and later**. With an older UAIP, update the plugin first.
- `uaip-mcp-bridge.exe version` shows the UAIP versions the executable accepts.
- Windows (x64) only. One zip works for every supported Unreal Engine version.

### Verified combination

`2.0.0-rc.2` was checked against **UAIP 1.3.1 on Unreal Engine 5.9** on 2026-12-17: `install --dest` next to a Python bridge (whose files stayed unchanged), launching the editor on the first call, HealthCheck, listing and describing commands, capturing an image, running a scenario, restarting and shutting down the editor. Every tool except `uaip_read_guide` worked. Other combinations have not been checked with this release candidate.

## Limits with UAIP 1.3.x

### Usage guides

`uaip_read_guide` returns the guides that ship inside the plugin, and UAIP 1.3.x does not ship them. With UAIP 1.3.x the tool therefore returns no guide: the call succeeds, and the answer (`GuidesShipped: false` and a `Message`) tells the AI that this is expected and that it can go on without the guides. `2.0.0-rc.2` and earlier return an error instead. The other tools are not affected.

`install` tells you to switch your AI instructions to `uaip_read_guide`. That does not apply to UAIP 1.3.x.

Until UAIP 2.0.0, keep using the guides the Python bridge's installer deployed (for example `~/.claude/uaip/guides/`), and keep the lines that point to them in your AI instructions. This is one more reason to leave the Python bridge installed.

### Responses already have the 2.0.0 shape

The release candidates already contain the response changes planned for UAIP 2.0.0. If you have scripts or AI instructions that read the bridge's own responses, check the next section.

## Differences from the Python bridge

| | Python bridge 1.3.x | This bridge |
|---|---|---|
| Runtime | Python 3.10 or newer and a `.venv` | None; a single executable |
| Installer | `install.ps1` / `install.sh` / `install.cmd` | `install` / `repair` of the executable |
| Registration | Python in `command`, `thin_proxy.py` in `args` | The executable in `command`, no `args` |
| Editor path | Passed to the installer or asked for | Found through the project's `EngineAssociation` |
| Usage guides | Copied into your home or project folder | Read with `uaip_read_guide` (UAIP 2.0.0 and later) |
| Responses the bridge creates itself (for example, `ShutdownEditor` when no editor is running) | The values are in both `Result` and `Data` | Only in `Result` |
| Keys of inlined artifacts | snake_case (`artifact_id`) | PascalCase (`ArtifactId`) |
| `RestartEditor` refused by the editor | `Remedy` is copied into the result | The guidance is in `ErrorMessage` |
| `uaip_reload_config` while the editor is starting | Not refused for that reason | Refused with `TooManyRequests` or `NotAllowed`, and a `DeclineReason` |
| `allow_reload_bridge_code` | Reloads the bridge's Python code | Accepted and ignored |

The plugin's [Changes coming in 2.0.0](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/en/upcoming-2.0.md) lists all changes with their migration steps.
