---
id: opencode-agent-alignment
title: OpenCode エージェント整合 — npm パッケージ起動経路・hook 配線検証・resume/model parity
area: core
version: 3
revision: 1
status: retired
depends_on: []
issues:
  - 3151
supersedes_issues:
  - 3151
---

# OpenCode エージェント整合 — npm パッケージ起動経路・hook 配線検証・resume/model parity

> 廃止の記録（2026-12-29）：オーナー決定（2026-12-25）により、Hermes Agent、OpenClaw、OpenCode は gwt の対応ツールではなくなった。本仕様は経緯の記録として残す。今も有効な契約は specs/core/tools-and-accounts.md の FR-055（前の作業が開けること、保存済みの設定と履歴を消さないこと）だけである。

> 転記注記：出典は Issue #3151 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed。第2弾「Launch wizard parity」を含む）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜4 を AC-001〜AC-004 へ、第2弾の AS-5〜AS-7 を AC-005〜AC-007 へ、成功基準を AC-008〜AC-011 へ対応づけた。FR-001〜FR-011 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の plan / tasks 節は転記対象外。実装過程で確定した前提の変化（FR-004 の前提条件が偽であること、npm package 経路の廃止、AS-2 の未了）は差異注記として記録し、本文は原文どおり転記した。本 SPEC は v1 と Launch Wizard parity が出荷済みとして 2026-10-16 に PM が close した。

## 目的と対象範囲

ユーザーが gwt から OpenCode エージェントを起動できず、`PTY creation failed: Unable to spawn opencode because: No viable candidates found in PATH` で失敗する事象が報告された。investigation-first で調査した結果、原因は `crates/gwt-agent/src/types.rs` の OpenCode descriptor が `package_name: None` になっていることと確定した。

`resolve_runner`（`crates/gwt-agent/src/launch.rs`）は `package_name` が `Some` のときだけ npm パッケージ runner（bunx→npx）経由で起動し、`None` の場合はバージョン選択に関係なく常に PATH 上の生 `opencode` バイナリを spawn する。Claude Code（`@anthropic-ai/claude-code`）と Codex（`@openai/codex`）は `package_name` が設定済みのため npx/bunx 経由で取得・起動できるが、OpenCode だけこの経路に接続されていない。native install していない環境では生バイナリが見つからず失敗する。

公式ドキュメントで、OpenCode の npm パッケージ名は `opencode-ai`（bin 名は `opencode`）であり、`bunx opencode-ai` / `npx opencode-ai` で起動可能であることを確認した。加えて、OpenCode の起動引数（`--model`/`--continue`/`--session`）自体は公式 CLI の正規フラグで正しいが、hook 配線には未検証の疑義がある。gwt は `.gwt/opencode/opencode.json` に `{"plugin": ["./plugins/gwt-hooks.js"]}` を書き env `OPENCODE_CONFIG_DIR` を渡すが、公式仕様では `opencode.json` の `"plugin"` キーは npm パッケージ名の配列であり相対ファイルパスは想定外で、ローカル JS プラグインは `plugins/` ディレクトリから自動ロードされる。このため生成 `opencode.json` が冗長/無効で hook bridge が実際に発火していない恐れがある。本 SPEC では起動経路の修正に加え、hook 配線・permission・resume・model の parity を実機検証して整合させる。

第2弾として、Hermes 整合（hermes-agent-alignment、#3152）に倣い Launch wizard parity（model free-text、未設定 banner、in-pane setup launcher）を OpenCode にも適用する。OpenCode auth は global（`$XDG_DATA_HOME/opencode/auth.json`、`OPENCODE_CONFIG_DIR` では隔離されない＝実機確認）のため、Hermes の credential bridge / config merge は不要である。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- bunx→npx の既定優先順の変更（本人選択で bunx 優先を維持。postinstall stub が再発した場合の npx 優先化は follow-up Issue とする）。
- Windows 固有の shim 正規化で既存 `package_runner_candidates` の流用範囲を超える対応（#2981/#2062/#2192 系の別 Issue に委譲）。
- OpenCode 以外のエージェント（Hermes/OpenClaw/Gemini 等）の hook/起動経路の見直し。

