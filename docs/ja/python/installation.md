**[English](../../en/python/installation.md)** | [Python 版の入口に戻る](README.md)

# Python 版のインストール

> このページは **Python 版の Bridge**（1.x）のものです。UAIP 1.3.x 以前では、こちらを推奨します。UAIP 2.0.0 から正式版になる新しい Bridge は、[インストール](../installation.md) を見てください。

AI クライアントと連携するなら MCP Bridge がおすすめです。`thin_proxy.py` という Python プロキシが AI クライアントと UE Editor の間に立ち、MCP のツール呼び出しを内部で UAIP の HTTP リクエストに変換します。AI クライアント ↔ Bridge は MCP の stdio、Bridge ↔ UE Editor はループバック HTTP で通信します。

5 分で動かす最短ルートは [クイックスタート](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/quickstart.md) を参照してください。

> MCP Bridge は **プラグイン本体とは別配布** で、このリポジトリの [Releases](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases/tag/MCPBridge-v1.3.1) から `UAIP-MCPBridge-<version>.zip` をダウンロードします（Fab のパッケージング規約によりプラグインには同梱しません）。UE バージョン非依存の単一 zip です。

> **UAIP 1.2.0 以降**: Bridge は、ロールトークンの資格情報をリクエストに付ける前に、[instance proof](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/security.md#instance-proof) 経由でエディタの身元を照合します。新規接続の最初のリクエスト、および再接続・再起動・config reload の後に毎回行われます。これ自体に追加の設定は不要ですが、`config.json` の `uproject_path`（元々どのモードでも無条件で必須。[設定](configuration.md#configjson) 参照）は、Bridge がこの照合用の起動ごとの秘密値ファイルを読む起点でもあります。`role_token` / `role_name` でロールを設定する場合、`uproject_path` は単に存在するだけでなく正しい値である必要があります。

## 前提条件

- UAIP プラグインがプロジェクトの `Plugins` 配下（またはエンジンの `Engine/Plugins` 配下）に配置されている。インストーラは `UnrealAIIntegrationPlatform.uplugin` というファイルで検出するため、それを含むフォルダの名前は問わない
- UE プロジェクトで **UnrealAIIntegrationPlatform** プラグインが有効になっている
- Python 3.10 以降がインストールされ `PATH` に通っている
- 対応 AI クライアントのいずれか（Claude Code・Codex CLI・Claude Desktop・Cursor・Windsurf・GitHub Copilot）

## ステップ 1 — Bridge zip をダウンロードして展開

このリポジトリの [Releases](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases/tag/MCPBridge-v1.3.1) から `UAIP-MCPBridge-<version>.zip` をダウンロードし、任意の場所（例：`Downloads/UAIPMCPBridge/`）に展開してください。展開先は **インストーラの実行元** であり、最終的なデプロイ先ではありません。

> **zip はデプロイ先の外に展開してください。** `Downloads` などのフォルダを使い、プロジェクトやエンジンの `Plugins` フォルダには展開しません。zip のトップフォルダは `UAIPMCPBridge/` なので、`Plugins` に展開するとデプロイ先そのものに置くことになります。詳しくは下の「[デプロイ先の中でインストーラを実行したとき](#デプロイ先の中でインストーラを実行したとき)」を参照してください。

## ステップ 2 — インストーラを実行

展開したフォルダから `install/install.ps1`（Windows）または `install/install.cmd`（PowerShell 実行ポリシー制限時のラッパー）を実行：

```powershell
.\install\install.ps1
```

引数なしで起動すると **対話形式** になり、プロジェクトプラグインの隣に置くかエンジンプラグインの隣に置くかを尋ね、対応するパスを聞いてきます。

| 選択 | 入力 | デプロイ先 |
|---|---|---|
| `1` プロジェクトインストール | `.uproject` パス | `<Project>/Plugins/UAIPMCPBridge/` |
| `2` エンジンインストール | エンジンルート | `<Engine>/Engine/Plugins/.../UAIPMCPBridge/` |

引数で直接指定すれば対話なしで実行できます：

```powershell
.\install\install.ps1 -ProjectPath "C:\Projects\MyGame\MyGame.uproject"
.\install\install.ps1 -EnginePath  "C:\Program Files\Epic Games\UE_5.8"
```

インストーラは `UnrealAIIntegrationPlatform.uplugin` を `<Project>/Plugins`（プロジェクトインストール）または `<Engine>/Engine/Plugins`（エンジンインストール）から探します。プラグインが別の場所にある場合（例：`AdditionalPluginDirectories` に挙げたディレクトリ配下）や、複数見つかった場合は、そのファイルを直接含むフォルダを指定してください。Bridge はそのフォルダの隣、`<folder>/../UAIPMCPBridge/` にデプロイされます：

```powershell
.\install\install.ps1 -UAIPPluginDir "C:\Projects\MyGame\Plugins\UnrealAIIntegrationPlatform"
```

macOS / Linux（および Git Bash）の `install.sh` では代わりに `--uaip-plugin-dir "<folder>"` を使います。

インストーラの動作：

| ステップ | アクション |
|---|---|
| 1 | UAIP プラグインを探索（`UnrealAIIntegrationPlatform.uplugin` で検出するのでフォルダ名は問わない。`-UAIPPluginDir` を渡したときはそのフォルダ）し、デプロイ先を解決 |
| 2 | Bridge ファイルを `<UAIP-parent>/UAIPMCPBridge/` にコピー |
| 3 | Python 3.10+ の存在を確認 |
| 4 | `<bridge-root>/.venv/` に Python 仮想環境を作成 |
| 5 | venv 内で `pip install -r requirements.txt` |
| 6 | デフォルトの `<bridge-root>/config.json` を生成 |
| 7 | 検出済みパスを埋めた MCP クライアント登録スニペットを表示 |

完了後、Bridge は `<UAIP-parent>/UAIPMCPBridge/`（`UnrealAIIntegrationPlatform/` と同階層）に配置され、venv Python は `<bridge-root>/.venv/Scripts/python.exe`（Windows）または `<bridge-root>/.venv/bin/python`（macOS / Linux）に作成されます。

インストーラが「The deployment was refused (exit N)」と表示してデプロイを拒否した場合、何も削除されていません。終了コードごとの対処は [トラブルシューティング](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/troubleshooting.md) を参照してください。

### デプロイ先の中でインストーラを実行したとき

どこのインストーラを実行するかで、結果が更新になるか修復になるかが分かれます：

| 実行するもの | 結果 |
|---|---|
| **新しく展開した zip の、デプロイ先の外**にあるインストーラ | デプロイ、つまり**更新**。Bridge のファイルがその zip のものに置き換わる |
| すでに**デプロイ済み**の `<bridge-root>/install/` にあるインストーラ（1.3.0 以降） | **修復**。「Repair mode: ...」と表示し、デプロイ済みのファイルは残して `.venv/` と `config.json` だけを作り直す（既存の設定は残る）。Bridge は更新されない |
| `Plugins` の中に展開した zip のインストーラで、パッケージとデプロイ先が互いを含んでいる場合 | 拒否される（終了コード 15）。zip をデプロイ先の外に展開し直し、そこから実行する |

新しいリリースに移るときは、必ず新しい zip をデプロイ先の外に展開し、そのインストーラを実行してください。デプロイ済みの Bridge の上に新しい zip を展開しないでください。古いリリースのファイルが残り、venv も作り直されません。

> **1.2.0 のインストーラの注意**：この保護がありません。デプロイ先の中から実行すると自分自身のファイルを削除します。1.2.0 のインストーラは必ず外から実行してください。

> **既存インストールを手動で更新する場合の注意**：ステップ 6（新しく追加された `config.json` キーの補完と、旧インストーラが残した値の新既定値への移行）はインストーラスクリプト経由でのみ実行されます。`install.ps1` / `install.sh` を再実行せず、新しいファイルを既存のデプロイ先へ手動でコピーして更新した場合、`config.json` はそのまま手つかずになります — 新規キーは追加されず、移行も走りません。`config.json` を最新の状態にするには、新しいリリースの zip をデプロイ先の外に展開してそのインストーラを実行する（上の「[ステップ 2](#ステップ-2--インストーラを実行)」を参照）か、`config.json.example` と手動で見比べてください。Bridge の中にデプロイ済みのインストーラを再実行するのは更新ではなく修復です。デプロイ済みのファイルと `config.json` の設定は残ります。

## ステップ 3 — MCP サーバーキーを決定

サーバーキーは AI クライアント設定内で本 Bridge インスタンスを識別するための名前です。インストーラが既定値を選んで表示するので、別の値が必要な場合のみ参照してください。

| プラグイン配置 | キー形式 | 例 |
|---|---|---|
| プロジェクトプラグイン（Bridge が `<Project>/Plugins/` 配下） | `uaip-<プロジェクト名>` | `uaip-MyGame` |
| エンジンプラグイン（Bridge が `<Engine>/Engine/Plugins/` 配下） | `uaip-<エンジンフォルダ名>` | `uaip-UE_5.8` |

AI クライアント上での表示にしか影響しないので、ユニークなら任意の名前で構いません。

## ステップ 4 — AI クライアントに MCP サーバーを登録

インストーラが venv Python のパスと自動検出した `UAIP_UE_EDITOR_PATH` / `UAIP_UPROJECT_PATH` を含む JSON スニペットを表示します。それをそのままクライアントの設定ファイルに貼り付けてください。

```json
{
  "mcpServers": {
    "<key>": {
      "command": "<bridge-root>/.venv/Scripts/python.exe",
      "args":    ["<bridge-root>/thin_proxy.py"],
      "env": {
        "UAIP_UE_EDITOR_PATH": "<UnrealEditor.exe の絶対パス>",
        "UAIP_UPROJECT_PATH":  "<your.uproject の絶対パス>"
      }
    }
  }
}
```

> インストーラは venv の Python を `command` に指定するため、MCP クライアント側に system-wide Python が `PATH` に通っている必要はありません。

使用するクライアントを選び、対応ページで設定ファイルの場所とクライアント固有の流儀を確認してください：

| クライアント | ページ | 備考 |
|---|---|---|
| **Claude Code**（CLI / VS Code 拡張） | [claude-code.md](clients/claude-code.md) | 最良サポート。プロジェクト毎の `.mcp.json` またはグローバル `~/.claude.json` |
| **Codex CLI** | [codex.md](clients/codex.md) | OpenAI の公式 CLI。`~/.codex/config.toml`（TOML 形式） |
| **Claude Desktop** | [claude-desktop.md](clients/claude-desktop.md) | `claude_desktop_config.json` |
| **Cursor** | [cursor.md](clients/cursor.md) | `~/.cursor/mcp.json` または `.cursor/mcp.json` |
| **Windsurf** | [windsurf.md](clients/windsurf.md) | `~/.codeium/windsurf/mcp_config.json` |
| **GitHub Copilot（VS Code）** | [copilot.md](clients/copilot.md) | `.vscode/mcp.json` |

各クライアント別ページには、設定 JSON のサンプル、AI 利用ガイド（`<bridge-root>/install/guides/`）の配置方法、動作確認の手順（「AI に HealthCheck を実行させる」）がそろっています。

インストーラとパスの詳細リファレンス：Bridge と一緒にデプロイされる `<bridge-root>/install/SETUP.md`。
