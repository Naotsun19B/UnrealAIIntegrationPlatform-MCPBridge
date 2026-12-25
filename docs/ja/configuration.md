**[English](../en/configuration.md)** | [README に戻る](overview.md)

# 設定

Bridge の `config.json` の全キーと、Bridge の実行中に変えられる範囲を説明します。

> **プラグイン**の設定（`Config/DefaultUAIP.ini`）はここでは扱いません。プラグインの [設定リファレンス](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/config.md) を参照してください。

## `config.json`

MCP Bridge（`<UAIP-parent>/UAIPMCPBridge/` — 通常は `<Project>/Plugins/UAIPMCPBridge/` にデプロイ）経由で接続する場合、追加の JSON 設定レイヤーが適用されます。これは Bridge の実行ファイル（`uaip-mcp-bridge.exe`）が読み込むもので、エディタ側は関与しません。導入の手順は [インストール](installation.md) を参照してください。

| キー | 型 | デフォルト | 説明 |
|---|---|---|---|
| `editor_path` | string | `""` | `UnrealEditor.exe` の絶対パス。環境変数 `UAIP_UE_EDITOR_PATH` が設定されている場合はそちらが優先。`install` / `repair` は、このキーが無い・`null`・空のときだけ、`.uproject` の `EngineAssociation` から見つけたエディタのパスを書く（[`install` はエディタをどう見つけるか](installation.md#install-はエディタをどう見つけるか)）。設定済みの値は変えない。**`attach_only` が `true` のときは不要** — ゲストモードの Bridge はエディタを一切起動しないため、指す先が無い |
| `uproject_path` | string | `""` | `.uproject` ファイルの絶対パス。環境変数 `UAIP_UPROJECT_PATH` が設定されている場合はそちらが優先。**どのモードでも常に必須**（空の間はエディタを起動せず、`ConfigValidationError` を返します） — プロジェクト同一性検証・認証トークンの解決・crash marker のパス・接続情報記述子の解決に加え、[instance proof](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/security.md#instance-proof) の照合がこのパス配下の `Saved/UAIP/InstanceSecrets/` を読むのにも使われる |
| `attach_only` | bool | `false` | ゲストモード。`true` のとき、Bridge は自分ではエディタを一切起動せず、既に待ち受けているエディタへアタッチするだけになる。ポートは[接続情報の記述子ファイル](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/config.md#接続情報の記述子ファイル)から解決し、見つからなければ `http_port` へフォールバックする。アタッチ中のエディタとの接続が切れても（ヘルスチェック失敗・config リロードのいずれでも）代わりのエディタを起動しない。詳細は [ゲストモード接続](usage.md#ゲストモード接続) を参照。環境変数オーバーライド：`UAIP_ATTACH_ONLY`（`1` / `true` / `yes`） |
| `launch_attended` | bool | `false` | `true` にすると、Bridge は `-unattended` を付けずにエディタを起動し、ダイアログが出うる。reload で変えられるのは、起動時に `allow_reload_launch_command` が `true` だったときだけ。環境変数: `UAIP_LAUNCH_ATTENDED`（`1` / `true` / `yes`） |
| `http_port` | int | `8765` | エディタ側 MCP エンドポイントの HTTP ポート。`-uaip-http-port` と一致させること。プロジェクトごとに別のポートにする — [プロジェクトごとに `http_port` を分ける](#プロジェクトごとに-http_port-を分ける) を参照。環境変数: `UAIP_HTTP_PORT`（不正な値は警告を出して無視し、既定値のまま。ファイルの不正な値はエラー） |
| `http_startup_timeout_seconds` | int | `120` | Bridge が起動後のエディタ準備完了を待つ最大秒数 |
| `command_timeout_seconds` | int | `180` | 転送されるコマンドのリクエストごとの HTTP タイムアウト。**HTTP トランスポート自身の非同期コマンドタイムアウト（120 秒）より小さい値には設定できない** — 詳細は下記「タイムアウトの不変条件」を参照 |
| `unresponsive_timeout_seconds` | int | `30` | ポートは LISTEN しているがヘルス ping に応答しない状態を何秒許容してから `UNRESPONSIVE` と判定するか。この状態では自動起動も自動再起動も行わない — [エディタ状態の確認](usage.md#エディタ状態の確認uaip_get_editor_status) を参照 |
| `health_poll_interval_seconds` | int | `15` | エディタが稼働中とみなされている間のバックグラウンドヘルス ping の間隔 |
| `handshake_timeout_seconds` | int | `10` | プロジェクト同一性検証に使う `HealthCheck` 呼び出し、および config リロード時に発行される `ShutdownEditor` 呼び出しのタイムアウト |
| `scenario_timeout_seconds` | int | `1800` | Bridge 経由で転送される `uaip_run_scenario` の wall-clock 上限（scenario ルート自体の 30 分制限に合わせている） |
| `artifact_timeout_seconds` | int | `60` | Artifact ダウンロードのタイムアウト。コマンド実行時間とは独立に管理される |
| `probe_tcp_timeout_seconds` | float | `1.0` | エディタのポートが LISTEN しているかどうかだけを確認する TCP connect タイムアウト |
| `probe_ping_timeout_seconds` | float | `5.0` | LISTEN 中のエディタが実際に応答するかを確認する HTTP ping タイムアウト |
| `process_exit_wait_seconds` | int | `10` | Bridge が起動したエディタプロセスの終了を待つ最大秒数 |
| `allow_unverified_attach` | bool | `false` | `HealthCheck` 応答に `ProjectFilePath` を持たない旧バージョンのプラグインへアタッチすることを許可するオプトイン。**既定では拒否**される — 同一性を検証できないピアは黙ってアタッチせず拒否するのが既定の挙動。Bridge の起動時にだけ読まれる。`true` の環境では、`http_port` を変えると UNC のパスにある別のプロジェクトのエディタへ繋がりうるので、プロジェクトのパスの固定（`allow_reload_project_switch`）は単独では保証になりません |
| `log_level` | string | `"INFO"` | Bridge のログの冗長度 — `DEBUG` / `INFO` / `WARNING` / `ERROR`。環境変数: `UAIP_LOG_LEVEL`（こちらが優先） |
| `enable_scenario` | bool | `false` | `true` のとき Bridge がエディタを `-uaip-enable-scenario` 付きで起動する。環境変数オーバーライド：`UAIP_ENABLE_SCENARIO=1` |
| `role_name` | string | `""` | エディタの `[UAIP.Roles]` が役割を 1 つ以上定義している場合のみ必要。この Bridge が認証する役割名を指定する。対応するトークンは `Saved/UAIP/Roles/<role_name>.token` から**遅延読み込み**される — 一定周期ではなく、リクエストが `401` で返ってきたときにだけ読み直す。環境変数オーバーライド：`UAIP_ROLE_NAME` |
| `role_token` | string | `""` | 役割の Bearer Token 値を直接指定し、`role_token_file` の読み込みを完全にバイパスする。トークンをシークレット管理ツールなど別の方法で払い出している場合に使う。設定されていれば `role_name` によるファイル参照より優先される。環境変数オーバーライド：`UAIP_ROLE_TOKEN`。`role_name` と `role_token` を両方とも空のままにすると、役割機能が存在しなかった場合と全く同じリクエストが送信される — 詳細は [Safety & Capabilities → 役割](https://github.com/Naotsun19B/UnrealAIIntegrationPlatform-Document/blob/master/docs/ja/safety.md#役割layer-15) を参照 |
| `inline_artifacts.image` | bool | `false` | PNG Artifact を MCP レスポンスに base64 インライン化する。**長時間セッションで PNG が蓄積し `"Could not process image"` API エラーが発生するため、デフォルト OFF** — スクリーンショットは Artifact パスを `Read` ツールに渡して表示する |
| `inline_artifacts.json` | bool | `false` | JSON Artifact を MCP レスポンスに base64 インライン化する。**デフォルト OFF** — AI は `UAIP.Core.Artifacts.GetArtifact` で必要になったときだけ本文を取得する設計であり、毎レスポンスへ無条件で載せることはしない |
| `inline_artifacts.text` | bool | `false` | テキスト Artifact を MCP レスポンスに base64 インライン化する。**デフォルト OFF**（理由は `inline_artifacts.json` と同様） |

環境変数（`UAIP_UE_EDITOR_PATH`・`UAIP_UPROJECT_PATH`・`UAIP_HTTP_PORT`・`UAIP_LOG_LEVEL`・`UAIP_ENABLE_SCENARIO`・`UAIP_LAUNCH_ATTENDED`・`UAIP_ATTACH_ONLY`・`UAIP_ROLE_NAME`・`UAIP_ROLE_TOKEN`、および下の表に載る `UAIP_ALLOW_*` と `UAIP_LOG_TO_FILE`）が設定されている場合は対応する JSON 値を上書きします。bool の設定では `1`・`true`・`yes` が有効を表します。`UAIP_EDITOR_EXTRA_ARGS` には対応する `config.json` のキーがありません（[実行時の config リロード](#実行時の-config-リロードuaip_reload_config)を参照）。もう 1 つ、`config.json` のキーではない環境変数 `UAIP_BRIDGE_SKIP_VERSION_CHECK` があります（[ブリッジの起動時にだけ読まれる設定](#ブリッジの起動時にだけ読まれる設定)を参照）。フルコメント付きテンプレートは `config.json.example`（Bridge zip 同梱、インストール後は `<bridge-root>/config.json.example`）を参照してください。

## 真偽値のキーは `true` と `false` だけを受け付ける

`config.json` の bool 型のキー（上の表と [ブリッジの起動時にだけ読まれる設定](#ブリッジの起動時にだけ読まれる設定) のもの全て）は、JSON の `true` と `false` だけを受け付けます。それ以外の値（引用符で囲んだ `"false"` や `"true"`、`0`、`1`、`""`、`null`、配列、オブジェクト）が書かれていると、その設定は使えません。Bridge は起動しますが fail-closed で動きます: エディタを起動せず、`uaip_get_editor_status` と `uaip_reload_config` だけが応答し（前者は理由を `Config.Error` に載せます）、それ以外のツールはファイルを直して `uaip_reload_config` を呼ぶまで `ConfigValidationError` を返します。実行中の `uaip_reload_config` は、そのファイルを `ConfigValidationError` で断り、今の設定のまま動き続けます。メッセージにはキーの名前（`inline_artifacts.json` のような点区切りのパス）と値の型が入り、値そのものは入りません。直すには、引用符を付けずに `true` か `false` を書くか、キーを消して既定値に戻します。

- 環境変数がそのキーを上書きしているときも、ファイルの値は検査されます。後で環境変数を外したとたんに起動しなくなる、ということは起きません。
- 環境変数の書き方（`1`・`true`・`yes` など）は変わりません。この決まりは `config.json` だけのものです。
- `"inline_artifacts": true`（オブジェクトでない）は bool 型のキーではありません。これまでどおり警告だけで、3 つのキーは既定値になります。
- インストーラーは、実行時にこうしたキーを名指しし、直すまで Bridge が使えないことを伝えます。

## ブリッジの起動時にだけ読まれる設定

次のキーは、Bridge が起動したときに 1 回だけ読まれます。`config.json` を書き換えて `uaip_reload_config` を呼んでも変わりません（reload の応答に「Bridge の再起動で効く」と載ります）。変えるときは `config.json`（または環境変数）を直し、MCP クライアントを再接続してください。後ろの 6 つは、`true` にすると Bridge の安全性が下がります。必要なとき以外は `false` のままにしてください。

| キー | 型 | デフォルト | 説明 |
|---|---|---|---|
| `log_to_file` | bool | `false` | Bridge の診断ログを、`<project>/Saved/UAIP/BridgeLogs/` に Bridge のプロセスごとに別のファイルとしても書き出す。ログには、エディタの身元確認の開始と結果が毎回残るので、どの確認が走ってどう決まったかを後から確かめられる。使っているファイルは `uaip_get_editor_status` の `Result.Config.LogFile` に出る（ファイルに書いていないときは `null`）。ファイルを作れないときは、標準エラーに警告を 1 行出し、標準エラーだけで動き続ける。ロールトークン・秘密・セッション ID・URL のクエリはファイルに書かれない。新しい順に 20 個程度まで残り、1 プロセスあたり最大 10 MB。`log_level` はファイルにも効く。環境変数オーバーライド：`UAIP_LOG_TO_FILE`（`1`） |
| `allow_reload_launch_command` | bool | `false` | `uaip_reload_config` で `editor_path`・追加の起動引数・`enable_scenario`・`launch_attended` を変えられるようにする。[reload が既定では変えないもの](#reload-が既定では変えないもの) を参照。`true` にすると、エージェントは任意の実行ファイルと起動引数を選べるので、プロジェクトのパスの固定（`allow_reload_project_switch`）は単独では保証になりません。環境変数オーバーライド：`UAIP_ALLOW_RELOAD_LAUNCH_COMMAND`（`1`） |
| `allow_reload_uaip_ini_override` | bool | `false` | `uaip_reload_config` の `EditorExtraArgs` に、エンジン標準の `-ini:UAIP:` 上書きを含められるようにする（既定では reload が拒否する）。`allow_reload_launch_command` とは独立で、reload で追加の起動引数を変えること自体には、引き続き `allow_reload_launch_command` が要る。`true` にすると、次に Bridge が起動するエディタは、この UAIP の ini 上書きの値（`[UAIP.SafetyPolicy]` のキーを含む）を読むので、安全性が下がる。`UProjectPath` に `-ini:UAIP:` を埋め込む経路は、そのパスが今の値と違うので、`allow_reload_project_switch` も要る。`-uaip-policy-*` などほかの拒否は変わらない。この経路で通った reload は、応答メッセージの末尾に注記が付く。[reload が既定では変えないもの](#reload-が既定では変えないもの) を参照。環境変数オーバーライド：`UAIP_ALLOW_RELOAD_UAIP_INI_OVERRIDE`（`1`） |
| `allow_reload_engine_command_arguments` | bool | `false` | `uaip_reload_config` の `EditorExtraArgs` に、次のエディタでエンジンに何かを実行させる引数を含められるようにする。コンソールコマンド（`-ExecCmds=` など）、コマンドレット、Python、コンソール変数、`-ini:UAIP:` 以外の `-ini:`、プラグインの読み込み、外部コマンドの入口（メッセージバス、Remote Control、名前付きパイプ）です。これがないと、そのような要素は `PolicyViolation` で拒否され、要素の位置と種類とこのキーの名前を示し（引数そのものは示さない）、何も変わりません。reload が追加の起動引数を変えられるようにするものではなく、それには引き続き `allow_reload_launch_command` が要ります。UAIP 自身の制限を外す引数や、別のファイルから ini の設定を読ませる引数の拒否も解除しません。この経路で通った reload は、メッセージの末尾に注記が付きます。環境変数オーバーライド：`UAIP_ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS`（`1`）。[reload が既定では変えないもの](#reload-が既定では変えないもの) を参照 |
| `allow_reload_bridge_code` | bool | `false` | 受け取って無視します。Bridge は単一の実行ファイルで、読み直すソースファイルがありません。値が設定されていると、起動時のログと `uaip_get_editor_status` の `Result.IgnoredSettings` で知らせます。`install` / `repair` は `config.json` から取り除きます。環境変数オーバーライド：`UAIP_ALLOW_RELOAD_BRIDGE_CODE`（`1`） |
| `allow_reload_project_switch` | bool | `false` | `uaip_reload_config` で `uproject_path` を変えられるようにする（引数 `UProjectPath` でも `config.json` でも）。既定ではプロジェクトのパスは Bridge の起動時の値のままで、変える reload は `PolicyViolation` で拒否され、何も変わらない。これはゲストモード（`attach_only`）でも同じ。プロジェクトは、エディタが読む `Config/DefaultUAIP.ini`（`[UAIP.SafetyPolicy]` を含む）を決めるので、`true` にすると、reload で別のプロジェクトの許可設定へ切り替えられるようになり、安全性が下がる。`allow_reload_launch_command` とは独立で、片方を `true` にしても、もう片方の拒否は外れない。同じパスの別の表記（大文字小文字・区切り文字・`.` / `..`）は、このキーの値を問わず同じプロジェクトとして通り、今の表記が保たれる。今のパスが UNC や相対パスのときは、文字列が完全に同じ場合だけ「同じ」とみなす。Bridge が起動したエディタが動いている間は、切り替えは引き続き拒否される。採用したパスが UNC のパスなら、その後の処理がネットワークの共有へアクセスしうる。プロジェクトを切り替えた reload は、メッセージの末尾に注記が付く。Bridge の起動時にだけ読まれ、`true` のときはインストーラが警告する。[reload が既定では変えないもの](#reload-が既定では変えないもの) を参照。環境変数オーバーライド：`UAIP_ALLOW_RELOAD_PROJECT_SWITCH`（`1`） |
| `allow_unverified_port_owner` | bool | `false` | Windows では、Bridge がエディタのポートを持っているプロセスを確かめる。確かめられないとき（OS への問い合わせが毎回失敗する、持ち主が見えない）は、既定では止まってコマンドを送らない。自分が起動したエディタが対象なら、そのエディタは閉じずに残す。`true` にすると、そのときに限り、Windows 以外と同じくプロジェクトの確認だけで進む（同じプロジェクトを開いた別のエディタとは見分けられなくなる）。別のプロセスがポートを持つと確かめられた場合には効かない。環境変数オーバーライド：`UAIP_ALLOW_UNVERIFIED_PORT_OWNER`（`1`） |

`role_name` も、Bridge の起動時にだけ読まれます。Bridge と UAIP プラグインのバージョン互換性の確認は、環境変数 `UAIP_BRIDGE_SKIP_VERSION_CHECK` を `true` か `1` にすると、このプロセスだけ止められます（`config.json` のキーはありません）。`0` と `false` は確認を残し、それ以外の値は無視されます（確認は行われ、`uaip_get_editor_status` の `IgnoredSettings` に名前が載ります）。止めたときは起動時に警告をログに出し、`uaip_get_editor_status` が `VersionCheckSkipped: true` を返します。起動時に 1 回だけ読まれ、reload では変わりません。

`allow_unverified_attach` も、Bridge の起動時にだけ読まれます。Bridge が自分で起動して今も手元に持っているエディタの確認には使われず、既に起動しているエディタへのアタッチと、自己再起動した後継エディタの採用に効きます。

## `editor_path` に `.bat` を指定するとき

`editor_path` には `UnrealEditor.exe` の代わりに `.bat` / `.cmd` のラッパーを指定できます。バッチファイルは引数を `cmd.exe` 経由で渡すため、拡張子が `.exe` 以外（拡張子なしを含む）のときは、Bridge が次の保護を加えます。

- **引数を検査する。** 引数（追加の起動引数・プロジェクトのパス）に、`cmd.exe` が解釈し直す文字 — `%` `!` `^` `&` `|` `<` `>` `"` `(` `)` や改行 — が含まれていれば、エディタを起動しません。エラーは `Failed to start editor:` で始まり、何番目の引数が問題かを示し（値そのものは表示しません）、その文字を取り除くか `editor_path` をエディタの実行ファイルに向けるよう案内します。`uaip_get_editor_status` は `STOPPED` になり、設定を直して Bridge を起動し直すまで、同じ拒否が続きます。
- **全ての引数を二重引用符で囲んで渡す。** `.bat` は `,` `;` `=` でも引数を区切るためです。プロジェクトのパスに `=` が含まれていれば拒否します（`uproject_path` を直してください。reload で直せます）。`.exe` のときも、プロジェクトのパスは常に引用符で囲みます。
- **中身の指紋を取る。** Bridge は起動したときに `.bat` の中身を控え、動いている間はそのファイルを開いたままにして、書き換え・改名・削除ができないようにし、起動のたびに直前にもう一度中身を比べます。変わっていればエディタを起動しません。エラーは `Failed to start editor:` で始まり、ファイルが Bridge の起動の後に変わったので、ファイルを確かめてから Bridge を起動し直すよう案内します。ファイルを開いたままにできない（他のプログラムが書き込みで開いている）とき、または Bridge の起動時に読めなかったときも、エディタを起動しません。

制約：括弧を含むパスのプロジェクトは `.bat` 経由では起動できません。`=` を含むパスのプロジェクトも起動できません。**Bridge が動いている間は、`.bat` を自分で編集することもできません** — 先に MCP クライアントを切ってください。`.bat` がさらに呼ぶファイルの書き換えは検知しません。

## プロジェクトごとに `http_port` を分ける

同じ `http_port`（既定は `8765`）を使う 2 つのプロジェクトが、ほぼ同時にエディタを起動すると、ポートを取り合うことがあります。取れなかった側の Bridge はそれに気づき、ポートを持っているエディタにはコマンドを送らず、起動したばかりの自分のエディタを閉じ（既に使い始めていたエディタは閉じません）、理由を添えて拒否します。`uaip_get_editor_status` は `PORT_OCCUPIED`（理由 `LAUNCHED_EDITOR_LOST_PORT`）を表示します。取り合いそのものを避けるには、プロジェクトごとの `config.json` に別々の `http_port` を設定し（エディタも対応する `-uaip-http-port` で起動します）、またはもう一方のエディタを閉じてください。

## ポートを手放した後も動き続けるエディタ

Bridge が起動したエディタがポートで応答しなくなっても、プロセスが動き続けている場合（固まった、`.bat` ラッパーだけが残った、など）、Bridge はそれを「まだ動いている」と覚え、**終了するまで同じプロジェクトの 2 本目を起動しません**。新しいエディタが要るのはポートに誰も応答していないときだけで、その呼び出しは拒否され、`uaip_get_editor_status` は「エディタがまだ動いている。ポートで応答すれば次の呼び出しがつなぐ。応答しなければ手で閉じる。閉じた後の呼び出しが新しく起動する」と案内します。同じプロジェクトのエディタがポートで応答していれば、今までどおりそれにつなぎます。

- **記録は Bridge をまたいで残ります。** 覚えたエディタは、プロジェクトのロックファイルと同じフォルダの記録ファイル `<プロジェクト>/Saved/UAIP/mcp_proxy.lock.survivors.json` に書かれます。MCP の再接続（`editor_path` を変えての再接続を含む）、Bridge の強制終了、別セッションの Bridge、エディタが残ったまま `.bat` ラッパーだけが終了した場合でも残ります。記録ファイルを書けないときはエディタを起動しません。ロックファイルを使えない環境では、警告を出して今までどおり起動し、記録も使いません（Bridge をまたいだ 2 本目の防止は効きません）。
- **エディタを閉じれば足ります。** 覚えたエディタが終了すれば、次の呼び出しが新しく起動します。ファイルを消す必要はありません。記録したエディタが全て終了したことを Bridge が確かめると、記録ファイルは Bridge が消します。
- **OS に動いているかを確かめられないとき**は、動いているとみなして起動しないままになり、記録ファイルも消しません。拒否と `uaip_get_editor_status` に記録ファイルの場所が載るので、そのエディタが既に無いことを確かめたら、**人がそのファイルを削除してください**。動いている Bridge も次の呼び出しから起動できます。
- エディタが起動する常駐プロセス（`zenserver.exe` など）は記録しません。記録ファイルを書き換えられる人は、偽の記録で起動を止められます（止められるのは起動だけです）。

## タイムアウトの不変条件

Bridge はタイムアウト設定を検証し、どの不変条件が破られたかによって異なる挙動を取ります。

- `health_poll_interval_seconds` < `unresponsive_timeout_seconds` < `command_timeout_seconds`、かつ `unresponsive_timeout_seconds` < `http_startup_timeout_seconds`。この 4 値は**ひとまとまりのプロファイル**として扱われ、いずれか 1 つの比較でも破られると **4 値すべて**が既定値へ戻される（Bridge のログに警告が出力される）。中途半端なプロファイルのまま起動することはない。
- `handshake_timeout_seconds` < `command_timeout_seconds` は独立して検証され、違反時は `handshake_timeout_seconds` のみが既定値へ戻される。
- `TransportTimeouts.HTTP`（エディタ自身の非同期コマンドタイムアウト。既定 `120`）`<` `command_timeout_seconds` は、ハードコードされた定数ではなく**起動/アタッチ直後にエディタの `HealthCheck` 応答から取得した実値**に対して検証される。違反時は警告ログのみで、起動をブロックしたり値をリセットしたりはしない（このチェックが走る時点でエディタプロセスは既に生きているため）。`command_timeout_seconds` をエディタの実際の非同期タイムアウトより小さく設定すると、エディタ側ではまだ実行を継続してよいコマンドを Bridge 側が先に諦めてしまうことになる。詳細は [長時間コマンドと 120 秒の非同期タイムアウト](usage.md#長時間コマンドと-120-秒の非同期タイムアウト) を参照。

`inflight_suppression_max_seconds` という独立キーは存在しない。`scenario_timeout_seconds + 60` の導出値であり、境界で scenario ルート自体のタイムアウトとレースしないようにするための設計。

## 実行時の config リロード（`uaip_reload_config`）

`uaip_reload_config` を使うと、**MCP クライアントを再起動せずに** config の変更を適用できます。`config.json` を読み直し、起動パラメータが現セッションと異なる場合は実行中のエディタをシャットダウンして次回ツール呼び出し時に再起動をスケジュールします。

```
uaip_reload_config()
→ { "EditorRestartScheduled": true/false, "EditorPath": "...", ... }
```

**オプション引数**（セッション限りのオーバーライド。`config.json` には書き込まれない）:

| 引数 | 効果 |
|---|---|
| `EditorPath` | `config.json` を編集せずに実行時でエンジンバージョンを切り替える |
| `UProjectPath` | このセッション限り別の `.uproject` を使用する。Bridge の起動時に `allow_reload_project_switch` が `true` だったときだけ受け付けられる。そうでなければ、違うパスは拒否され、今のパスだけが受け付けられる |
| `EditorExtraArgs` | エディタに追加するコマンドライン引数を文字列配列で指定する — 例: メモリ破壊の調査に `["-stomp2malloc", "-MallocStomp2MinSize=65", "-MallocStomp2MaxSize=80"]` |

**既定では、このうち `EditorPath`・`EditorExtraArgs` と、今と違う `UProjectPath` は拒否され**、reload 全体が何も変えません。`EditorPath` と `EditorExtraArgs` は `allow_reload_launch_command` を `true` にして Bridge を起動したときだけ、今と違う `UProjectPath` は `allow_reload_project_switch` を `true` にして起動したときだけ使えます（2 つは独立です）。[reload が既定では変えないもの](#reload-が既定では変えないもの) を参照してください。

`EditorExtraArgs` は他の 2 つと振る舞いが異なります：

- 追加引数を**丸ごと置き換え**、`[]` で消します。省略すると現在の値を**保ちます**。初期値は環境変数 `UAIP_EDITOR_EXTRA_ARGS`（空白区切り。空白を含む値はダブルクォートでまとめる）から読み、`config.json` に対応するキーはありません。
- 効くのは **Bridge が次にエディタを起動するとき**で、起動中のエディタには効きません。これだけを変えてもエディタは終了しません（`EditorRestartScheduled` は `false` のまま）。すぐ反映するには `UAIP.Editor.Workspace.ShutdownEditor` を実行してください。次のツール呼び出しで新しい引数のエディタが起動します。ゲストモード（`attach_only`）の Bridge はエディタを起動しないため、引数が使われることはありません。
- 置き換えるまで有効なまま残り、クラッシュ後の再起動にも引き継がれます。不要になったら `EditorExtraArgs=[]` で消してください。現在の値は、応答の `Result.EditorExtraArgs` と `uaip_get_editor_status` の `Result.Config.EditorExtraArgs` のどちらでも確認できます。
- 1 要素に 1 引数を、外側のクォート無しで書きます：`"-abslog=C:\\My Logs\\Editor.log"`。
- 次の値は拒否され、設定は変わりません。UAIP の制限を外す引数や、別のファイルから UAIP の設定を読ませる引数は `PolicyViolation`（`Result.DeclineReason` に拒否の区分が入ります）、それ以外は `InvalidParams` です：`-uaip-` で始まるフラグ（ポート・MCP モード・シナリオルートは Bridge 自身が管理する。SafetyPolicy のフラグ `-uaip-policy-*` とエンジン標準の `-ini:UAIP:` 上書きも、クライアントが自分の制限を外せないように拒否する。これらはプロジェクトの `Config/DefaultUAIP.ini` の `[UAIP.SafetyPolicy]` で設定する。`-ini:UAIP:` だけは、`allow_reload_uaip_ini_override` を `true` にして Bridge を起動したときは受け付ける）、`-unattended`（代わりに `launch_attended` を使う）、`-nopause`（常に渡している）、空の要素、制御文字を含む要素。`UAIP_EDITOR_EXTRA_ARGS` に同じ値があると Bridge は起動を拒否します。ただし `-ini:UAIP:` は、この環境変数ではそのまま受け付けます（エージェントではなく人が書く値のため）。

`config.json` 編集後の典型的な手順：

1. `config.json` を編集（例：`enable_scenario: true`）
2. `uaip_reload_config()` を呼び出す — Bridge が変更を検出してエディタ再起動をスケジュール
3. 次の `uaip_execute` 呼び出し時に新しいパラメータでエディタが起動する

### リロードがエディタを止めることになる場合

エディタのパス・uproject のパス・HTTP ポート・シナリオのフラグ（`enable_scenario`）・`launch_attended` の 5 つは、起動し直したエディタでしか効きません。これらのどれかが変わると、次のツール呼び出しで新しい設定のエディタを起動できるよう、リロードは実行中のエディタを止める必要があります。止めてよいかどうかは、そのエディタを誰が起動したかで決まります。

- **この Bridge が起動したエディタ**には終了（`ShutdownEditor`）を依頼し、リロードは成功します。エディタが断った場合（例：読み取り専用の安全設定）は、その応答をそのまま返し、何も変えません。次のツール呼び出しで、新しい設定のエディタが起動します。
- **この Bridge が起動していないエディタ**は、リロードでは止めません。`RestartEditor` の後のエディタ（エディタ自身が起動するので、Bridge はつないだだけ）、MCP 再接続でつないだエディタ、Bridge が接続していないのに設定のポートで応答しているエディタが該当します。リロードは何も変えずに拒否され、応答に手順が書かれます。AI 側の操作でエディタを起動・再起動したと**分かっている場合だけ**、`uaip_execute` で `UAIP.Editor.Workspace.ShutdownEditor` を送ってから、もう一度 `uaip_reload_config` を呼びます。そうでなければ、持ち主にエディタを閉じてもらうか、変更を見送ってください。この手順を踏まずにリロードを繰り返しても、同じ結果になります。その間も Bridge は使える状態のままで、ほかのコマンドはエディタに届きます（`uaip_get_editor_status` の `Ownership` は、`OWNED` が Bridge の起動したエディタ、`ATTACHED` がつないだだけのエディタです）。
- **ポートで何も応答していない**場合：リロードは何も止めずに成功し、次のツール呼び出しで新しい設定のエディタが起動します。
- **エディタが再起動または入れ替わりの確認の途中**の場合（例：`RestartEditor` の直後で、新しいエディタをまだどのコマンドも確認していない）：リロードは拒否されます。何かコマンドを 1 つ送ってエディタに届いてから、もう一度リロードしてください。

HTTP ポートを変える場合も同じ規則です。以前は、古いエディタを残したまま新しいポートに 2 つ目のエディタを起動することがありましたが、今はその場合にリロードが拒否されます。

ほかのツール呼び出しが実行中のときや、エディタの起動・切り替えが裏で続いているときも、リロードは何も変えずに拒否されます。終わってから再試行してください。リロードの実行中は、ほかのツール呼び出し（`uaip_get_editor_status` と 2 つ目の `uaip_reload_config` を含む）は何もせずにすぐ断られます。リロードが終わってから送り直してください。通常は長くても数十秒で終わります。それを大きく過ぎても断られ続けるとき（1 分半ほど）は、メッセージが「リロードが終わっていない」に変わるので、MCP を再接続してください。AI 側で取り消したリロードも、Bridge の中では最後まで進んで設定が反映されることがあります。反映されたかどうかは `uaip_get_editor_status` の `Result.Config` で確認できます。

**ゲストモード（`attach_only`）** ゲストの Bridge はエディタを起動も停止もしないので、上の拒否は当てはまらず、応答は `EditorRestartScheduled: false` になります。接続していた場合は、リロードが接続を切ります（エディタは止めません）。次のコマンドは 1 回だけ断られ（断りには「エディタは止めていない。そのまま再試行する」と書かれます）、その次からそのエディタのポートで応答しているエディタにつながります。接続を切っている間、ポートで応答しているものがあれば `uaip_get_editor_status` の `RecommendedAction` は `PROCEED:` で始まり（次のコマンドが確かめてつなぎます。起動はしません）、応答がなければ従来の `CHECK CONFIGURATION:` です。接続していなかった場合は、新しい設定が次につなぐエディタに使われます。前のリロードで接続を切ったまま、まだコマンドを送っていなければ、その次のコマンドは 1 回だけ断られます。ゲストモードで `EditorExtraArgs` だけを変えた場合は、引数が使われないことが応答に書かれます。以前は「次のツール呼び出しでエディタが起動し直される」（`EditorRestartScheduled: true`）と誤って答えていました。当てはまるのは「再起動・入れ替わりの確認の途中」と「ほかの呼び出しの実行中」の拒否だけです。

**同じリロードで `attach_only` を切り替えた場合** `attach_only` だけを切り替えたリロード（新しいエディタが要る設定は変えていない）は、エディタを止めず、次のツール呼び出しも断られません。応答は、Bridge がこれからエディタを起動するのか、もう起動しないのかを答えます（`EditorRestartScheduled: false`）。同じリロードで新しいエディタが要る設定も変えた場合は、拒否されるかどうかはリロード前のモードで決まり、通ったときの応答は、切り替えた後のモードで次のツール呼び出しがどう動くかを答えます。ゲストモードをやめた場合は、次のツール呼び出しで新しい設定のエディタが起動します（`EditorRestartScheduled: true`）。このリロード自体は何も止めていないので、ポートでまだ応答しているエディタがあれば先に閉じてください。閉じないと、次のツール呼び出しはポートが空くのを待ったうえで「The config reload did not ask any editor to exit ... Close the editor holding the port, then retry.」と断られ、新しいエディタは起動しません。ゲストモードにした場合は、Bridge はエディタを起動しなくなります（`EditorRestartScheduled: false`）。次のツール呼び出しは 1 回だけ断られ（エディタは止めていない。そのまま再試行する）、その次からポートで応答しているエディタにつながります。

### reload が既定では変えないもの

reload が変えるのは、AI が新しい何かを実行させるのに使えない設定だけです。

- **起動コマンドは Bridge の起動時に固定される。** `editor_path`・追加の起動引数（`EditorExtraArgs`）・`enable_scenario`・`launch_attended` は、Bridge を起動したときの値から変わりません。これらを `uaip_reload_config` の引数で渡しても、`config.json` を書き換えてから reload しても、reload 全体が `PolicyViolation` で拒否され、何も変わらず、エディタの再起動も停止も起きません。同じ値の再指定は拒否されません。`config.json` が書き換わっていた場合、応答は変わった項目と新しい値を挙げ、MCP クライアントを再接続するとその値でエディタが起動されるので、先に確かめるよう案内します。reload が通った場合でも、`config.json` が書き換わったままなら、同じ案内が警告として返ります。このため、`uaip_reload_config(EditorPath=...)` でエンジンのバージョンを切り替える運用は、`allow_reload_launch_command` を `true` にしたときだけ使えます。
- **Bridge 自身の実行ファイルは差し替わらない。** Bridge は起動時の実行ファイルで動き続けます。Bridge は起動時に自分の実行ファイルのパスとハッシュを記録します。その後に実行ファイルが差し替えられた場合（例：`repair`）、`uaip_reload_config` と `uaip_get_editor_status` が知らせます。新しい実行ファイルで動かすには MCP クライアントを再接続してください。
- **プロジェクトのパスは Bridge の起動時に固定される。** `uproject_path` は、Bridge を起動したときの値から変わりません。今と違う `UProjectPath` を `uaip_reload_config` に渡しても、`config.json` の `uproject_path` を書き換えてから reload しても、reload 全体が `PolicyViolation` で拒否され、何も変わりません。ゲストモード（`attach_only`）でも、reload が `attach_only` をどう変えるかに関わらず同じです。プロジェクトはエディタが読む `Config/DefaultUAIP.ini` を決めるので、切り替えを許すと、エージェントが別のプロジェクトの許可設定を借りられてしまうためです。同じパスの再指定は、別の表記（大文字小文字・区切り文字・`.` / `..`）を含めて拒否されません。今の表記が保たれ、エディタも止まりません（今のパスが UNC や相対パスのときは、文字列が完全に同じ場合だけ「同じ」とみなします）。`config.json` が書き換わっていた場合、応答は変わった項目を挙げ、MCP クライアントを再接続するとその値で Bridge が起動されるので、先に確かめるよう案内します。reload が通った場合でも、`config.json` が書き換わったままなら、同じ案内が警告として返ります。プロジェクトを切り替えるには、`config.json` の `uproject_path`（または `UAIP_UPROJECT_PATH`）を書き換えて MCP クライアントを再接続するか、`allow_reload_project_switch` を `true` にして Bridge を起動します。`true` なら、Bridge が起動したエディタが動いていないときに切り替えが通り、応答の末尾に、次のエディタが新しいプロジェクトの `Config/DefaultUAIP.ini` を読む旨の注記が付きます。認証トークン・接続先の記録・ロールのトークンを読む場所も、新しいプロジェクトの下に変わります。`allow_reload_launch_command` はこの拒否を外さず、`allow_reload_project_switch` は上の起動コマンドの拒否を外しません。`allow_reload_launch_command` を `true` にした環境では、エージェントは任意の実行ファイルと起動引数を選べるので、プロジェクトのパスの固定は単独では保証になりません。
- **従来どおり reload で変えられるもの：** `http_port`、そのほか起動コマンドとプロジェクトのパスに関わらない設定。Bridge が起動したエディタがまだ動いている間は、プロジェクトを切り替える reload（`allow_reload_project_switch` のときだけ可能）は何も変えずに拒否されます。そのエディタを閉じて（`ShutdownEditor`、または手で）から、もう一度 reload してください。

- **`EditorExtraArgs` の `-ini:UAIP:` 上書きは拒否される。** `allow_reload_launch_command` で reload が追加の起動引数を変えられる場合でも、`-ini:` で UAIP の ini を対象にする要素は拒否されます。次のエディタ起動で `[UAIP.SafetyPolicy]` を置き換えられてしまうためです。受け付けるには、Bridge を起動する前に `allow_reload_uaip_ini_override` を `true` にします。引数を変えること自体には、引き続き `allow_reload_launch_command` が要ります。環境変数 `UAIP_EDITOR_EXTRA_ARGS` は人が書く値なので対象外です。`UProjectPath` に `-ini:UAIP:` を埋め込む経路は、パスが今の値と違うので、`allow_reload_uaip_ini_override` に加えて `allow_reload_project_switch` も要ります。`allow_reload_project_switch` だけを `true` にした場合は、`PolicyViolation` で拒否され、`Result.DeclineReason` は `UaipIniOverride` です。

- **⚠️ エンジンに何かを実行させる引数は、`EditorExtraArgs` で拒否される。** `allow_reload_launch_command` で reload が追加の起動引数を変えられる場合でも、新しい要素（今有効な引数にまだ無いもの）がコンソールコマンド、コマンドレット、Python、コンソール変数、`-ini:UAIP:` 以外の `-ini:`、プラグインの読み込み、外部コマンドの入口（メッセージバス、Remote Control、名前付きパイプ）を含むと、Bridge を `allow_reload_engine_command_arguments` を `true` にして起動していない限り、`PolicyViolation` で拒否されます。応答には、該当した全ての要素を位置と種類つきで並べ、設定の名前を示します。引数そのものは示しません。何も変わらず、エディタも再起動しません。
- **⚠️ 別のファイルから ini の設定を読ませる指定は、新しい要素の全てで拒否される。** 名前が `INI=` で終わるスイッチ（例: `DEFENGINEINI=`、`ENGINEINI=`、`-cvarsini=`、別の値の中にある `-Foo=Mini=1` も数えます）は `PolicyViolation` で拒否され、`allow_reload_engine_command_arguments` でも `allow_reload_launch_command` でも解除されません。そうした設定はプロジェクトの Config に書いてください。`allow_reload_launch_command` が `false` のときは、引数を変えること自体が、以前と同じく先に `PolicyViolation` で拒否されます。1 回の reload が両方の種類に当たったときは、全ての要素を並べた `PolicyViolation` が 1 つ返ります。`-uaip-...`、`-ini:UAIP:`、ファイルを読む引数の拒否も `PolicyViolation` を返し、`Result.DeclineReason` に区分が入ります。
- **新しい要素だけを判定する。** 今有効な引数にすでにある要素（人が `UAIP_EDITOR_EXTRA_ARGS` で入れたものも含む）は、以前どおり通し、出現ごとに数えます。今有効な引数に 1 つあるものを 2 回渡すと、2 つ目は新しい要素になります。例外はダブルクォートです。いずれかの要素が奇数個の `"` を含み、かつリストが今有効なものと同一でないときは、クォートがまわりの要素の読み方を変えうるので、全ての要素を判定します。
- **外した要素は、そのままでは戻らない。** `EditorExtraArgs` はリスト全体を置き換えるので、ある reload で外した要素は、後の reload でまた渡すと新しい要素として数えられ、上のとおり拒否されます。戻すには `allow_reload_engine_command_arguments` が要ります。
- **⚠️ 新しいプロジェクトのパスも調べる。** `allow_reload_project_switch` があっても、ダブルクォートを含む `UProjectPath` は `InvalidParams` で拒否されます。空白（全角の空白を含む。エンジンは空白の後ろを別のフラグとして読むため）の直後に `-` か `/` があるパスや、最初の語の後に `Commandlet` で終わる語があるパスは、`PolicyViolation` で拒否されます。後者は `Result.DeclineReason` が `CommandletLaunch` で、前者に `Result.DeclineReason` はありません。パスは示しません。意図的に広くしてあり、`C:\Projects\-Game\X.uproject` も拒否されます。今有効なパスと同一のものはこの 2 つの規則では拒否されず、引数の名前に似ているだけの語（`C:\Projects\CommandletSamples\X.uproject`）は通ります。これとは別に、`UProjectPath` には `EditorExtraArgs` の要素と同じ審査がかかります。`-uaip-`、`-ini:UAIP:`、ファイルを読み込ませるスイッチを含むパスは、今有効なパスと同じでも `PolicyViolation` で拒否され、`Result.DeclineReason` に区分が入ります（`-ini:UAIP:` は `allow_reload_uaip_ini_override` が `true` なら通ります）。制御文字を含むパスは `InvalidParams` です。

従来の挙動に戻すには、Bridge を起動する**前**に、`config.json` の `allow_reload_launch_command`・`allow_reload_project_switch` を `true` にします（または環境変数を設定します）。いずれも Bridge の安全性を下げる設定で、reload では切り替えられません。