第2弾の追加の対象外：credential bridge / config merge（OpenCode auth は global、不要）、provider 動的列挙（OpenCode は `--model provider/model` 1 本の free-text で足り、auth.json からの provider 列挙は follow-up）、OAuth ブラウザ自動起動（pane では `opencode auth login` の URL 手動起動を許容）。原典は同じ節に「構築する `command_override` 機構は Hermes #3152 FR-006 launcher の follow-up にも再利用可（別 Issue）」も挙げている。

## 用語

- **package runner**: bunx または npx を介して npm パッケージを取得・実行する起動経路。`package_name` が `Some` のエージェントが使う。
- **生バイナリ起動**: PATH 上の実行ファイル名（例 `opencode`）を直接 spawn する起動経路。`version == "installed"` または `package_name: None` で使われる。
- **hook bridge**: エージェント側プラグインから `gwtd hook provider-event opencode <event>` を呼び出して gwt のフックへ橋渡しする仕組み（`crates/gwt-skills/src/provider_hooks.rs`）。
- **OPENCODE_CONFIG_DIR**: OpenCode が agents/commands/modes/plugins を探索する config ディレクトリを指す環境変数。gwt は `<worktree>/.gwt/opencode` を渡す。
- **postinstall stub**: `opencode-ai` が postinstall で platform 固有バイナリを取得する方式で、bunx 単発実行時に実体でなく stub が残りうる既知パターン（社内 #2981 と同根）。

## 振る舞い

gwt 利用者が Launch wizard から OpenCode を選んで起動したとき、Codex/Claude Code と同様に npm パッケージ（`opencode-ai`）経由で TUI が立ち上がり、native install の有無に依存せず使い始められる。さらに gwt の hook telemetry が OpenCode セッションでも他エージェントと同様に機能する。

1. **bunx 起動成功**: Given native `opencode` バイナリは無く bunx は利用可能な環境、When Launch wizard で OpenCode（version: latest）を起動、Then `bunx opencode-ai@latest` で TUI が起動し `No viable candidates found in PATH` エラーが出ない。
2. **hook 発火**: Given gwt worktree で OpenCode を起動、When エージェントがツールを実行、Then `gwtd hook provider-event opencode tool.execute.before` が発火し gwtd ログ/Board で確認できる（session.created/message.updated/tool.execute.before/tool.execute.after/session.idle の 5 イベント）。（2026-12-25 補足：今の OpenCode では、session.created と session.idle は `event` フックで、利用者の発言は `chat.message` で届く。届け方の正本は skill-system-and-hooks FR-233）
3. **欠落時の親切なエラー**: Given native バイナリも bunx/npx も無い環境、When OpenCode 起動を試みる、Then install 導線（`npm i -g opencode-ai` / curl install / brew）を含む actionable なエラーカードが表示される。
4. **resume 引数**: Given resume 対象 session id がある、When Resume で起動、Then `--session <id>` が渡る。session id 無しの Continue では `--continue` が渡る。
5. **AS-5（model free-text、第2弾）**: Given wizard で OpenCode 選択、When model に `provider/model`（例 `anthropic/claude-sonnet-4-5`）を入力、Then `build_opencode_args` が `--model <value>` を emit する（空なら省略し OpenCode config 既定に委譲）。
6. **AS-6（未設定 banner、第2弾）**: Given `~/.local/share/opencode/auth.json` の credentials が 0 件、When wizard で OpenCode 選択、Then ノンブロッキング未設定バナーが表示される（`available` 維持、`opencode auth login` / `/connect` を案内）。credentials ≥1 ならバナー非表示。
7. **AS-7（in-pane setup launcher、第2弾）**: Given 未設定バナーの「Run OpenCode setup」を実行、Then `bunx opencode-ai@latest auth login`（installed 時は生 `opencode auth login`）が新しい pane で起動する。

## 機能要件

