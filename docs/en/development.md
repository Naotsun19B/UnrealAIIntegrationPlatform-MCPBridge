**[日本語](../ja/development.md)** | [Back to README](../../README.md)

# Development

## Building

```
cargo build --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The toolchain is pinned by `rust-toolchain.toml`. Only Windows (x86_64) is supported.

For an executable to use yourself, build with `cargo build --release --locked`; it is written to `target/release/uaip-mcp-bridge.exe`.

## Releases

Pushing a tag `v<major>.<minor>.<patch>[-<pre-release>]` runs `.github/workflows/release.yml`. It builds the executable with `cargo build --release --locked`, checks that no build-machine path remains in it, packs the archive (executable, `compatibility.json`, `config.json.example`, `LICENSE`, `THIRD-PARTY-LICENSES.html`, `README.txt`), and publishes the archive and its sha256. While the repository is public, it also publishes a GitHub artifact attestation:

```
gh attestation verify <archive>.zip --repo Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge
```

The executable is not code-signed. `dist/README.zip.txt` (shipped as `README.txt`) explains Windows Smart App Control and how to verify a download.

## Documentation

`README.md` and `docs/en/` are in English; `docs/ja/` is in Japanese, with `docs/ja/overview.md` as its entry page. Change both languages in the same commit, and run `python tools/private_scan.py` before you commit.
