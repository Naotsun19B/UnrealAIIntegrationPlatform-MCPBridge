**[English](../../en/python/README.md)** | [README に戻る](../overview.md)

# Python 版の Bridge（1.x）

Python で書かれた MCP Bridge です。**UAIP 1.3.x 以前では、こちらを推奨します。** UAIP 2.0.0 からは、[新しい Bridge](../overview.md) に置き換わります。

## ダウンロード

**[MCP Bridge (Python) 1.3.1](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases/tag/MCPBridge-v1.3.1)** — `UAIP-MCPBridge-1.3.1.zip`

以前の版は [Releases](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases) に、`MCPBridge-v<X.Y.Z>` のタグで置いています。1.3.1 までの版は UAIP のドキュメントリポジトリで公開したもので、中身を変えずにここへ移しました。

## ドキュメント

| ドキュメント | 内容 |
|---|---|
| [インストール](installation.md) | 前提条件・インストーラ・サーバーキー・登録 |
| &nbsp;&nbsp;↳ [Claude Code](clients/claude-code.md) / [Codex CLI](clients/codex.md) / [Claude Desktop](clients/claude-desktop.md) / [Cursor](clients/cursor.md) / [Windsurf](clients/windsurf.md) / [Copilot](clients/copilot.md) | クライアントごとの設定と動作確認 |
| [使い方](usage.md) | シナリオ・ゲストモード・エディタの状態・タイムアウト・リロード |
| [設定](configuration.md) | `config.json` の全キー |
| [トラブルシューティング](troubleshooting.md) | 起動・インストール・接続の問題 |
| [変更履歴](changelog.md) | 版ごとの変更点 |

プラグイン本体（コマンド・Capability・安全性）の説明は、[プラグインのドキュメントリポジトリ](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/overview.md) にあります。

## ソースコードとライセンス

zip には、Python 版の Bridge のソースコード一式が入っています。このリポジトリに置いているのは、Python 版のドキュメントとリリースだけです（ここにある Rust のコードは新しい Bridge のものです）。Python 版は MIT License で提供し、その本文は zip に入っています。