- **FR-001**: OpenCode descriptor の `package_name` を `Some("opencode-ai")` に設定し、version 選択時は package runner（bunx→npx）、`installed` 選択時は生バイナリ起動とする。（一部置き換え、2026-12-25 に明記：npm package を package runner で起動する経路は廃止した（冒頭の差異注記）。インストール済みの実行ファイルで起動することは有効。削除せず明記して残す）
- **FR-002**: version 指定での OpenCode 起動は `bunx opencode-ai@<version>`（bunx 不在時は npx へフォールバック）で spawn され、native バイナリが無い環境でも `No viable candidates found in PATH` で失敗しない。（廃止済み、2026-12-25 に明記：npm package を package runner で起動する経路は廃止した（冒頭の差異注記）。削除せず明記して残す）
- **FR-003**: native バイナリも bunx/npx も無い場合、`crates/gwt/src/app_runtime/launch_errors.rs` に OpenCode 専用分岐を追加し、`is_antigravity_missing_binary_error` と同型の install 導線つき actionable エラーを表示する。
- **FR-004**: OpenCode の hook 配線を実機検証し修正する。`opencode.json` の `"plugin"` に相対ファイルパスを書く現状が無効なら除去し、`OPENCODE_CONFIG_DIR/plugins/` 自動ロードに正しく依存させ、5 つの hook イベントが発火することを確認する。
- **FR-005**: OpenCode の非対話運用（permission）方式を確定する。OpenCode は CLI フラグでなく `permission` config で制御するため、gwt 自動運用で実際に読まれる経路（config 配置を含む）で非対話化を実装する。
- **FR-006**: resume parity を確認する。`--continue`（最新）/`--session <id>`（指定）のマッピングが正しいことを保証し、resume picker（`opencode session list`）の対応有無を本 SPEC のスコープとして明記する。
- **FR-007**: model parity を確認する。`--model provider/model` 形式と、gwt の model 一覧 populate が OpenCode で機能することを保証する。
- **FR-008**（第2弾、wizard model free-text）: `AgentId::supports_freetext_model()` に OpenCode を含め、`current_agent_supports_freetext_model()` 経由で wizard が OpenCode 選択時に model free-text フィールドを表示・`self.model` に plumb する。（廃止済み、2026-12-25 に明記：人は、モデル、熟練度、推論をどの画面でも選ばない（オーナー 2026-12-25「人がモデル選択をする必要はないと思いました」）。後継は specs/monitor/agent-presets.md FR-032。削除せず明記して残す）
- **FR-009**（第2弾、needs-setup 検知 + banner）: `crates/gwt-skills/src/provider_hooks.rs` に `opencode_is_configured(data_home)` =（auth.json 存在 かつ credentials ≥1）と `opencode_is_configured_global()` を実装する（`hermes_is_configured` と対称、data_home は `$XDG_DATA_HOME/opencode` or `~/.local/share/opencode`）。wizard hydrate で `set_opencode_needs_setup`、view `opencode_needs_setup`、`launch-wizard-surface.js` でノンブロッキングバナー。
- **FR-010**（第2弾、in-pane setup launcher）: `ShellLaunchConfig` に `command_override` / `command_args_override`(Option) を追加し `build_shell_process_launch` が override 優先で `ProcessLaunch` を組む。`LaunchWizardAction::RunOpenCodeSetup` を新設し、`resolve_runner(OpenCode, version)` + `["auth","login"]` で Shell launch を完了。banner に「Run OpenCode setup」ボタン。
- **FR-011**（第2弾、capability/telemetry）: types capability に OpenCode を反映、`launch_wizard_action_label` に `run_opencode_setup` を追加する（exhaustive）。

差異注記（FR-004 の前提条件が偽と確定、原典 tasks の実機検証より）：実 opencode 1.17.9 での検証で、(1) `OPENCODE_CONFIG_DIR/plugins/*.js` は自動ロードされる、(2) `opencode.json` の `"plugin": ["./relative.js"]` 相対パスも有効にロードされる（docs は npm パッケージ名のみと示唆していたが実機では機能。doc と実装の乖離）、(3) gwt の現行生成は 1 回だけロードされる（dedup 確認、二重発火なし）ことが確認され、gwt の現行 hook 配線は正当で変更不要と確定した。FR-004 の「無効なら除去」の前提条件は偽である。

