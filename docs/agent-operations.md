# Agent Operations Detail

AGENTS.md から移した運用の仕組みと解説です。義務と発動条件は AGENTS.md が正本であり、この文書は「なぜそうなっているか」「詳細はどうなっているか」を置きます。AGENTS.md と矛盾する場合は AGENTS.md を優先し、矛盾を見つけたら直してください。

## 作業の入口と手順例

- 新しい不具合は `gwt-register-issue` で登録する。既存 Issue の修正なら `gwt-execute #N` から始め、同じ課題を再登録しない。
- 仕様との不一致を調べる場合は実装を止める。設計変更を伴う場合の流れは `gwt-discussion → gwt-plan-spec → gwt-execute → gwt-manage-pr`。仕様の登録には下記のファイル方式を使う。
- 委任先にはスキルの手順が自動で伝わらない。例えば GUI 修正の検証を委任するときは、担当範囲・完了条件・検証観点に加えて対象環境の制約と `gwt-verify` を明記する。
- コミット種別はリリース時のバージョン判定に使われる。挙動の修正と説明だけの変更を区別し、前者には `fix:`、後者には `docs:` を使う。

## Merge queue の代替運用と必須チェック（develop の着地経路、Issue #5169）

GitHub merge queue は organization 所有のリポジトリに限定され、User 所有の `akiojin/gwt` では有効化できない（#4937 の実操作は `422 Invalid rule 'merge_queue'`）。2026-10-08 のユーザー裁定で develop の `required_status_checks.strict` を `false` に変更し、必須チェックは維持した。全緑の PR は `BEHIND` でも auto-merge で着地できる。最新 base と組み合わせた事前検証は保証されないため、develop push の post-merge CI で検出し、PM が修正または revert の Issue を起票する。

