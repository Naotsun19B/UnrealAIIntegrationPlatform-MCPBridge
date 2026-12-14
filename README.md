# UnrealAIIntegrationPlatform-MCPBridge

MCP bridge for the Unreal AI Integration Platform plugin.

The bridge is a single Rust executable that speaks MCP over stdio and forwards tool calls
to the UAIP HTTP server running inside the Unreal Editor.

## Building

```
cargo build --locked
cargo fmt --check
cargo clippy --locked -- -D warnings
```

The toolchain is pinned by `rust-toolchain.toml`. Only Windows (x86_64) is supported.

## Releases

Pushing a tag `v<major>.<minor>.<patch>[-<pre-release>]` runs `.github/workflows/release.yml`.
It builds the executable with `cargo build --release --locked`, checks that no build-machine
path remains in it, packs the archive (executable, `compatibility.json`, `config.json.example`,
`LICENSE`, `THIRD-PARTY-LICENSES.html`, `README.txt`), and publishes the archive, its sha256 and
a GitHub artifact attestation. The executable is not code-signed; `dist/README.zip.txt` (shipped
as `README.txt`) explains Windows Smart App Control and how to verify a download:

```
gh attestation verify <archive>.zip --repo Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge
```
