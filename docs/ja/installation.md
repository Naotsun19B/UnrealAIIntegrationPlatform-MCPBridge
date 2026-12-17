**[English](../en/installation.md)** | [README に戻る](overview.md)

# インストール

ダウンロードの確認、インストール、AI クライアントへの登録、更新、Python 版への戻し方を説明します。

> [!IMPORTANT]
> **この Bridge は試験版（リリース候補）です。** 正式版は UAIP 2.0.0 からです。UAIP 1.3.x では、引き続き Python 版の Bridge をおすすめします（[接続方法](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/connections.md)）。先に [互換性](compatibility.md) を読んでください。

---

## Python 版を残したまま試験版を試す

UAIP 1.3.x で Python 版の Bridge を使っている場合は、この節の手順に従ってください。それぞれの詳細は、下の節で説明します。

> [!WARNING]
> **必ず `--dest` を付けてください。** 付けないと、`install` は Python 版と同じ `Plugins/UAIPMCPBridge/` へ配置し、Python 版のファイル（`.venv`・`thin_proxy.py` など）を片付けます。別のフォルダを指定すれば Python 版はそのまま残り、いつでも戻せます。

1. [zip をダウンロードして確認](#ステップ-1--bridge-zip-をダウンロードして確認)し、`Plugins` フォルダの外に展開します。
2. 計画を表示します。この時点では何も変わりません。配置先が新しいフォルダになっていることを確かめてください：

   ```powershell
   .\uaip-mcp-bridge.exe install --project "C:\Projects\MyGame\MyGame.uproject" --dest "C:\Projects\MyGame\Plugins\UAIPMCPBridgeRust" --dry-run
   ```

3. 同じコマンドを `--dry-run` なしで実行します。ガイドの写しはもう使われないので `uaip_read_guide` を使うように、という案内が表示されることがありますが、**UAIP 1.3.x では従わないでください**。プラグインにまだガイドが同梱されていません（[詳細](compatibility.md#ai-利用ガイド)）。
4. AI クライアントの設定にある、今の UAIP の登録を控えておきます。そのうえで、登録の名前は変えずに、中身（`command`・`args`・`env`）を `install` が表示したスニペットのものに**置き換えます**。1 つのプロジェクトに両方の Bridge を登録しないでください。エディタを起動・管理できる Bridge は、同時に 1 つだけです。
5. `Plugins/UAIPMCPBridge/config.json` の設定（ポートやロールなど）を変えていた場合は、新しいフォルダの `config.json` に同じ値を設定します。自動では引き継がれません。
6. AI クライアントを再起動し、UAIP の HealthCheck を実行するよう頼みます。

### Python 版に戻す

1. AI クライアントを閉じます。
2. 手順 4 で控えた登録に戻します。
3. AI クライアントを起動します。動作を確かめたら、`Plugins/UAIPMCPBridgeRust/` は削除してかまいません。

### UAIP 2.0.0 へ移るとき

UAIP 2.0.0 は、Bridge の試験版からの接続を断ります。プラグインと一緒に、Bridge も正式版の 2.0.0 を入れてください。

---

ここから先は、各手順の詳しい説明です。

## 前提条件

- UAIP プラグインがプロジェクトの `Plugins` 配下（またはエンジンの `Engine/Plugins` 配下）に配置されている。`install` は `UnrealAIIntegrationPlatform.uplugin` というファイルで検出するため、それを含むフォルダの名前は問わない
- UE プロジェクトで **UnrealAIIntegrationPlatform** プラグインが有効になっている
- 対応 AI クライアントのいずれか（Claude Code・Codex CLI・Claude Desktop・Cursor・Windsurf・GitHub Copilot）

## ステップ 1 — Bridge zip をダウンロードして確認

[Releases](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge/releases) から zip をダウンロードし、展開する前に確認してください。

### ダウンロードの確認

- **sha256**: リリースページに zip と並べて sha256 を掲載します。`Get-FileHash <archive>.zip -Algorithm SHA256` の結果と比べてください。
- **Attestations**: このリポジトリの公開後にリリースした zip には、ビルドしたワークフローの実行と結びつける GitHub の artifact attestation が付きます。`2.0.0-rc.2` までは公開前にビルドしたため付いていません。sha256 だけを確かめてください。GitHub CLI での確かめ方：

  ```powershell
  gh attestation verify <archive>.zip --repo Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge
  ```

- **Mark of the Web（MotW）**: ブラウザでダウンロードしたファイルには「インターネットから取得した」印が付き、zip を展開すると実行ファイルにも引き継がれます。sha256 と attestation を確かめたあと、展開する前に zip のプロパティで **許可する**（Unblock）を選ぶか、実行ファイルに `Unblock-File` を実行してください。
- **Smart App Control**: 実行ファイルは **コード署名されていない** ため、Windows の Smart App Control が起動を拒否することがあります。Smart App Control は 1 ファイルだけ無効にできず、PC 全体のオン／オフです。止められたときの選択肢は 2 つです。タグ付きのソースから `cargo build --release --locked` で自分でビルドする（自分でビルドしたファイルにはダウンロードの印が付きません）か、Windows セキュリティの「アプリとブラウザー コントロール」→「Smart App Control の設定」でオフにします。オフにすると Windows を再インストールしない限り戻せないので、ご自身で判断してください。`install` / `repair` は、印や Smart App Control を見つけると同じ案内を表示します（印を自動では外しません）。[トラブルシューティング](troubleshooting.md) も参照してください。

zip は、プロジェクトやエンジンの `Plugins` フォルダの外（例：`Downloads`）に展開してください。展開先は `install` コマンドの実行元であり、最終的な配置先ではありません。

## ステップ 2 — `install` を実行

展開したフォルダで：

```powershell
.\uaip-mcp-bridge.exe install --project "C:\Projects\MyGame\MyGame.uproject"
```

`install` は `uaip-mcp-bridge.exe` と `compatibility.json` を配置先へ置き、`config.json` を作り（既にあればマージし、既存の値は上書きしません）、MCP クライアント登録用のスニペットを表示します。置き換える・消すものがあるときは、先に計画を表示して `y/N` で確認します。

| オプション | 意味 |
|---|---|
| `--project <.uproject>` | 対象のプロジェクト。省略すると、カレントディレクトリから親へたどって最初に見つかった `.uproject` を使います（同じフォルダに複数あれば決めずに止まります）。どちらも無ければ `--project` を求めて止まります |
| `--dest <フォルダ>` | 配置先。既定は UAIP プラグインのフォルダの隣の `UAIPMCPBridge/`（プロジェクトの UAIP なら `<Project>/Plugins/UAIPMCPBridge/`、エンジンの UAIP なら `Engine/Plugins/Marketplace/UAIPMCPBridge/`） |
| `--dry-run` | 計画を表示するだけで、何も変えません |
| `--yes` | 確認を省きます（スクリプトなど、入力が端末でないときに必要） |

UAIP プラグインが見つからないとき、または同じ階層に複数見つかったときは、止まって `--dest` を求めます。配置先がリンク（ジャンクション・シンボリックリンク）のとき、プラグイン・`Plugins`・プロジェクトのフォルダと重なるとき、Bridge らしく見えないときも、何も消さずに止まります。配置先に書き込めない（`Program Files` の下のエンジンなど）ときは、管理者で実行し直すか、書き込める `--dest` を指定してください（自分で権限を上げることはしません）。

エンジンに入れた UAIP では、配置先と `config.json` を全プロジェクトが共有します。そのため登録のスニペットには必ず `env` の `UAIP_UPROJECT_PATH` が入り、登録ごとにプロジェクトを指定します。

#### `install` はエディタをどう見つけるか

`install` は `.uproject` の `EngineAssociation` を読み、そのエンジンのエディタを探します。ドライブ全体は走査しません。

- `5.9` のようなバージョン: `HKEY_LOCAL_MACHINE`、なければ `HKEY_CURRENT_USER` の `SOFTWARE\EpicGames\Unreal Engine\<バージョン>` にある `InstalledDirectory`。どちらも無ければ Program Files の `Epic Games\UE_<バージョン>`。
- ソースビルド（`{GUID}`）: `SOFTWARE\Epic Games\Unreal Engine\Builds` のエントリ。
- 候補は `Engine\Binaries\Win64\UnrealEditor.exe` が存在するときだけ採用します。

見つかったら、`config.json` の `editor_path` が無い・`null`・空文字列のときだけ、そのパスを書きます。設定済みの値は変えません（`repair` も空の `editor_path` を埋めます）。見つからなくても `install` は成功し、`config.json` の `editor_path` か環境変数 `UAIP_UE_EDITOR_PATH` に `UnrealEditor.exe` のフルパスを設定するよう表示します。`--dry-run` は計画の中に検出の結果を示します。環境変数は `config.json` より優先されます。1.x の `-EnginePath` に当たるオプションはありません。別のエンジンにしたいときは `config.json` を直接編集してください。

`install` の動作（この順。新しい実行ファイルを先に置き、古いファイルの片付けを最後にするので、どこで失敗しても動く Bridge が残ります）：

| ステップ | アクション |
|---|---|
| 1 | 配置先の Bridge が起動中なら、何も変えずに止める（PID を表示し、先に AI クライアントを閉じるよう案内）。確かめられないプロセスがあるときも止める |
| 2 | 新しい実行ファイルを置く（古いものは別名へ退避し、失敗したら戻す） |
| 3 | 置いた実行ファイルを `version` で起動して自己確認する |
| 4 | `config.json` を作成またはマージ。壊れている（0 バイト・JSON として解析できない・1 MiB 超）ときは `config.json.broken.<時刻>` へ退避して作り直す。`editor_path` が無い・`null`・空文字列のときは、[下記の検出](#install-はエディタをどう見つけるか)で見つけたエディタのパスを書く（設定済みの値は変えない） |
| 5 | 1.x の Bridge のファイル（`thin_proxy.py`・`.venv`・旧インストーラなど）を片付ける。消すのは 1.x の配布物に含まれていた既知のファイルだけで、計画を表示してから消す。それ以外のファイルは残す |
| 6 | 古い `~/.claude/uaip/guides/` などの写しについて案内する（「[1.x の Bridge からの移行](#1x-の-bridge-からの移行)」） |
| 7 | MotW と Smart App Control に当たるときは、その案内を表示する |

### 更新と修復

`repair` は既にある配置先に対して実行します（無ければ `install` を案内して止まります）。新しいリリースへ移るときは、新しい zip を展開して、その実行ファイルで実行します：

```powershell
.\uaip-mcp-bridge.exe repair --project "C:\Projects\MyGame\MyGame.uproject"
```

先に AI クライアントを閉じてください。配置先の Bridge が動いている間は `repair` が止まり、プロセスを表示します。配置先の実行ファイル自身から `repair` を実行したときは、実行ファイルの入れ替えを飛ばし、`config.json` の修復と片付けだけを行います。`version` は実行ファイルの版・ビルドのコミット・埋め込みの `compatibility.json`・配置先の写しとの食い違いを表示します：

```powershell
.\uaip-mcp-bridge.exe version
```

`install` / `repair` / `version` の終了コード：

| コード | 意味 |
|---|---|
| `0` | 成功（`--dry-run` で計画を表示しただけの場合を含む） |
| `1` | 予期しない失敗 |
| `2` | 引数・前提の不足：`.uproject` が決まらない・複数ある、UAIP プラグインが無い、修復する配置先が無い、配置先が安全でない、書き込めない |
| `3` | 確認が得られない：入力が端末でなく `--yes` も無い、または N と答えた |
| `4` | Bridge が起動中、または Bridge かもしれないプロセスを除外できない |
| `5` | 途中で失敗：実行ファイルを置けない・起動しない（古いものを戻す）、または片付けの途中で止まった。報告に消したものと残ったものが出る |

### 1.x の Bridge からの移行

> この節は、正式版で **UAIP 2.0.0** へ移るときの説明です。UAIP 1.3.x で試験版を試すときは、Python 版を置き換えず、下の 2 にも従わないでください。[Python 版を残したまま試験版を試す](#python-版を残したまま試験版を試す) を参照してください。

`install` / `repair` は 1.x の配置をその場で置き換えます。新しい実行ファイルを置いて起動を確かめたあとに、1.x のファイルを消します。そのうえで：

1. MCP クライアントの登録を直してください。1.x のスニペット（`command` に Python、`args` にスクリプトのパス）は動かなくなります。`install` が表示したスニペット（ステップ 4）を使います。`args` は無くなります。`config.json` に `editor_path` があれば `env` の `UAIP_UE_EDITOR_PATH` は要りません（`install` はエンジンを見つけられたときに書きます）。残した場合は、そちらが優先されます。
2. AI 利用ガイドは配置されなくなりました。ガイドはプラグインに同梱され、Bridge が `uaip_read_guide` ツールで返します。`~/.claude/uaip/guides/` などの既存の写しは（手を入れている可能性があるので）消しませんが、更新もされません。AI への指示（`CLAUDE.md` など）がそれらのファイルを参照しているなら、「ガイドは `uaip_read_guide` で読む」へ書き換えてください。
3. `check-guides` は廃止され、シェルのインストーラ（`install.ps1`・`install.sh`・`install.cmd`）は配布しません。
4. `allow_reload_bridge_code` は受け取って無視します（`uaip_get_editor_status` で知らせます）。`install` / `repair` は `config.json` から取り除きます。

違いの全体は [2.0.0 で変わること](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/upcoming-2.0.md) を参照してください。

## ステップ 3 — MCP サーバーキーを決定

サーバーキーは AI クライアント設定内で本 Bridge インスタンスを識別するための名前です。`install` が表示するスニペットでは `uaip` です。すでに UAIP の登録があるなら、そのキーをそのまま使ってください。複数のプロジェクトを同じ場所に登録するときは、次の例のように別々のキーにします。

| プラグイン配置 | キー形式 | 例 |
|---|---|---|
| プロジェクトプラグイン（Bridge が `<Project>/Plugins/` 配下） | `uaip-<プロジェクト名>` | `uaip-MyGame` |
| エンジンプラグイン（Bridge が `<Engine>/Engine/Plugins/` 配下） | `uaip-<エンジンフォルダ名>` | `uaip-UE_5.9` |

AI クライアント上での表示にしか影響しないので、ユニークなら任意の名前で構いません。

## ステップ 4 — AI クライアントに MCP サーバーを登録

`install` が実行ファイルのパスと `UAIP_UPROJECT_PATH` を含む JSON スニペットを表示します。それをそのままクライアントの設定ファイルに貼り付けてください。

```json
{
  "mcpServers": {
    "<key>": {
      "command": "<bridge-root>/uaip-mcp-bridge.exe",
      "env": {
        "UAIP_UPROJECT_PATH": "<your.uproject の絶対パス>"
      }
    }
  }
}
```

> `install` はプロジェクトの `EngineAssociation` からエディタを探して `config.json` の `editor_path` に書きます（[`install` はエディタをどう見つけるか](#install-はエディタをどう見つけるか)）。見つけられなかったと表示され、かつゲストモード（`attach_only`。[ゲストモードの接続](usage.md#ゲストモード接続)）を使わないときは、`env` に `"UAIP_UE_EDITOR_PATH": "<UnrealEditor.exe の絶対パス>"` を足すか、`config.json` の `editor_path` を設定してください。

使用するクライアントを選び、対応ページで設定ファイルの場所とクライアント固有の流儀を確認してください：

| クライアント | ページ | 備考 |
|---|---|---|
| **Claude Code**（CLI / VS Code 拡張） | [claude-code.md](clients/claude-code.md) | 最良サポート。プロジェクト毎の `.mcp.json` またはグローバル `~/.claude.json` |
| **Codex CLI** | [codex.md](clients/codex.md) | OpenAI の公式 CLI。`~/.codex/config.toml`（TOML 形式） |
| **Claude Desktop** | [claude-desktop.md](clients/claude-desktop.md) | `claude_desktop_config.json` |
| **Cursor** | [cursor.md](clients/cursor.md) | `~/.cursor/mcp.json` または `.cursor/mcp.json` |
| **Windsurf** | [windsurf.md](clients/windsurf.md) | `~/.codeium/windsurf/mcp_config.json` |
| **GitHub Copilot（VS Code）** | [copilot.md](clients/copilot.md) | `.vscode/mcp.json` |

各クライアント別ページには、設定のサンプル、AI が利用ガイドを読む方法（`uaip_read_guide` ツール）、動作確認の手順（「AI に HealthCheck を実行させる」）がそろっています。
