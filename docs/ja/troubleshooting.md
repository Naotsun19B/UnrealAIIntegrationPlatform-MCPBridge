**[English](../en/troubleshooting.md)** | [README に戻る](overview.md)

# トラブルシューティング

Bridge 自体の問題を扱います。コマンドのエラーコードや動作については、プラグインの [トラブルシューティング](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/troubleshooting.md) を参照してください。

## MCP セットアップのトラブルシューティング

| 症状 | 原因 | 対処 |
|---|---|---|
| 実行ファイルが起動しない、または Windows が警告する | ダウンロードした印（MotW）が付いている、または Smart App Control が署名のない実行ファイルを止めている | [ダウンロードの確認](installation.md#ダウンロードの確認)と[トラブルシューティング](troubleshooting.md)を参照 |
| `install` が UAIP プラグインを見つけられない、または複数見つける | `--project` が誤り、プラグインが `Plugins` の外にある、コピーが複数ある | 正しい `--project` を指定して再実行するか、`--dest` を指定（終了コード 2）。終了コードは[ステップ 2](installation.md#ステップ-2--install-を実行)と[トラブルシューティング](troubleshooting.md)にあります |
| AI クライアントでツールが見つからない | MCP サーバ未接続 | スニペット内のキーと `command` のパスを確認し、クライアントを再起動 |
| 初回コマンドで 120 秒タイムアウト | エディタ起動失敗 | `config.json` の `editor_path`（またはそれより優先される `UAIP_UE_EDITOR_PATH`）と、MCP `env` の `UAIP_UPROJECT_PATH` を確認。`install` がエディタを見つけられなかったと表示したときは `editor_path` を自分で設定 |
| `install` / `repair` が終了コード 4 で止まる | 配置先の Bridge が起動している | AI クライアント（とメッセージが挙げたプロセス）を閉じてから、再実行 |
| `PolicyViolation` が返る | Capability 未付与 / SafetyPolicy フラグ OFF | [Safety & Capabilities](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/safety.md) を参照 |
| `CommandNotFound` | コマンド名の間違い | `uaip_list_commands(ProviderPrefix="UAIP.Core")` で確認 |
| `uaip_get_editor_status` と `uaip_reload_config` 以外のツールがすべて `ConfigValidationError` を返す | `config.json` は存在するが使えない（JSON が壊れている・エンコーディングが不正・1 MiB のサイズ上限超過・不正な値）。または、必須の `editor_path` / `uproject_path` が設定されていない。誰も選んでいない既定値へ黙ってフォールバックせず、Bridge は fail-closed で動き、エディタを起動せずコマンドも転送しない | `uaip_get_editor_status` を呼んで `Config.Error` を読む（Bridge は正確なパスと理由を stderr にも出すので、MCP クライアントの **サーバーログ** にも出る）。`config.json` を直して `uaip_reload_config` を呼ぶ。ファイルが壊れているときは AI クライアントを閉じて `repair` を実行する |

より広範な診断は [トラブルシューティング](troubleshooting.md) を参照してください。

## コマンドを呼んでもエディタが起動しない

MCP Bridge は最初の呼び出しでエディタを立ち上げます。立ち上がらない場合は以下を確認してください：

1. Bridge の設定を確認する：`Plugins/UAIPMCPBridge/config.json` の `editor_path` と `uproject_path` が絶対パスで正しく設定されているか。一般的には MCP クライアントの `env` ブロック（`UAIP_UE_EDITOR_PATH` / `UAIP_UPROJECT_PATH`）が優先されるのでそちらも確認。`install` が `.uproject` の `EngineAssociation` からエディタを見つけたときは `editor_path` を自動で書きます。見つけられなかったと表示されたときは自分で設定してください
2. 同じ `uproject` を手動でエディタから開けるか確認する：開けない場合は UE 側の問題で、UAIP の問題ではありません
3. 配置先で `uaip-mcp-bridge.exe version` を実行する。起動しないときは、下の「Bridge の実行ファイルが起動しない」を参照する
4. `"Editor restart limit exceeded"` と出る場合は、60 秒に 3 回までの再起動ガードに引っかかっています。60 秒待ってから再試行してください

## 初回呼び出しはタイムアウトするが、それ以降は動く

初回のエディタ起動には 30〜90 秒かかります（シェーダーの再コンパイルとプラグインのロードのため）。デフォルトの MCP タイムアウトは初回向けに余裕を持たせていますが、非常に重いプロジェクトでは超過することがあります。最初の AI 呼び出し前にエディタを手動で起動して暖機しておくか、Bridge はタイムアウト後もエディタを生かしたままなので、もう一度同じコマンドを呼んでみてください。

## エディタがダイアログを表示している間、応答がまったく返らない

コマンドはエディタのティッカーコールバック内で実行されており、モーダルダイアログはそのティッカーごとゲームスレッドを止めます。したがって**ダイアログが開いている間は UAIP がいっさい応答しません**。ダイアログが背面に隠れていて気づかない場合もあり、AI 側からは「エディタが固まった」ようにしか見えません。

まずエディタの画面を確認し、ダイアログが出ていれば閉じてください。応答が再開します。

これを緩和する機能（`[UAIP.CommandPump]`）があり、有効にするとダイアログ表示中でも `HealthCheck` などの状態を読むコマンドに応答が返るようになります。エディタを変更するコマンドは失敗せず順番待ちに入り、ダイアログを閉じた後に実行されます。**既定では無効**です — 設定方法は [設定リファレンス](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/config.md) を参照してください。

なお、進捗バー（スロータスク）が出ている場合は、この機能を有効にしていても応答は返りません。他の処理の途中に割り込むと状態が壊れるため、意図的にそうしています。

## MCP が固まったように見える — エディタを kill するべき？

**`taskkill` は避けてください。** また、呼び出しが返ってこないからといって即座に再起動が必要と判断しないでください。`taskkill` は依然として同一ホストの UE エディタを全インスタンス（他プロジェクト分も含む）落としてしまうため、その一点だけでも避けるべきですが、`mcp_proxy.lock` が残ることはもうありません。ブリッジはエディタがポートから消えたことを検知すると自分でロックを手放すため（自分が要求した再起動の後継を待っている場合を除く）、ロックファイルの手作業での掃除は不要になりました。正しい順序は次のとおりです：

1. **まず `uaip_get_editor_status()` を呼ぶ** — 自動起動をトリガーせずに接続状態をプローブし、`State` と `RecommendedAction` を返します。[エディタ状態の確認](usage.md#エディタ状態の確認uaip_get_editor_status) を参照。
2. `State` が `UNRESPONSIVE`（ポートは開いているがゲームスレッドが応答しない）で `RecommendedAction` が `WAIT:` から始まる場合は、**再起動もプロセス終了も行わないでください。** 長時間コマンド（[長時間コマンドと 120 秒の非同期タイムアウト](usage.md#長時間コマンドと-120-秒の非同期タイムアウト) を参照）がまだ実行中である可能性が最も高いです。時間をおいて再確認してください。
3. `RecommendedAction` が実際に復旧を促している場合 — 例えば `State` が `CRASHED`（`RETRY:`）や `PORT_OCCUPIED`（`CHECK CONFIGURATION:`）の場合 — にのみ対応してください。`uaip_execute(CommandName="UAIP.Editor.Workspace.RestartEditor")` を呼べば Bridge がきれいに再起動処理を行います。
4. MCP 自体（エディタではなく）が応答しない場合は、Bridge プロセスだけを再起動してください（エディタは生かしたままで OK）。
5. 最終手段として、`uaip_get_editor_status` で `UNRESPONSIVE` ではないことを確認した上でのみ、AI クライアントを閉じてから対象エディタの PID を狙って `Stop-Process` を呼んでください。

## Bridge の実行ファイルが起動しない（Windows に止められた）

`uaip-mcp-bridge.exe` は **コード署名されていない** ため、Windows が拒否したり警告したりすることがあります。症状：AI クライアントが MCP サーバーの起動失敗を報告する、SmartScreen が確認を求める、`install` / `repair` が自己確認で止まる（終了コード 5。同じ案内を表示します）。

| 原因 | 対処 |
|---|---|
| **Mark of the Web（MotW）** — ブラウザでダウンロードしたファイルには「インターネットから取得した」印が付き、zip を展開すると実行ファイルに引き継がれる | 先にダウンロードを確認する（[ダウンロードの確認](installation.md#ダウンロードの確認)：リリースページの sha256 と `gh attestation verify`）。そのうえで、展開する前に zip のプロパティで **許可する** を選ぶか、`Unblock-File -LiteralPath "<path>\uaip-mcp-bridge.exe"` を実行する。Bridge が自分で印を外すことはありません |
| **Smart App Control** — オンの PC では、署名がない・Microsoft に知られていない実行ファイルが起動ごと拒否されることがある。1 ファイルだけ無効にはできない | タグ付きのソースから自分でビルドする（`cargo build --release --locked`。自分でビルドしたファイルにはダウンロードの印が付きません）か、Windows セキュリティの「アプリとブラウザー コントロール」→「Smart App Control の設定」でオフにする。オフにすると Windows を再インストールしない限り戻せないので、ご自身で判断してください。「評価」モードは後でオンになることがあります |
| **sha256 や attestation が一致しない** | そのファイルを実行しない。リリースページから取り直し、それでも一致しなければ報告する |

## `install` / `repair` が終了コードを返して止まった

報告に書いてある場合を除き、何も変わっていません。理由は終了の前に表示されています。

| 終了コード | 意味 | 対処 |
|---|---|---|
| 0 | 成功（`--dry-run` で計画を表示しただけの場合も） | — |
| 1 | 予期しない失敗 | メッセージを読む。分からなければ報告する |
| 2 | 引数・前提の不足：`.uproject` が決まらない（複数ある）、UAIP プラグインが見つからない（同じ階層に複数ある）、`repair` する配置先が無い、配置先が安全でない（リンク・プラグイン／`Plugins`／プロジェクトのフォルダと重なる・Bridge でない）、書き込めない | `--project` / `--dest` を指定する。リンクなら、リンクだけを外す。書き込めない（`Program Files` の下のエンジンなど）なら、管理者で実行するか書き込める `--dest` を指定する |
| 3 | 確認が得られない：入力が端末でなく `--yes` も無い、または N と答えた | 端末で実行するか、`--yes` を付ける |
| 4 | 配置先の Bridge が起動中、または Bridge かもしれないプロセスを調べられない（PID を表示） | AI クライアント（とメッセージが挙げたもの）を閉じてから再実行する |
| 5 | 途中で失敗：実行ファイルを置けない・起動しない（古いものを戻す）、または片付けの途中で止まった | 消したものと残ったものの一覧を読む。実行ファイルが起動しなかったなら、上の節を参照する |

オプションは [インストール](installation.md) を参照してください。