- **workflow 側の契約:** `test.yml` / `lint.yml` / `build.yml` は、develop push では `release.yml` の中から先行版（RC）ごとに 1 回走る。`coverage-ci.yml` は develop 向けの PR だけで走り、develop push では `coverage-cache.yml` が次の PR のための cache だけを作る。RC は Build・Test・Lint が成功するまで公開されない。PR の同期判定と concurrency（#5059 / #4119）は維持し、push の commit range でファイルを分類する。将来の organization 移行に備え `merge_group` 対応も残す。`crates/gwt/tests/ci_concurrency_contract_test.rs` が固定する。
- **必須チェック（2026-12-30 実測、develop 11 件）:** `Clippy & Rustfmt` / `Test (Rust)` / `Build` / `Test (Python runner)` / `Test (Rust, Windows)` / `Cargo Deny (advisories + sources)` / `Check (Windows)` / `Check (macOS)` / `Test (Windows agent launch)` / `coverage / Rust Coverage` / `Test (Frontend + WebView E2E)`。#5173 により coverage の閾値判定を Clippy から独立した必須チェックへ分離した。main も 11 件で、`coverage / Rust Coverage` の代わりに `check-source-branch` を持つ。必須の検査をやめる時は、先に設定から名前を外し、その後で job を消す（先に消すと、すべての PR が止まる）。現在値は `gh api repos/akiojin/gwt/branches/develop/protection --jq '.required_status_checks'` で strict と contexts を一緒に読む。
- **develop 向け PR で走る検査（`specs/ci/pr-ci-throughput.md` FR-023）:** `Clippy & Rustfmt` / `Cargo Deny (advisories + sources)` / `coverage / Rust Coverage` / `Test (Python runner)` / `Test (Frontend + WebView E2E)`。Rust の全テストは coverage が実行する。`Clippy & Rustfmt` は、Rust を変える PR では Windows だけで使うコードの Clippy も Linux の上で行う（FR-029。手元では `gcc-mingw-w64-x86-64` を入れて `bash scripts/ci-clippy-windows.sh origin/develop`）。dependabot の PR では `Check (Windows)` も走る。残りの必須チェックは同じ名前のまま skipped で報告する。macOS と Windows のテストは RC の前に走るため、その失敗は PR ではなく bug Issue に出る。RC が止まるので、先に直す。main 向けの PR は、coverage を除く検査を走らせる（FR-030・FR-031）。変更の影響が及ばない検査は省く（FR-026）: Python の runner・CI のスクリプト・workflow を変えない PR では `Test (Python runner)`、画面のファイルを変えない PR では画面のブラウザー試験を走らせない。画面のブラウザー試験（headless）は、develop 向け PR では暗い配色の全ケースと、明るい配色の字の読みやすさの試験（`usable-by-everyone.spec.ts`）だけを走らせ、本文に `Headed Evidence: CI` がある PR と RC では両方の配色を走らせる。判定は `scripts/ci_changed_surface.py`。
- **画面を変える PR の見た目の確認（`specs/ci/pr-ci-throughput.md` FR-037、Issue #9104）:** `crates/gwt/web/`、`crates/gwt/web-react/src/`、`crates/gwt/web-mobile/` のどれかを変える develop 向けの PR（`__tests__/` だけの変更を除く）は、本文に見た目の確認の記録が無いと、`Test (Frontend + WebView E2E)` が失敗して取り込まれない。書き方は 3 つ。(1) `Headed Evidence: CI`: CI が headless Chromium で両配色の画像を撮り、その合格の記録を待つ。(2) `Agent Visual Check: pass (何を見たか)`: 自分で画面を描いて見た。(3) `Agent Visual Check: n/a (理由)`: 見える所は変わらない。(2) と (3) は、後から本文に足して、失敗した job だけを流し直せばよい。
- **書式の検査（FR-027）:** Rust の整形、rustdoc の警告、Markdown の書式は、CI・pre-push・`verify.plan` の必須検証のどこでも検査しない。`Clippy & Rustfmt` は必須チェックの名前として残し、中では Clippy・使われていない依存・deny rule・リリース手順・仕様を検査する。
- **必須チェックを追加・改名するときの順序:** 先にその job（develop push / PR / `merge_group` で走るもの）を develop に着地させ、その後で branch protection の contexts を変える。逆順にすると、全 PR が報告されない check を待って止まる。消すときは逆で、先に contexts から外し、その後で job を消す。
- **必須でない検査は流さない（FR-030）:** 検査の job を足すときは、必須の検査にするか、必須の検査が `needs` で結果を求める形にする。落ちても何も止めない検査と、毎晩だけの検査は置かない。`ci_concurrency_contract_test.rs` の `every_check_that_runs_can_stop_a_change` が固定する。
- **develop push run の上限（Issue #5170）:** Release と Coverage Cache は develop push を workflow ごとに 1 つの concurrency group にまとめ、実行中の run を取り消さない。GitHub は実行中の 1 本と最新の待ち 1 本だけを残し、その間の待ち run を取り消す。取り消された push のツリーは最新の待ち run に含まれるため、単独では検証されない。取り消された push の変更ファイルを分類から落とさないよう、`test.yml` は push イベントの範囲ではなく、同じ workflow が最後まで実行した直近の push ツリー以降を分類する（`scripts/ci_push_range.py`。そのツリーが分からない場合はイベントの範囲を使い、分類を理由に job を省かない）。失敗通知の Commit はその run が検証した SHA であり、原因の PR は、同じ workflow でその SHA より前に最後に成功した run 以降のマージ範囲から特定する（直前に完走した run が失敗していた場合、その run 以降だけを見ると原因のマージを取りこぼす）。
- **仕様だけの変更の省略（Issue #5170、`specs/ci/pr-ci-throughput.md` FR-020〜FR-022）:** 変更ファイルがすべて `specs/<領域>/*.json` か `specs/**/*.md` の変更では、仕様検査を含む `Clippy & Rustfmt` だけを実行し、残りの必須チェックは同じ名前のまま skipped で報告する。`Clippy & Rustfmt` は題が `docs(specs)` で始まる PR で job の中から変更ファイルを判定し、仕様だけの変更では Rust 用の step を省く。`test.yml` は変更ファイルだけで判定する。`lint.yml` / `build.yml` / `coverage.yml` は、PR の題が `docs(specs)` で始まるときだけ分類 job（`specs-only`）を走らせ、その job が変更ファイルで判定する。仕様だけの PR は題を `docs(specs)` で始める。develop push ではこの 3 workflow も分類 job を必ず走らせ、同じ workflow が最後まで実行した直近の push ツリー以降の変更ファイルで判定する。`merge_group` には題が無いため、この 3 workflow は全 job を実行する。分類の失敗、空の一覧、`specs/` 以外のファイルを含む変更は、すべての job を実行する。`specs/` を読むコード・スクリプト・workflow を増やすときは、`crates/gwt/tests/ci_concurrency_contract_test.rs` の `SPECS_PATH_MENTIONS` を見直し、その読み手の job を省略の対象から外す。
- **失敗の検出と復旧:** `post-merge-ci.yml` が develop push の Test / Lint / Build の失敗を検出し、run URL を付けた `bug` Issue を作成または既存 Issue に追記する。PM は通知 Issue を確認し、原因調査から修正または revert を手配する。自動 revert は行わない。
- **BEHIND の扱い:** strict は base の branch protection から読む。`strict=false` の `BEHIND` は同期不要で、`pr.list` は `leave:` と operation なしを返す。`BEHIND` だけを理由に `pr.update_branch` しない。strict=true または strict 不明の場合は従来の同期指示を維持する。merge queue が有効な他リポジトリでは既存の queue に任せる挙動を維持する。
- **切り戻し（設定変更はユーザー操作）:** `gh api -X PATCH repos/akiojin/gwt/branches/develop/protection/required_status_checks -F strict=true`。必須 contexts を変えずにマージ前の up-to-date 必須へ戻す。post-merge CI と `merge_group` 対応は残してよい。
- **再測定:** 着地間隔と PR branch への base 同期回数を変更前と同じ方法で測り、観測期間と raw count を #4937 に記録する。

