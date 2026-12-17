![Platform](https://img.shields.io/badge/Platform-Windows%20x64-blue)
[![License: MIT](https://img.shields.io/badge/License-MIT-green)](../../LICENSE)
![UAIP](https://img.shields.io/badge/UAIP-1.3.0%2B-0e1128)

**[English](../../README.md)**

# UAIP MCP Bridge

[Unreal AI Integration Platform（UAIP）](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/overview.md) プラグイン用の MCP Bridge です。Claude Code・Codex CLI・Cursor などの AI クライアントを Unreal Editor につなぎます。

Rust で書かれた単一の Windows 実行ファイルです。AI クライアントとは MCP の stdio で通信し、ツールの呼び出しをループバック HTTP でエディタ内の UAIP サーバーへ転送します。必要なときはエディタの起動も行います。Python などのランタイムは要りません。

> [!IMPORTANT]
> **この Bridge は、いち早く試したい方向けの試験版（リリース候補）です。** 正式版は UAIP 2.0.0 からです。
> UAIP 1.3.x では、引き続き **Python 版の Bridge** をおすすめします。[MCP Bridge (Python) 1.3.1](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases/tag/MCPBridge-v1.3.1) をダウンロードし、[Python 版のドキュメント](python/README.md) に従ってください。

## どちらの Bridge を使うか

| 状況 | Bridge |
|---|---|
| UAIP 1.3.x 以前を普段の作業で使う | [Python 版](python/README.md) |
| UAIP 1.3.x で、新しい Bridge を試したい | この Bridge（試験版）。Python 版と**別のフォルダ**に入れます |
| UAIP 2.0.0 以降（未リリース） | この Bridge（正式版） |

試験版は UAIP 1.3.0 以降で動きますが、いくつか[制限](compatibility.md#uaip-13x-で使うときの制限)があります。

## 試験版を試す

1. [Releases](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases) から zip をダウンロードし、[確認](installation.md#ダウンロードの確認)してから、`Plugins` フォルダの外に展開します。
2. `--dest` を付けて、**専用のフォルダ**にインストールします。`--dest` を付けないと、Python 版が置き換わります：

   ```powershell
   .\uaip-mcp-bridge.exe install --project "C:\Projects\MyGame\MyGame.uproject" --dest "C:\Projects\MyGame\Plugins\UAIPMCPBridgeRust"
   ```

3. AI クライアントの設定にある UAIP の登録を、表示されたスニペットに置き換えます。元の登録は控えておいてください。
4. AI クライアントを再起動し、**「UAIP の HealthCheck を実行して」** と頼みます。

元に戻すときは、控えておいた登録に戻します。詳しくは [インストール](installation.md) を参照してください。

## ドキュメント

| ドキュメント | 内容 |
|---|---|
| [インストール](installation.md) | 確認・インストール・登録・更新・Python 版への戻し方 |
| &nbsp;&nbsp;↳ [Claude Code](clients/claude-code.md) / [Codex CLI](clients/codex.md) / [Claude Desktop](clients/claude-desktop.md) / [Cursor](clients/cursor.md) / [Windsurf](clients/windsurf.md) / [Copilot](clients/copilot.md) | クライアントごとの設定と動作確認 |
| [使い方](usage.md) | ツール・シナリオ・ゲストモード・エディタの状態・タイムアウト・リロード |
| [設定](configuration.md) | `config.json` の全キー |
| [互換性](compatibility.md) | 対応する UAIP の版、1.3.x での制限、Python 版との違い |
| [トラブルシューティング](troubleshooting.md) | 起動・インストール・接続の問題 |
| [開発](development.md) | ソースからのビルドとリリース |
| **[Python 版の Bridge（1.x）](python/README.md)** | Python 版のダウンロード・インストール・使い方・設定・トラブルシューティング・変更履歴 |

プラグイン本体（コマンド・Capability・安全性）の説明は、[プラグインのドキュメントリポジトリ](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/overview.md) にあります。

## フィードバック

試験版の問題は [Issues](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/issues) で知らせてください。`uaip-mcp-bridge.exe version` の出力、UAIP の版、Unreal Engine の版、AI クライアントの名前を添えてください。投稿の前に、トークンと個人のパスを取り除いてください。

## ライセンス

[MIT](../../LICENSE) です。実行ファイルに含まれるライブラリのライセンスは、zip の `THIRD-PARTY-LICENSES.html` にあります。UAIP プラグインは別の製品で、ライセンスも異なります。
