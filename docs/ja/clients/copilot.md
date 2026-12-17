**[English](../../en/clients/copilot.md)** | [インストールに戻る](../installation.md)

# GitHub Copilot（VS Code）

VS Code の [GitHub Copilot Chat](https://docs.github.com/ja/copilot) は VS Code 1.99 以降で MCP サーバに対応しました。UAIP はワークスペースローカルのサーバとして統合します。

> [!NOTE]
> **UAIP 1.3.x で試験版を試す場合**: 配置先は、下の例の `Plugins/UAIPMCPBridge/` ではなく、`--dest` に渡したフォルダ（`Plugins/UAIPMCPBridgeRust/` など）です。また、UAIP 1.3.x にはガイドが同梱されていないので、`uaip_read_guide` は「ガイドなしでそのまま続けてよい」と AI に伝えるだけです。**今あるガイドのファイルと、それを指す指示は残してください**。このページにある、それらを削除する説明は UAIP 2.0.0 以降の話です。

---

## 設定ファイル位置

| スコープ | パス |
|---|---|
| ワークスペース | `.vscode/mcp.json`（`.vscode/settings.json` の隣） |

---

## 設定

`install` が表示したスニペットを Copilot 形式（`mcpServers` → `servers`、`type: "stdio"` 追加）に書き換えます：

```json
{
  "servers": {
    "uaip-MyGame": {
      "type": "stdio",
      "command": "C:/Projects/MyGame/Plugins/UAIPMCPBridge/uaip-mcp-bridge.exe",
      "env": {
        "UAIP_UE_EDITOR_PATH": "C:/Program Files/Epic Games/UE_5.9/Engine/Binaries/Win64/UnrealEditor.exe",
        "UAIP_UPROJECT_PATH":  "C:/Projects/MyGame/MyGame.uproject"
      }
    }
  }
}
```

> **注意**：Copilot のスキーマは `servers`（`mcpServers` ではありません）を使い、`type: "stdio"` フィールドも必要です。Claude / Cursor / Windsurf とは形式が異なるので、これらのクライアントの JSON をそのまま流用しないでください。

- `uaip-MyGame` は自分のサーバキーに置き換えてください
- パスは絶対パスを、フォワードスラッシュ区切りで記述してください
- `command` は Bridge の実行ファイルそのものです。Python などのランタイムは要りません。`install` はプロジェクトの `EngineAssociation` からエディタを探して `config.json` の `editor_path` に書くので、スニペットの `UAIP_UE_EDITOR_PATH`（`config.json` より優先されます）は省けます。`install` がエディタを見つけられなかったと表示したときは、これを足すか `editor_path` を設定してください（ゲストモードでは不要）

保存すると、VS Code から MCP サーバの起動を確認するプロンプトが出ます。承認するか、**コマンドパレット → MCP: Restart Server** を実行してください。

---

## AI 利用ガイド

利用ガイドはプラグインに同梱されていて、Bridge が `uaip_read_guide` ツールで返します。AI は入口（`Name: "index"`）を読み、タスクに必要なガイドだけを読みます。Bridge 自身の指示にその旨が入っているので、`.github/copilot-instructions.md` へコピーや貼り付けをする作業はありません。以前の Bridge のために作ったガイドの写し（`Plugins/UAIPMCPBridge/install/guides/`・`usage.md`・`.cursor/uaip/guides/` など）は、もう何も更新せず、`check-guides` も廃止されました。削除して、それらを指す指示も取り除いてください。

---

## 動作確認

1. VS Code のウィンドウをリロードする（コマンドパレット → "Reload Window"）
2. Copilot Chat パネルを開く
3. サーバステータスを確認する：コマンドパレット → **MCP: List Servers** → `uaip-MyGame` が `Running` になっていれば OK
4. Copilot に「UAIP の HealthCheck を実行して」と依頼する

---

## トラブルシューティング

| 症状 | 対処 |
|---|---|
| コマンドパレットに MCP コマンドが見当たらない | VS Code のバージョンが古い可能性があります。1.99 以降にアップデートしてください |
| `MCP: List Servers` でサーバが Failed と出る | サーバ名をクリックして **View Logs** を確認してください。`<パス>/uaip-mcp-bridge.exe version` を直接実行し、起動しないなら Windows に止められている可能性があります（[トラブルシューティング](../troubleshooting.md)）。起動するなら `command` のパスを確認してください |
| Copilot が UAIP コンテキストを無視している | `uaip_read_guide` でガイドの目次を読むよう頼んでください（UAIP 2.0.0 以降）。UAIP 1.3.x では、`.github/copilot-instructions.md` がロードされていない可能性があります。**GitHub Copilot Chat: Use Instruction Files** が有効になっているか確認してください |
| ツール呼び出しが提案されない | 「UAIP をチェックして」ではなく「UAIP の HealthCheck ツールを使って」のように、具体的に依頼してみてください |

完全なエラーコードリファレンスは [トラブルシューティング](../troubleshooting.md) を参照。