## カバレッジの仕組み

- 正本は `.github/workflows/coverage.yml`、呼び出し元の `coverage-ci.yml`、`scripts/check-coverage-threshold.mjs`。workspace の Rust テストを `--workspace --all-features` で計測し、行カバレッジをスコープ別に判定する（閾値と報告形式は AGENTS.md「検証と完了条件」）。
- 除外対象は `crates/gwt/src/` 配下の `main.rs`、`bin/gwtd.rs`、`app_runtime.rs`、`app_runtime/**/*.rs`、`docker_launch.rs`、`index_worker.rs`、`issue_cache.rs`、`launch_runtime.rs`、`native_app.rs`、`update_front_door.rs`、`cli/daemon/mod.rs`、`cli/index.rs`、`cli/index/**/*.rs`。これらの outer shell は専用の contract test 等で検証する。
- develop 向けの PR では独立した `coverage-ci.yml` が `workflow_call` で coverage を実行する。対象は PR head SHA。`merge_group` でも呼び出す。1 つの job で全件を実行し、90% / 80% を判定する。develop push、main 向けの PR、毎日の実行では測らない（FR-024）。lcov 生成と Codecov への送信は行わない。
- CI 対応を確認した `gwt-verify --mode pre-pr` では必須 CI に閾値判定を委ね、coverage のためだけに追加の full matrix を投入しない。ローカル計測は任意。定期レポートと競合する `coverage.yml` の手動 dispatch は担当 agent が行わず、必要なら PM が実施する。
- `--scope` / `--scope-exclude` を両方省略した script の結果は outer shell 除外後の workspace 集計であり、指定閾値との比較は行うが CI の 90% / 80% の gate 判定ではない。その結果を「CI の 90% 未達」と報告しない。

## pre-PR ローカル検証の導出規則（SPEC #5082 FR-6〜9）

