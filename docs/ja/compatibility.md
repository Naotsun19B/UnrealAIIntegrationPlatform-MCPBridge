**[English](../en/compatibility.md)** | [README に戻る](overview.md)

# 互換性

それぞれの Bridge が対応する UAIP の版、UAIP 1.3.x で使うときの制限、Python 版との違いを説明します。

## 対応する版

| Bridge | UAIP 1.3.x | UAIP 2.0.0 以降 |
|---|---|---|
| **Python 版 1.3.x**（[ダウンロード](python/README.md)） | **おすすめ** | この Bridge に置き換わります |
| **この Bridge の試験版**（`2.0.0-rc.*`） | 試せます | 接続を断られます。正式版を入れてください |
| **この Bridge の 2.0.0**（未リリース） | 対象外 | **必須** |

- 試験版は UAIP **1.3.0 以降**に接続できます。それより古い場合は、先にプラグインを更新してください。
- 実行ファイルが受け付ける UAIP の版は、`uaip-mcp-bridge.exe version` で確かめられます。
- 対応するのは Windows（x64）だけです。1 つの zip を、対応するすべての Unreal Engine の版で使えます。

### 動作を確かめた組み合わせ

2026-12-17 に、`2.0.0-rc.2` を **UAIP 1.3.1（Unreal Engine 5.9）** で確かめました。確かめたのは、Python 版の隣への `install --dest`（Python 版のファイルは変わりません）、最初の呼び出しでのエディタの起動、HealthCheck、コマンドの一覧と詳細の取得、画像の取得、シナリオの実行、エディタの再起動と終了です。`uaip_read_guide` 以外のツールはすべて動きました。この試験版では、ほかの組み合わせは確かめていません。

## UAIP 1.3.x で使うときの制限

### AI 利用ガイド

`uaip_read_guide` はプラグインに同梱されたガイドを返しますが、UAIP 1.3.x にはガイドが同梱されていません。そのため UAIP 1.3.x では、ガイドの本文は返りません。呼び出しは成功し、「同梱されていないのは想定どおりで、ガイドなしでそのまま続けてよい」ことを AI に伝えます（`GuidesShipped: false` と `Message`）。`2.0.0-rc.2` までの版は、代わりにエラーを返します。ほかのツールには影響しません。

`install` は、AI への指示を `uaip_read_guide` に切り替えるよう案内しますが、UAIP 1.3.x には当てはまりません。

UAIP 2.0.0 までは、Python 版のインストーラが配置したガイド（`~/.claude/uaip/guides/` など）を使い続け、AI への指示にあるガイドへの参照もそのまま残してください。Python 版を残しておくことをすすめる理由の 1 つです。

### 応答は 2.0.0 の形になっています

試験版には、UAIP 2.0.0 で予定している応答の変更がすでに入っています。Bridge 自身の応答を読むスクリプトや AI への指示がある場合は、次の節を確かめてください。

## Python 版との違い

| | Python 版 1.3.x | この Bridge |
|---|---|---|
| ランタイム | Python 3.10 以降と `.venv` | 不要。単一の実行ファイル |
| インストーラ | `install.ps1`・`install.sh`・`install.cmd` | 実行ファイルの `install`・`repair` |
| 登録 | `command` に Python、`args` に `thin_proxy.py` | `command` に実行ファイル。`args` は無し |
| エディタのパス | インストーラに渡すか、聞かれて答える | プロジェクトの `EngineAssociation` から見つける |
| AI 利用ガイド | ホームやプロジェクトのフォルダへコピー | `uaip_read_guide` で読む（UAIP 2.0.0 以降） |
| Bridge 自身が作る応答（エディタが動いていないときの `ShutdownEditor` など） | `Result` と `Data` の両方に値が入る | `Result` だけ |
| インライン化した成果物のキー | snake_case（`artifact_id`） | PascalCase（`ArtifactId`） |
| エディタが断った `RestartEditor` | `Remedy` を結果にコピーする | 案内は `ErrorMessage` に入る |
| エディタの起動中の `uaip_reload_config` | そのことを理由には断らない | `TooManyRequests` か `NotAllowed` で断り、`DeclineReason` を付ける |
| `allow_reload_bridge_code` | Bridge の Python コードを再読み込みする | 受け付けて無視する |

すべての変更と移行の手順は、プラグインの [2.0.0 で変わること](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/upcoming-2.0.md) にあります。
