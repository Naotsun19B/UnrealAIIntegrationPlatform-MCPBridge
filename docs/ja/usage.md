**[English](../en/usage.md)** | [README に戻る](overview.md)

# 使い方

Bridge が提供するツールと、エディタとの接続の動きを説明します。

## ツール

| ツール | 内容 |
|---|---|
| `uaip_execute` | UAIP のコマンドを 1 つ実行します。エディタが動いていなければ起動します（ゲストモードを除く） |
| `uaip_run_scenario` | 複数のステップを 1 つのシナリオとして実行します。既定では無効です（[シナリオ実行を有効化](#シナリオ実行を有効化オプション)） |
| `uaip_list_commands` | コマンドの一覧を返します。まず `ResultMode="Providers"` で全体を見て、`ProviderPrefix` や `KeywordFilter` で絞り込みます |
| `uaip_describe_command` | コマンド 1 つのスキーマと説明を返します |
| `uaip_query_capabilities` | 起動中のエディタの Capability の一覧を返します |
| `uaip_read_guide` | プラグインに同梱された AI 利用ガイドを返します。**UAIP 1.3.x にはガイドが同梱されていません**（[互換性](compatibility.md#ai-利用ガイド)） |
| `uaip_get_editor_status` | エディタを起動せずに、接続の状態を返します |
| `uaip_reload_config` | AI クライアントを再起動せずに `config.json` を読み直します |

各コマンドの内容は、プラグインの [コマンドリファレンス](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/commands.md) を参照してください。

## シナリオ実行を有効化（オプション）

`uaip_run_scenario` はデフォルトでは無効です。有効化するには `<bridge-root>/config.json` の `enable_scenario` を `true` にしてください：

```json
{
  "editor_path":                  "",
  "uproject_path":                "",
  "http_startup_timeout_seconds": 120,
  "command_timeout_seconds":      180,
  "log_level":                    "INFO",
  "enable_scenario":              true,
  "inline_artifacts": { "image": false, "json": false, "text": false }
}
```

`config.json` の `editor_path` / `uproject_path` はフォールバック値で（`install` はエンジンを見つけられたとき `editor_path` を書きます）、MCP クライアントの `env`（`UAIP_UE_EDITOR_PATH` / `UAIP_UPROJECT_PATH`）が優先されます。シナリオで何ができるかは [シナリオ実行](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/scenario.md)、`config.json` の全キーは [設定リファレンス](configuration.md) を参照。

## ゲストモード接続

ゲストモードは、Bridge が自分でエディタを起動する代わりに、人間が既に開いているエディタへアタッチできるようにする仕組みです。エディタ内蔵の Terminal パネルから AI CLI を起動し、その AI にホスト側のエディタそのものを操作させるワークフローの土台になります。

**ゲストモードで変わること:**

- Bridge は `launch_editor()` を一切呼びません — 最初のツール呼び出しでも、クラッシュからの自動復旧でも、`uaip_reload_config` の副作用としても起動しません。応答するエディタが見つからない場合は、起動する代わりに状況を報告します。
- `config.json` の `editor_path` が不要になります — 詳細は [MCP Bridge config.json](configuration.md) を参照。
- ポート解決は、まずエディタが書き出す[接続情報の記述子ファイル](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/config.md#接続情報の記述子ファイル)を試し、駄目なら `http_port` へフォールバックします。

**設定手順:**

1. `Config/DefaultUAIP.ini` で `[UAIP.Transport].AutoStartMCP=True` を有効にする（[設定リファレンス](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/config.md#uaiptransport--通常起動のエディタで-mcp-transport-を自動起動する) を参照）。共有 ini を変更したくない場合は、`-uaip-mcp-enable` フラグを明示してエディタを起動してもかまいません。
2. エディタを通常どおり起動する — Epic Games Launcher・`.uproject` のダブルクリック・IDE のデバッグ実行など。`AutoStartMCP` を有効にしていれば特別なフラグは不要です。
3. ゲスト側 Bridge の `config.json` で `attach_only: true` を設定する（または環境変数 `UAIP_ATTACH_ONLY=1`）。`uproject_path` は引き続き同じプロジェクトを指す必要がありますが、`editor_path` は空のままでかまいません。
4. AI クライアントをいつもどおりその Bridge へ向ける。最初の `uaip_execute` 呼び出しでポートが解決され、`HealthCheck` でプロジェクトの同一性が検証されてからアタッチします — 新しいエディタプロセスは起動しません。

> **推奨**: `[UAIP.Roles]` を未定義のままにせず、ゲスト側 Bridge には制限付きの[役割](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/safety.md#役割layer-15)を割り当ててください。役割を設定していない場合、ゲスト接続は一次接続と同じことを何でも実行できます。詳細は [Security → 運用上のセキュリティ注意点](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/security.md#運用上のセキュリティ注意点) を参照。

アタッチ先のエディタが応答しなくなっても、ゲストモードは代わりのエディタを起動しません。これは、たまたま他人のエディタへ `ATTACHED` になっている通常（非ゲスト）の Bridge でも同じです。どちらも、黙って 2 つ目のエディタを起動する代わりに `RecommendedAction`（下記「[エディタ状態の確認](#エディタ状態の確認uaip_get_editor_status)」を参照）を通じて状況を報告します。

## エディタ状態の確認（`uaip_get_editor_status`）

`uaip_get_editor_status` は、**自動起動を一切トリガーせず**、Bridge から見た現在のエディタ接続状態を返します。通常の `uaip_execute` 呼び出しと異なり、エディタの起動やアタッチは行わず、観測のみを行います。

```
uaip_get_editor_status()
→ {
    "IsConnected":      false,
    "IsPortListening":  true,
    "State":            "UNRESPONSIVE",
    "Ownership":        "ATTACHED",
    "IsAttachOnly":     false,
    "RecommendedAction": "WAIT: the editor port is open but the game thread is not responding. Do not restart or kill the process; a long-running command is likely in progress."
  }
```

| フィールド | 意味 |
|---|---|
| `IsConnected` | 呼び出し時点で実行される**実測の HTTP ヘルス ping** — キャッシュ値ではない |
| `IsPortListening` | 呼び出し時点で実行される**実測の TCP connect チェック** — キャッシュ値ではない |
| `State` | Bridge のライフサイクル状態機械を表す診断用ラベル（`STOPPED` / `STARTING` / `RUNNING` / `UNRESPONSIVE` / `PORT_OCCUPIED` / `CRASHED` / `RESTARTING`） |
| `Ownership` | この Bridge がエディタを自分で起動したか（`OWNED`）、自分では起動していないエディタへアタッチしたか（`ATTACHED`）、まだどちらも行っていないか（`NONE`）。あくまで呼び出し時点の観測値であり履歴ではない。詳細は [ゲストモード接続](#ゲストモード接続) を参照 |
| `IsAttachOnly` | この Bridge がゲストモード（`config.json` の `attach_only`）で設定されているか |
| `RecommendedAction` | 呼び出し側が実際に取るべき行動 |
| `Lock` | このプロジェクトのディスク上の `mcp_proxy.lock` ファイルの診断スナップショット。詳細は下記「[ロック診断](#ロック診断)」を参照 |
| `Config` | Bridge の現在の設定を生み出した `config.json` 読み込みの診断スナップショット。詳細は下記「[Config 診断](#config-診断)」を参照 |
| `BridgeExecutableReplaced`, `ExecutableNote` | このプロセスの起動後に Bridge の実行ファイルがディスク上で置き換えられたときだけ付く。注記には、新しいほうは AI クライアントを再起動すると有効になると書かれる |
| `LaunchedEditorExtraArgs`, `LaunchedEditorExtraArgsDiffer` | いま動いているエディタが追加の引数つきで起動されたときだけ付く（引数は伏せ字）。現在の `EditorExtraArgs` と違うかどうかも示す |
| `IgnoredSettings` | 読んだうえで無視した設定があるときだけ付く（例: `allow_reload_bridge_code`、解釈できない `UAIP_BRIDGE_SKIP_VERSION_CHECK` の値） |
| `VersionCheckSkipped` | `UAIP_BRIDGE_SKIP_VERSION_CHECK` でバージョン互換性の確認を止めているときだけ `true`（[設定リファレンス](configuration.md#ブリッジの起動時にだけ読まれる設定)を参照） |

ゲストモードの Bridge、および他人のエディタへたまたま `ATTACHED` になっている通常の Bridge では、`RecommendedAction` が自動起動を約束することは決してありません。オーナーモードの Bridge なら `RETRY: ... The next tool call launches a fresh one automatically` と返す場面でも、これらはそのエディタが応答しなくなった時点で代わりに `CHECK CONFIGURATION: ...` を返します — 代わりのエディタを起動することこそが、してはならない動作だからです。

このツールは**呼び出しごとに**トランスポートをプローブするため、`IsConnected` と `IsPortListening` はどちらも都度の実測値であり、陳腐化しうるバックグラウンドポーリングの値を読んでいるわけではありません。

> **重要 — 判定には `State` ではなく `RecommendedAction` を使ってください。** `State` はログを読む人間向けの診断用文字列であり、将来のリリースで値が追加される可能性があります（それは破壊的変更として扱いません）。安定した機械可読の契約は `RecommendedAction` の方です。先頭は必ず `WAIT:` / `PROCEED:` / `RETRY:` / `CHECK CONFIGURATION:` / `CHECK TRANSPORT SETTINGS:` / `WAIT OR CHECK CONFIGURATION:` / `CLOSE THE EDITOR:` / `CHECK OTHER SESSIONS:` / `CHECK BRIDGE LOG:` のいずれかで始まり、呼び出し側は `State` の値集合で分岐するのではなくこの先頭の動詞で分岐してください。

`State` が `UNRESPONSIVE` で `RecommendedAction` が `WAIT:` から始まっている場合は、**エディタを再起動したりプロセスを終了したりしないでください。** ポートは開いていますがゲームスレッドがビジー状態にあるだけで、多くの場合は長時間コマンド（下記「[長時間コマンドと 120 秒の非同期タイムアウト](#長時間コマンドと-120-秒の非同期タイムアウト)」を参照）がまだ実行中です。待ってから再度 `uaip_get_editor_status` で確認してください。

このツールは PID を一切返しません — PID を返すと、それを終了させたくなる誘惑を生むため、`UNRESPONSIVE` の扱いとして避けるべきものです。

### ロック診断

`Result.Lock` は、このプロジェクトの `mcp_proxy.lock` ファイルについて Bridge が現在把握している内容を報告します。`State` / `Ownership` とは独立した情報です：

```json
"Lock": {
  "Present": true,
  "HeldByThisBridge": false,
  "RecordedPort": 8765,
  "RecordedProject": "C:/Projects/MyGame/MyGame.uproject",
  "RecordedAt": "2026-09-02T10:15:00Z",
  "RecordedPortListening": true
}
```

| フィールド | 意味 |
|---|---|
| `Present` | ロックファイルがディスク上に存在するか。**存在すること自体は、現在誰かが保持していることを意味しません** — Bridge が終了する（正常終了・強制終了のどちらでも）とロックは解放されますが、ファイル自体が残ることはあり、次に起動する Bridge がそのまま上書きして取得します。 |
| `HeldByThisBridge` | 現在このロックを保持しているのが、このブリッジプロセス自身かどうか。 |
| `RecordedPort` | ロックファイルに記録されている HTTP ポート。ロックファイルが無い、または解釈できないときは、他の `Recorded*` 項目と一緒に返らない（`Present: false` と `HeldByThisBridge: false` だけが返る）。 |
| `RecordedProject` | ロックファイルに記録されている `.uproject` パス。ファイルに記録が無いときは `null`。 |
| `RecordedAt` | ロックファイルが書き込まれた時刻。表示専用であり、ロックが古いかどうかの判定には使わないでください。 |
| `RecordedPortListening` | `RecordedPort` に現在何かが listening しているか。判定できない場合は `null` になります： `RecordedPort` がこのブリッジ自身の設定ポートと一致しない場合（診断プローブは自分自身のポートしか観測できず、任意の別ポートは観測できません）、または `RecordedPort` 自体をロックファイルから読み取れなかった場合のいずれかです。 |

`RecommendedAction` と併せて読んでください。別の Bridge が本当にロックを保持している場合、`RecommendedAction` はそのセッションの切断・停止を指します — ロックファイルの削除を指すことは決してありません。`Present` が `true` で `HeldByThisBridge` が `false`、かつ `RecordedPortListening` が `false` の組み合わせは、多くの場合ファイルが単に残っているだけで、次の起動がそのまま問題なく引き継ぐことを意味します。

主な用途:

- `UAIP.Editor.Workspace.ShutdownEditor` や `UAIP.Editor.Workspace.RestartEditor` のようなライフサイクルコマンドを発行する前に、実際にそれが意味を持つ状態かを確認する。
- コマンド呼び出しが `Timeout` エラーを返した後、再実行するかどうかを判断する前にエディタがまだ処理中かを確認する。

### Config 診断

`Result.Config` は、Bridge の現在の設定を生み出した読み込み — プロセス起動時の読み込み、または直近の `uaip_reload_config` 呼び出しのどちらか新しい方 — で `config.json` から実際に読み取った内容を報告します：

```json
"Config": {
  "Path": "C:/Projects/MyGame/Plugins/UAIPMCPBridge/config.json",
  "Status": "Loaded",
  "KeyCount": 7,
  "Keys": ["editor_path", "uproject_path", "http_port", "command_timeout_seconds", "log_level", "enable_scenario", "inline_artifacts"],
  "LastReloadError": "",
  "LastReloadApplyFailure": "",
  "LogFile": null,
  "EditorExtraArgs": []
}
```

| フィールド | 意味 |
|---|---|
| `Path` | Bridge が読み取りを試みた `config.json` のパス。 |
| `Status` | ファイルが存在し解析できた場合は `"Loaded"`、そのパスに存在しなかった場合は `"Absent"`（この場合 Bridge は既定値と環境変数のみで動作する）。ファイルが存在しても読めない・不正（JSON が壊れている、エンコーディングが不正、1 MiB 超、不正な値）で設定を使えないときは `"Invalid"`。このとき Bridge は起動を止めず、既定値で **fail-closed** に動く: `uaip_get_editor_status` と `uaip_reload_config` 以外のツールはすべて `ConfigValidationError` を返し、理由は下記の `Config.Error` に出る（下記「[MCP セットアップのトラブルシューティング](troubleshooting.md#mcp-セットアップのトラブルシューティング)」を参照）。 |
| `KeyCount` | `config.json` に実際に含まれていたトップレベルキーの数。 |
| `Keys` | それらキーの**名前のみ** — 値は一切含まれない。この項目は診断用のサーフェスであり、稼働中の Bridge から `role_token` のようなシークレットを読み出す手段ではない。 |
| `LastReloadError` | 直近の `uaip_reload_config` 呼び出し（あれば）が成功した場合、またはまだ一度も呼ばれていない場合は空文字列。直近のリロード試行が `config.json` の解析に失敗した場合は非空になり、メッセージにファイルと理由が記される — このとき Bridge は既に持っていた設定のまま動作を続ける（リロード失敗が現在のセッションを止めることはない）。上記「[MCP クライアントを再起動せずに config をリロード](#mcp-クライアントを再起動せずに-config-をリロード)」を参照。 |
| `LastReloadApplyFailure` | 新しい設定を反映する途中で `uaip_reload_config` が失敗した場合（例：ブリッジを構成するファイルの編集中で、読み直せなかった）だけ非空になります。メッセージに原因が記され、ブリッジは古い設定・新しい設定・混ざったもののどれで動いているか分かりません。原因を直してから MCP を再接続（`/mcp`）してください。次にリロードが成功すると空に戻ります。設定がまったく適用されなかったことを表す `LastReloadError` とは別の項目です。反映の途中で失敗したリロードは設定の検証を通っているので、`LastReloadError` を空にします。両方が非空になるのは、その後のリロードが拒否された場合だけです。 |
| `LogFile` | `log_to_file` が有効なときの Bridge の診断ログのファイルのパス。無効なら `null` |
| `Error` | 有効な設定が使えないとき（上記の fail-closed の状態）だけ付く。何が問題かを示すメッセージで、ファイルが壊れているときは AI クライアントを閉じて `repair` を実行するよう、それ以外は `config.json` を直して `uaip_reload_config` を呼ぶよう書かれる。`RecommendedAction` も同じ問題から始まる |
| `EditorExtraArgs` | Bridge が次にエディタを起動するときに追加するコマンドライン引数。無ければ空配列。`Keys` と違いこれは値そのもので、`config.json` からは読まれず、環境変数 `UAIP_EDITOR_EXTRA_ARGS` か `uaip_reload_config(EditorExtraArgs=[...])` の呼び出しだけが設定する。置き換えるまで有効なまま残り、クラッシュ後の再起動にも引き継がれるため、エディタが普段どおりのコマンドラインで動いていると決めつける前にここを確認する。「[実行時の config リロード](configuration.md#実行時の-config-リロードuaip_reload_config)」を参照。 |

上記の `RecommendedAction` にも、`Config` に報告すべき事項がある場合 — `Status` が `"Absent"` か、`LastReloadError` が非空、または `LastReloadApplyFailure` が非空 — は追加の一文が付与されます。`RecommendedAction` しか読まない呼び出し側でも、毎回 `Result.Config` を読まなくてもこの事実に気づける仕組みです。`LastReloadApplyFailure` と `LastReloadError` が両方とも非空のときは、反映の失敗を先にして両方の一文が付きます。設定ファイルが壊れたまま再接続すると Bridge は fail-closed で動き、エディタを起動しないので、再接続の前に `config.json` を直してください。

## 長時間コマンドと 120 秒の非同期タイムアウト

HTTP トランスポートは、Bridge の `command_timeout_seconds` 設定とは独立して、それ自身の非同期コマンドタイムアウト（**120 秒**）を持っています（[タイムアウトの不変条件](configuration.md#タイムアウトの不変条件) を参照）。ゲームスレッドをそれより長く占有するコマンド — 現時点では `UAIP.Editor.MetaHuman.BuildMetaHuman` が代表例 — は、処理自体は正当に継続中であっても、これを超過することがあります。

**UAIP 1.2.0 以降**、`uaip_execute` は任意の引数 `TimeoutSeconds` を受け付けます — `CommandName` や `Params` と同じ階層に置く 1〜1800 の JSON 数値（`Params` の中ではありません）で、この呼び出しに限り 120 秒の待ちを上書きします。省略すれば既定の 120 秒のままです。範囲外の値・型違いはコマンドの実行前に拒否され、その JSON-RPC の invalid-params エラーのメッセージには「execution timeout」という文言が含まれません — そのため、この拒否と、下記の「コマンドがまだ実行中かもしれない」ケースを取り違えることはありません。Bridge は自分自身の読み取りタイムアウトと、健全性ポーリングを抑止する時間の両方を、要求された待ち時間に合わせて自動的に延長します。これにより、既定より正当に長くかかる呼び出しが Bridge 側で打ち切られることも、その呼び出しにまだ応答しているだけのビジーなエディタを途中で無応答と誤判定することもありません。詳細は [API リファレンス → リクエスト形式](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/api.md#2-リクエスト形式)（§2.4）を参照してください。

120 秒の窓（`TimeoutSeconds` を指定した場合はその窓）を超えた場合:

1. 呼び出しは `Timeout` を返しますが、**コマンドはエディタ側で実行を継続している可能性があります**。
2. 同じコマンドをすぐに再実行しないでください — 同じ対象に対する 2 度目の同時実行を整合させる設計にはなっていません。
3. `uaip_get_editor_status` を呼んで `RecommendedAction` に従ってください。コマンドがまだ実行中の間は `State: "UNRESPONSIVE"` と `WAIT:` で始まる `RecommendedAction` が返ることが想定されます。
4. エディタが再び応答するようになった時点で、コマンドが artifact を生成するものであれば、そこで初めて artifact が現れる場合があります。`Timeout` が返ったからといって何も起きていないと決めつけず、確認してください。

## 応答待ちの間に送られる進捗通知

AI クライアントが `uaip_execute` の呼び出しに MCP の進捗トークン（`_meta.progressToken`）を添えると、Bridge はその呼び出しが返るまでおよそ 5 秒おきに `notifications/progress` を送出します。内容は Bridge がエディタの外側から観測できる情報だけです：

- その呼び出しが何秒応答待ちになっているか
- エディタの状態を `STARTING` / `RUNNING` / `UNRESPONSIVE` の 3 値に畳んだもの（1 つの呼び出しを待つ間に必要なのはこの区別だけです）

ここから 3 点が導かれます：

- **エディタ内部の情報は一切含まれません。** 監査が何件目を走査しているか、いまどのレポートを処理しているか、トレース解析がどこまで進んだか — いずれも通知には載りません。それを知るには、その情報を持つコマンドを呼びます（監査ジョブなら `UAIP.Editor.Assets.GetAssetAuditStatus`、トレース解析なら `UAIP.Runtime.Insights.Analysis.GetTraceAnalysisStatus`）。
- **対象は `uaip_execute` のみで、要求された場合にのみ送られます。** `uaip_run_scenario` は対象外です（独自の実行時間上限とステップ構造を持ち、経過秒数のカウンタ 1 本では説明できないため）。進捗トークンが無ければ何も送られません。
- **その通知が表示されるかどうかはクライアント側の判断です。** Bridge は送出しますが、描画するかは MCP クライアントの実装次第で、`notifications/progress` を扱わないクライアントでは応答待ちの間に何も表示されません。本ドキュメント執筆時点の Claude Code がその一例で、応答待ちの表示は通常のスピナーのみ、経過秒数もエディタ状態も表示されません。これは Bridge の送出が失敗している兆候ではありません。

クライアントが表示しない場合でも、「エディタは動いているのか」という同じ問いには `uaip_get_editor_status` が必要なときに答えられます — 上の [エディタ状態の確認](#エディタ状態の確認uaip_get_editor_status) を参照してください。

## MCP クライアントを再起動せずに config をリロード

`config.json` を編集した後、AI から `uaip_reload_config` を呼び出すことで変更を即時反映できます。Bridge がファイルを読み直し、起動パラメータが変わっていればエディタをシャットダウンして次回コマンド時に再起動します：

```
uaip_reload_config()
```

`config.json` を編集せずに現セッション限りでエンジンバージョンやプロジェクトを切り替えるには：

```
uaip_reload_config(EditorPath="C:\\Program Files\\Epic Games\\UE_5.9\\Engine\\Binaries\\Win64\\UnrealEditor.exe")
```

詳細は [実行時の config リロード](configuration.md#実行時の-config-リロードuaip_reload_config) を参照。

> **既定では、`uaip_reload_config` はエディタのパス・追加の起動引数・`enable_scenario`・`launch_attended` を変えられません。** 上の `EditorPath` の例は、Bridge の起動時に `allow_reload_launch_command` が `true` だったときだけ使えます。プロジェクトのパス（`uproject_path`。`UProjectPath` も同じ）も同様に固定され、変える reload は、Bridge の起動時に `allow_reload_project_switch` が `true` だったときだけ通り、そうでなければ `PolicyViolation` で拒否されます。Bridge 自身のソースファイルの変更も reload では反映されません（MCP クライアントを再接続してください）。詳細は [reload が既定では変えないもの](configuration.md#reload-が既定では変えないもの) を参照。

リロードがどのエディタを止めてよいかは、そのエディタを誰が起動したかで決まります。Bridge が止めるのは、自分で起動したエディタ（`uaip_get_editor_status` の `Ownership` が `OWNED`）だけです。`RestartEditor` の後や、MCP 再接続で既に動いているエディタにつないだ後のエディタは `ATTACHED` で、Bridge が起動したものではなく、確実には止められません。そのため、エディタのパス・uproject のパス・HTTP ポート・`enable_scenario`・`launch_attended` を変えるリロードは何も変えずに拒否され、応答に手順が書かれます（AI 側の操作でエディタを起動したと分かっている場合だけ `ShutdownEditor` を送る。そうでなければ持ち主に閉じてもらうか、変更を見送る）。その間も接続は使えます。新しいエディタが要らない設定は、従来どおり反映されます。[実行時の config リロード](configuration.md#リロードがエディタを止めることになる場合) を参照。