差異注記（npm package 経路の廃止、2026-10-16 PM コメントより）：v1 と Launch Wizard parity は出荷済みとして close されたが、その根拠記録に「npm package 経路は 92838587a で廃止済み」とある。FR-001 / FR-002 が定めた package runner 経路は現行コードでは廃止されており、本仕様の当該部分は現行実装と食い違う。現状のまま転記し、差異をここに記録する。

状態注記（AS-2 の未了）：受け入れシナリオ 2（hook callback の発火）は module-load まで実証済みだが、認証済み OpenCode セッションでの callback dispatch の確認は未了のまま close された（原典 Current Baseline：The only unresolved acceptance is authenticated AS-2 callback confirmation）。

## 受け入れ基準

- **AC-001**: 受け入れシナリオ 1（bunx 起動成功）の期待結果を満たす。（廃止済み、2026-12-25 に明記：FR-002 の注記と同じ。削除せず明記して残す）
- **AC-002**: 受け入れシナリオ 2（hook 発火）の期待結果を満たす（認証済み callback 確認は未了。機能要件の状態注記を参照）。
- **AC-003**: 受け入れシナリオ 3（欠落時の親切なエラー）の期待結果を満たす。
- **AC-004**: 受け入れシナリオ 4（resume 引数）の期待結果を満たす。
- **AC-005**: AS-5（model free-text、第2弾）の期待結果を満たす。（廃止済み、2026-12-25 に明記：FR-008 の注記と同じ。削除せず明記して残す）
- **AC-006**: AS-6（未設定 banner、第2弾）の期待結果を満たす。
- **AC-007**: AS-7（in-pane setup launcher、第2弾）の期待結果を満たす。
- **AC-008**: `cargo test -p gwt-agent -p gwt-skills -p gwt --all-features` が GREEN（`build_opencode_args` と `resolve_runner(AgentId::OpenCode, "<version>")` が `opencode-ai` package runner を返すテストを含む）（原典 成功基準）。
- **AC-009**: `cargo clippy --all-targets --all-features -- -D warnings` がエラー無し、`cargo fmt` 差分なし（原典 成功基準）。
- **AC-010**: 実機（browser-check 隔離起動）で AS-1（bunx で TUI 起動・エラー無し）と AS-2（hook 5 イベント発火を gwtd ログで確認）が観察でき、bunx 起動プロセスが stub でなく実体であることを確認できる（原典 成功基準）。
- **AC-011**: プロジェクト全体のテストカバレッジ 90% 以上を維持する（原典 成功基準）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

なし。その他の参照（front matter の depends_on には入れない）：hermes-agent-alignment（#3152、第2弾の前例）、#3160 per-pane overrides（未転記。汎用 override の owner）、#1921 エージェント管理（未判定。provider-neutral launch behavior の owner）、#2981 package-runner npx fallback、#2062 / #2192 / #2948 Windows runner。

## 変更履歴

- v3 r1（2026-12-29、オーナー決定 2026-12-25）：意味変更。対応をやめたため、廃止にした。要件の文は変えていない。
- v1（2026-12-04、#8148）：Issue #3151 から転記。受け入れシナリオ・成功基準へ AC 番号を付番した。
- v1 r2（2026-12-08、#8149）：原典（Issue #3151 の本文）と箇条単位で照合した。機能要件・受け入れ基準の差し替え 0 件、追加 0 件。第2弾の対象外のうち落ちていた 1 項目（`command_override` 機構の Hermes 側 follow-up への再利用は別 Issue）を原文で追記した。
- v1 r3（2026-12-25、#8152）：受け入れシナリオ 2 に、今の OpenCode での届き方と、正本（skill-system-and-hooks FR-233）を補足した。
- v2 r1（2026-12-25、#9052）：意味変更。npm の経路の廃止と、人がモデルを選ばないオーナー決定（2026-12-25）に合わせ、FR-001・FR-002・FR-008・AC-001・AC-005 に置き換えを明記した。元の文面は変えていない。