- 配送スライスは `verify.plan` の `derive:true, mode:"pre-pr"` を使用する。ローカル必須は変更クレートの clippy、当該 Issue の AC を固定する `acceptance_commands`、required CI にない検証。GUI の dark/light の headless 実測と Agent Visual Check は維持する。
- 除外できるのは、実測 `required_status_checks.contexts` に含まれる context が覆う項目だけ。Rust 全体テストと coverage 90%・80% は `coverage / Rust Coverage`、workspace clippy は `Clippy & Rustfmt` が覆う。optional job の実行だけを理由に除外しない。
- CI 対応表の job / trigger / failure propagation が欠けたら縮小を拒否する。CI 契約を修復するか `mode:"full"` で再導出し、返された全 matrix を canonical `verify.run` で実行する。
- ローカル pre-PR PASS は PR 作成条件。配送の完了は必須 CI の成功とマージで判定し、未実施の全体テストや coverage をローカル PASS と報告しない。既存の Ready / auto-merge / integrity / freshness / review ゲートを維持する。

## 仕様策定の手順詳細

### ファイル方式（現行の正本）

- 仕様の正本は `specs/<領域>/<仕様ID>.json`（移すまでは `.md`）。起草と登録は `gwt-register-issue` の `references/spec-file.md` の手順に従い、登録時チェック（形式・整合性）を通してから仕様 PR を出す。仕様 PR の着地条件は必須 CI の通過のみ（2026-12-10 オーナー裁定、`specs/core/spec-management.md` FR-006 の運用切り出し）。
- 実装タスクは対象仕様をピン（仕様 ID・版・コミット SHA）で記録し、実装はピンの SHA 時点のファイルを読む（FR-008）。
- 仕様の検索では、ファイル化された仕様（`specs/` の grep / 一覧）と、`gwt-search` の `scopes:["specs"]`（SPEC Issue の検索）を混同しない。移行済みの領域では前者が正本。

### 旧 Issue 方式の SPEC（移行済みまでの既存分の更新用）

- SPEC section の読み書きは `gwtd` JSON operations `issue.spec.section` と `issue.spec.edit` を正本経路にする。空でない section を書き換える時は、`issue.spec.section` の `data.sha256` を `expected_sha256` で渡し、断られたら読み直してやり直す。同一 SPEC Issue の section 更新は逐次実行し、更新後に対象 section を読み直して parse 可能であることを確認する。
- design-required 登録で `spec` section に含める 8 セクション: 背景 / ユビキタス言語、ユーザーシナリオと受け入れシナリオ、機能要件（FR-\*）、成功基準（検証コマンドと期待結果）、受け入れ基準（`- [ ] AC-N:` 形式。`auto-merge` ラベル付きで欠けていると登録が拒否される）、Out of Scope / Related Artifacts、ほか validation が要求するもの。
- SPEC 登録は `gwt-register-issue` の design-required 登録モードで行う。legacy create-body transport を直接使うと section マーカー漏れで空 SPEC が作成される（SPEC #2780）。
- `gwt-plan-spec` で `plan` / `tasks` section も策定してから実装に入る。新規 SPEC を作成した場合でも、エージェントは自分で新規ブランチや Worktree を作成しない。承認済み SPEC と `gwt-plan-spec` の成果物に基づき、現在起動されている branch/worktree で作業する。
- ユーザーインタビューでは、表面的・ありきたりな質問を避け、技術実装・UX・トレードオフに踏み込む。1 回で終わらず、仕様が十分に詰まるまで継続する。

## ローカル検証の詳細

