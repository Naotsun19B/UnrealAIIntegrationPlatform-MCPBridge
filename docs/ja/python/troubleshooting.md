**[English](../../en/python/troubleshooting.md)** | [Python 版の入口に戻る](README.md)

# Python 版のトラブルシューティング

> このページは **Python 版の Bridge**（1.x）のものです。UAIP 1.3.x 以前では、こちらを推奨します。UAIP 2.0.0 から正式版になる新しい Bridge は、[トラブルシューティング](../troubleshooting.md) を見てください。

## MCP セットアップのトラブルシューティング

| 症状 | 原因 | 対処 |
|---|---|---|
| `install.ps1` が実行ポリシーでブロック | PowerShell 実行ポリシー | `install.cmd` を使うか、`Set-ExecutionPolicy -Scope CurrentUser RemoteSigned` を実行して再試行 |
| インストーラが UAIP プラグインを見つけられない、または複数見つける | `.uproject` / エンジンパスが誤り、プラグインが `Plugins` の外にある、コピーが複数ある | 正しい `-ProjectPath` / `-EnginePath` を指定して再実行するか、`UnrealAIIntegrationPlatform.uplugin` を含むフォルダを `-UAIPPluginDir` で指定。拒否ごとの対処は [トラブルシューティング](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/troubleshooting.md) にあります |
| AI クライアントでツールが見つからない | MCP サーバ未接続 | スニペット内のキーと `thin_proxy.py` のパスを確認し、クライアントを再起動 |
| 初回コマンドで 120 秒タイムアウト | エディタ起動失敗 | MCP `env` の `UAIP_UE_EDITOR_PATH` / `UAIP_UPROJECT_PATH` を確認 |
| Python 起動エラー | venv 内の依存不足 | Bridge の中にデプロイ済みのインストーラ（`<bridge-root>/install/install.ps1`）を実行する。これは修復（1.3.0 以降）で、venv を作り直し、`config.json` の設定は残す。Bridge は更新されない |
| `PolicyViolation` が返る | Capability 未付与 / SafetyPolicy フラグ OFF | [Safety & Capabilities](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/safety.md) を参照 |
| `CommandNotFound` | コマンド名の間違い | `uaip_list_commands(ProviderPrefix="UAIP.Core")` で確認 |
| Bridge がそもそも起動しない（ツールが一つも使えるようにならない） | `config.json` は存在するが解析できない（JSON が壊れている・エンコーディングが不正・1 MiB のサイズ上限超過）— 誰も選んでいない既定値へ黙ってフォールバックする代わりに、Bridge は起動そのものを拒否し、どの MCP ツール呼び出しも可能になる前に終了する | AI のコンテキストではなく **MCP クライアントのサーバーログ** を確認する — Bridge は正確なパスと理由を stderr に出力して終了コード 2 で終了する。ツール呼び出しに一度も応答しないため `uaip_get_editor_status` でこれを読み取ることはできない |

より広範な診断は [トラブルシューティング](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/troubleshooting.md) を参照してください。

## コマンドを呼んでもエディタが起動しない

MCP Bridge は最初の呼び出しでエディタを立ち上げます。立ち上がらない場合は以下を確認してください：

1. Bridge の設定を確認する：`Plugins/UAIPMCPBridge/config.json` の `editor_path` と `uproject_path` が絶対パスで正しく設定されているか。一般的には MCP クライアントの `env` ブロック（`UAIP_UE_EDITOR_PATH` / `UAIP_UPROJECT_PATH`）が優先されるのでそちらも確認
2. 同じ `uproject` を手動でエディタから開けるか確認する：開けない場合は UE 側の問題で、UAIP の問題ではありません
3. Python が `PATH` に通っているか、`python --version` が 3.10 以上を返すかを確認する
4. `"Editor restart limit exceeded"` と出る場合は、60 秒に 3 回までの再起動ガードに引っかかっています。60 秒待ってから再試行してください

## 初回呼び出しはタイムアウトするが、それ以降は動く

初回のエディタ起動には 30〜90 秒かかります（シェーダーの再コンパイルとプラグインのロードのため）。デフォルトの MCP タイムアウトは初回向けに余裕を持たせていますが、非常に重いプロジェクトでは超過することがあります。最初の AI 呼び出し前にエディタを手動で起動して暖機しておくか、Bridge はタイムアウト後もエディタを生かしたままなので、もう一度同じコマンドを呼んでみてください。

