**[English](../en/development.md)** | [README に戻る](overview.md)

# 開発

## ビルド

```
cargo build --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

ツールチェーンの版は `rust-toolchain.toml` で固定しています。対応するのは Windows（x86_64）だけです。

自分で使う実行ファイルは `cargo build --release --locked` でビルドします。`target/release/uaip-mcp-bridge.exe` に出力されます。

## リリース

タグ `v<major>.<minor>.<patch>[-<pre-release>]` を push すると、`.github/workflows/release.yml` が動きます。`cargo build --release --locked` で実行ファイルをビルドし、ビルドしたマシンのパスが残っていないことを確かめ、アーカイブ（実行ファイル・`compatibility.json`・`config.json.example`・`LICENSE`・`THIRD-PARTY-LICENSES.html`・`README.txt`）を作り、sha256 と一緒に公開します。リポジトリが公開されている間は、GitHub の artifact attestation も付けます：

```
gh attestation verify <archive>.zip --repo Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge
```

実行ファイルはコード署名されていません。`dist/README.zip.txt`（`README.txt` として同梱）で、Windows の Smart App Control とダウンロードの確認方法を説明しています。

## ドキュメント

`README.md` と `docs/en/` は英語、`docs/ja/` は日本語で、日本語の入口は `docs/ja/overview.md` です。両方の言語を同じコミットで直し、コミットの前に `python tools/private_scan.py` を実行してください。