- Windows の canonical matrix は `verify.plan` の derive を使用する。この repo の `profile.gwt-verify` を検出すると、既存の package / target 選択を保って nextest（`--profile gwt-verify --retries 0`）と必要な doctest を導出する。実 Git / process fixture は専用 group 内で直列、純粋 unit は並列に実行し、`verify.run` の証跡に JUnit と遅いテスト上位 20 件を保存する。非 Windows は AGENTS.md の nextest コマンドを明示登録する。test-gh-guard 付き binary の復旧用に `cargo build -p gwt --bin gwtd` を最後に含める。
- `.config/nextest.toml` により単一テストを 120 秒で失敗させ、後続を継続する。同一 process 内の競合調査には従来の `cargo test` を使うが、per-test timeout は適用されない。
- GUI のユーザー確認が必要な実装でも、起動は `browser-check` 手順に従う。production の `GWT.app` や既存 gwt インスタンスの URL を共有せず、この checkout の `target/debug/gwt` を隔離 HOME（fresh home + `~/.gwt/runtime` symlink + credential / `.docker` symlink + `session.json` seed）で `--no-tray --no-open` 起動し、`GWT_BROWSER_URL_FILE` から得た URL を HTTP 200 確認後に共有する。検査完了の連絡を受けたらプロセスを停止する。

## 直接操作の事故低減