## MCP が固まったように見える — エディタを kill するべき？

**`taskkill` は避けてください。** また、呼び出しが返ってこないからといって即座に再起動が必要と判断しないでください。`taskkill` は依然として同一ホストの UE エディタを全インスタンス（他プロジェクト分も含む）落としてしまうため、その一点だけでも避けるべきですが、`mcp_proxy.lock` が残ることはもうありません。ブリッジはエディタがポートから消えたことを検知すると自分でロックを手放すため（自分が要求した再起動の後継を待っている場合を除く）、ロックファイルの手作業での掃除は不要になりました。正しい順序は次のとおりです：

1. **まず `uaip_get_editor_status()` を呼ぶ** — 自動起動をトリガーせずに接続状態をプローブし、`State` と `RecommendedAction` を返します。[エディタ状態の確認](usage.md#エディタ状態の確認uaip_get_editor_status) を参照。
2. `State` が `UNRESPONSIVE`（ポートは開いているがゲームスレッドが応答しない）で `RecommendedAction` が `WAIT:` から始まる場合は、**再起動もプロセス終了も行わないでください。** 長時間コマンド（[長時間コマンドと 120 秒の非同期タイムアウト](usage.md#長時間コマンドと-120-秒の非同期タイムアウト) を参照）がまだ実行中である可能性が最も高いです。時間をおいて再確認してください。
3. `RecommendedAction` が実際に復旧を促している場合 — 例えば `State` が `CRASHED`（`RETRY:`）や `PORT_OCCUPIED`（`CHECK CONFIGURATION:`）の場合 — にのみ対応してください。`uaip_execute(CommandName="UAIP.Editor.Workspace.RestartEditor")` を呼べば Bridge がきれいに再起動処理を行います。
4. MCP 自体（エディタではなく）が応答しない場合は、Bridge プロセスだけを再起動してください（エディタは生かしたままで OK）。
5. 最終手段として、`uaip_get_editor_status` で `UNRESPONSIVE` ではないことを確認した上でのみ、AI クライアントを閉じてから対象エディタの PID を狙って `Stop-Process` を呼んでください。

## 「MCP Bridge のインストーラが 'The deployment was refused (exit N)' と表示する」

何も削除されていません。理由はその行のすぐ上に表示されています。下の表で終了コードを探してください。

| 終了コード | 意味 | 対処 |
|---|---|---|
| 13 | UAIP プラグインが見つからない | 表示された `Plugins` フォルダの下に置くか、`UnrealAIIntegrationPlatform.uplugin` を直接含むフォルダを `-UAIPPluginDir` / `--uaip-plugin-dir` で渡す |
| 14 | UAIP のコピーが 2 つ以上見つかった | 使わないコピーを `Plugins` の外へ移すか、表示されたパスのうち 1 つを `-UAIPPluginDir` / `--uaip-plugin-dir` で渡す |
| 15 | 展開したパッケージとデプロイ先が互いを含んでいる | リリース zip をデプロイ先の外（例：Downloads）に展開し、そこからインストーラを実行する |
| 16 | デプロイ先が探索の起点の外に出てしまう（プラグインが `Plugins` の直下、またはドライブルートの直下にある） | プラグインのファイルを `Plugins` の下の専用フォルダに移すか、プラグインのフォルダをドライブルートより 1 階層以上下に置く |
| 17 | 探索中にフォルダを読めなかった | そのフォルダへのアクセスを直すか、`-UAIPPluginDir` / `--uaip-plugin-dir` を渡して探索を省く |
| 18 | 既存のデプロイ先がディレクトリでない、または Bridge に見えない | そのフォルダの中身を確認して退避し、インストーラをもう一度実行する |
| 19 | デプロイ先を安全に使えない（リンクである、プラグイン・探索の起点・プロジェクトフォルダと重なる、パスに未対応の文字がある） | リンクなら、リンクだけを外してから再実行する：PowerShell では `cmd /c rmdir "<path>"`、Git Bash では `cmd //c rmdir "<path>"`、macOS / Linux では `rm "<path>"`（末尾にスラッシュを付けない）。PowerShell の `rmdir` は `Remove-Item` なので使わない |

`-UAIPPluginDir` は `install.ps1` / `install.cmd` の引数、`--uaip-plugin-dir` は `install.sh` の引数です。[MCP Bridge](installation.md) を参照してください。