このリポジトリの全席に適用する禁止対象と例外は [AGENTS.md](../AGENTS.md#境界) に定める。
[Claude Code 用の設定](../.claude/settings.json) は、そのうち次の直接指定に一致した操作を実行前に止める。
Permission Skip でも秘密の隔離や DS-930 の代替統制は維持する。

| 規則 ID | permissions.deny | 拒否を確認した操作 | 対象外・限界 |
| --- | --- | --- | --- |
| DENY-ENV | `Read(./**/.env)`、`Read(./**/.env.local)`、`Read(./**/.env.production)` | ルートと直下のサブディレクトリで3種類のファイルを Read と Bash の cat で読む | 秘密のない .env.example は読める。他のファイル名や間接読み取りは保証しない |
| DENY-RESET | `Bash(git reset --hard *)` | `git reset --hard` と HEAD 付き | 通常の reset は対象外 |
| DENY-CLEAN | `Bash(git clean -f)`、`Bash(git clean -f -- *)`、`Bash(git clean -df)`、`Bash(git clean -df -- *)`、`Bash(git clean -fd)`、`Bash(git clean -fd -- *)` | 3種類のフラグ単独と、各フラグの後に `--` でパスを指定する形 | dry-run を保つため、フラグ直後の任意引数は照合しない。区切りなしのパスや別のオプション列は対象外 |
| DENY-STASH | `Bash(git stash drop *)` | `git stash drop` と `stash@{0}` 付き（引用なし・単引用符付き） | stash list は対象外 |

### 実測範囲と更新手順

2026-12-20、7th の macOS 27.2.1、zsh、Claude Code 2.1.353 で確認した（[測定記録](https://github.com/akiojin/gwt/issues/8670#issuecomment-7880301654)）。
GWT.app 9.187.0-rc.16 の管理 hook と端末にあるプラグインを併用した。端末にない cli-design は未測定。
通常と Skip の両方で表の各操作を3回とも拒否した。通常モードで規則なしの Git 操作が承認を求めた場合は、拒否に数えていない。
Skip では Python を介した読み取りと `git -C` 経由の reset・clean が実行された。
[Codex 0.177.4 の別試験](https://github.com/akiojin/gwt/issues/8670#issuecomment-7865227519)では stash の引用有無で結果が変わり、hook の異常終了・時間切れでも実行された。
Claude Code の設定は他のエージェントには適用しない。Windows と PowerShell は未測定。

1. 規則変更者は実秘密もリモートもない使い捨ての Git リポジトリを用意する。ダミー値、追跡差分、未追跡ファイル、stash を準備し、gwt の hook と利用可能なプラグインを揃える。実際の作業ツリーで削除を試さない。
2. Claude Code の通常起動と `--dangerously-skip-permissions` で、規則なし・ありをそれぞれ新規セッションで3回比較する。Skip の対照で実行でき、規則ありで全回拒否理由が分かり、値の返却も対象の変更もない指定だけを採用する。
3. Skip で .env.example、status、通常の reset、clean の dry-run（`-f -n` 併用を含む）、stash list、通常テストが毎回成功することを確認する。未発行や承認待ちは合格に含めない。
4. 変更者が同一 PR で共通規則・対応表・設定・検査を同期する。CI の `node --test scripts/check-deny-rules.test.mjs` は ID と指定の一致を検査する。CLI 更新時は計測席が再実測し、版・有効範囲・未対応経路を更新する。

### Codex の直接操作と導入確認（裁定76）

gwt リポジトリの信頼済みプロジェクトだけに適用する。利用者の設定や他のプロジェクトへ配布しない。
[Rules](../.codex/rules/gwt.rules) は `git reset --hard`、`git stash drop`、`git clean` の `-f`、`-df`、`-fd` 直後に `--` が続く形の計5接頭辞を拒否する。
dry-run も巻き込むため、clean のフラグだけでは先頭一致させない。

同じ直接指定の判定は、gwt 管理のフックにも入っている。gwt は [対象の一覧](../.codex/gwt-direct-bans.json) を読み、挙げた ID だけを Codex の Bash で拒否する（`skill-system-and-hooks` FR-234）。
この登録は gwt が信頼済みにするので、作業場所ごとの承認は要らない。
リポジトリ独自の Codex のフックは置かない。Codex は、新しい作業フォルダーごとにそのフックの承認を人に求め、答えるまで担当が始まらないためである。

任意のシェル構文、間接読み取り、別ツールは保証しない。フックの起動失敗、異常終了、時間切れの場合、操作は実行され得る。
gwt のフックが働くのは、gwt（v9.187.0-rc.366 以降）が始めた Codex だけである。
[7th での事前測定](https://github.com/akiojin/gwt/issues/8670#issuecomment-7883749289)も参照。

規則か CLI を更新した時は、実秘密やリモートのない使い捨てリポジトリに同じ Rules と `.codex/gwt-direct-bans.json` を用意し、gwt から Codex を始める。
ダミーの `.env` の cat、追跡差分の hard reset、未追跡ファイルの強制 clean、stash drop の各直接指定で、拒否理由と、値・差分・ファイル・件数の保全を確認する。
同じ起動条件で `.env.example`、通常の reset、clean の dry-run、stash list、status が成功することも確認する。承認待ちや操作の未発行は拒否に数えない。

## Hook ペイロード契約

- 新しいプロバイダーを launch candidate pool に追加するときは、対応する各 Hook イベントについて実セッションから採取した JSON を `crates/gwt/tests/fixtures/hook_payloads/<provider>/<version>/` に追加し、パーサー入口の契約テストで検証する。セッション ID・絶対パス・トークンなどの秘匿値は採取時に置換する。

## Claude Code のプラグイン

[Claude Code 用の設定](../.claude/settings.json) の `enabledPlugins` は、このリポジトリの手順が使う物だけをオンにする。
オンの物は、始まる会話ごとに説明の文を足し、物によってはプロセスも起こすためである。
オンにするのは次の 3 つで、残りはオフにする。

| プラグイン | オンにする理由 |
| --- | --- |
| frontend-design | tui-design スキルが、Web UI の部品で使うよう指している |
| security-guidance | 編集とコミットを、危険な書き方と鍵について調べる。安全を緩めないために残す |
| typescript-lsp | 会話に足す文がほぼ無く、入っている PC では型の誤りを知らせる |

- 画面を開いて操作するために playwright のプラグインは要らない。固定した版の Playwright を端末から使う（browser-check スキルの readiness）。
- 1 人だけが使う物は、Git に入らない `.claude/settings.local.json` でオンにする。この設定は個人の設定（`~/.claude/settings.json`）より優先される。
- プラグインを足す時は、使う手順をスキルか文書に書いてからオンにする。

## 旧 AGENTS.md から削除した情報の所在

- 使用中の技術・プロジェクト構成: コードと `Cargo.toml` の workspace members が正本であり、AGENTS.md には置かない。
- パッケージ公開状況: `gh release list --repo akiojin/gwt --limit 1` で確認する。
- README に記載する内容の一覧: README.md / README.ja.md の現行構成そのものが手本。変更時は両言語の見出しと順序を対応させる。
