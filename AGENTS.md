# AGENTS.md

手順の詳細は各スキル、理由と例は [運用文書](docs/agent-operations.md) を参照。CI の `scripts/check-agents-md.mjs` で上限 24 KiB・200 行を検査する。

## 適用範囲

- **この AGENTS.md は gwt リポジトリ専用**のローカル運用ルールであり、gwt が開く任意プロジェクト向けの汎用 Agent 指示ではない。他プロジェクトを gwt で開発する場合は、そのプロジェクト自身の指示ファイルを優先する。
- Board / Work の運用ルールは AGENTS.md に複製しない。正本は `crates/gwt-skills/src/coordination_guidance.rs` のみで、generated guidance として `.claude/skills/gwt-coordination/SKILL.md` と `.codex/skills/gwt-coordination/SKILL.md` に配信され、managed hooks と launch context でも届く。エージェント間の連絡は Use Board for agent-to-agent communication を原則とする。
- branch / worktree は Start Work / Launch materialization に任せ、起動ブランチで作業を完結する（「境界」参照）。
- gwt 専用の運用は Issue に登録し、skill / hooks / runtime の恒久機能として実装する。memory や口頭運用で代替しない。gwt の摩擦・機能不足は `gwt-feedback` で PM に報告する。
- **Classify before acting:** 他プロジェクトでも必要か、skill / hooks / runtime / `gwtd` operation の契約に影響するかで、着手前に「gwt 機能」か「このリポジトリ固有の運用」かを判定し、結果と根拠を報告する。

## DS-930 対応ルール

- Permission Skip は承認済みの例外。代替統制を維持する。入力前に A／B／C を判定し、区分不明なら入力しない。区分 B（未公表の設計・ソース等）は会社アカウントでのみ扱う。
- 禁止情報の入力、認証情報の漏えい、意図しない操作等が起きたら、停止 → 証拠保全 → 実物で影響特定 → 本人判断の順で対応し、台帳に記録する。
- 作業単位で既存の台帳・Issue・PR に日時、席、ツール／モデル、入力区分、SPEC／Issue、出力の採否、関連 PR、外部への作用と承認記録を残す。パスワードやトークンの値は残さない。
- リリース前にチェックリストで CI 全成功、監査、シークレットスキャン、対象端末での実行等を確認する。

## コマンド

gwtd の bootstrap（初回実行前、checkout root で実施する）:

1. identity が build より先: `pane.name` → `workspace.ensure` → `cargo build -p gwt --bin gwtd`。最初の 2 つは installed gwtd で実行する。
2. 初回 build は lease 不要の bootstrap step であり、heavy な検証コマンドではない。順序は build → `verify.plan` → `verify.run` とし、lease を保持・待機したまま build しない。
3. build の後は役目を分ける。作業の記録（`execution.*` / `workspace.*` / `build.*` / `issue.*` / `pr.*` / `board.*`）は installed gwtd（`GWT_BIN_PATH` か PATH）、検証（`verify.*` と、checkout で足した operation）は `<checkout-root>/target/debug/gwtd` を明示して使う。
4. 記録の形を足す変更で、installed gwtd が検証の結果を読めない時は、`execution.repair` をせず、installed gwtd で `verify.plan` と `verify.run` をやり直す。それも断られたら Board に書き、PM に任せる。

通常のコマンド:

- ビルド: `cargo build -p gwt --bin gwt --bin gwtd`
- 開発: `cargo run -p gwt --bin gwt`
- テスト: `cargo nextest run -p gwt-core -p gwt --all-features --test-threads=1`（doctest は `cargo test --workspace --all-features --doc`）
- Lint: `cargo clippy --all-targets --all-features -- -D warnings`
- カバレッジ: `node scripts/coverage-summary.mjs --output-path target/coverage-summary.json -- --workspace --all-features` の後に閾値判定（「検証と完了条件」参照）。`cargo llvm-cov` を直接呼ばない。
- デバッグ用サーバーは [browser-check](.claude/skills/browser-check/SKILL.md) に従い、HTTP 200 確認後に URL を共有する。

## 境界

常に行う:

- 変更は外科的に、影響範囲を最小にする。場当たり的な修正（ワークアラウンド）を禁止し、根本原因を特定してから直す。
- 非自明な変更では、実装前に 2〜3 のアプローチを比較して最もシンプルで保守しやすい解を選び、採用理由を 1 行で明示する。
- 設計の決まりは [docs/design-catalog.md](docs/design-catalog.md) に従う。外れる時は、Issue の「設計判断」に番号と理由を先に書く。
- 完了報告には、実行した検証コマンドと結果（成功 / 失敗、未実施項目と理由）を必ず含める。
- 学んだ再発防止策は `memory.add` で work-notes memory に記録し、同種の作業の前に確認する。

先に確認する:

- 不可逆な操作・不可逆な仕様選択・プロダクト判断はユーザーに確認する。それ以外は承認済みの範囲で中間確認を挟まず自律的に完了まで進める。

禁止:

- DENY-ENV 秘密を含む `.env` 系の読み取り（秘密のない `.env.example` は可）。
- DENY-RESET `git reset --hard`（通常の reset は可）。
- DENY-CLEAN 削除を伴う `git clean`（dry-run は可）。
- DENY-STASH `git stash drop`（stash list は可）。[直接指定の抑止範囲](docs/agent-operations.md#直接操作の事故低減)を参照。
- 新規ブランチの作成・削除・切り替えを、ユーザーの明示的な指示なく行わない。`git checkout -b`、`git switch -c`、`git branch -D`、`git worktree add/remove` は禁止。Worktree は起動ブランチで作業を完結する設計であり、必要な Git 環境作成は Start Work / Launch materialization が行う。
- `git rebase -i` は LLM での失敗率が高いため禁止する。
- エージェント（PM を含む）が独断で `!` や `BREAKING CHANGE:` を書いてメジャーバージョンを狙わない。

## 実装前の必須条件（SPEC・TDD）

- **変更規模の大小に関わらず `feat` / `fix` / `refactor` は仕様策定・TDD を省略しない。** 適用除外は次のみ: `docs:` / `chore:` タイプの変更、1 行程度の明白な typo 修正、AGENTS.md / README.md 等の指示・説明ファイルのみの変更。`fix:` のバグ修正は除外しない（原因調査 → SPEC 確認 → TDD → 再発防止確認で扱う）。
- 実装前に `specs/` と既存 Issue の両方を検索する。`gwt-search` の `scopes:["specs"]` は SPEC Issue が対象。既存仕様を優先して更新し、該当なしと確認した場合のみ新設する。
- 仕様の正本は `specs/<領域>/<仕様ID>.json`（移すまでは `.md`。読み書きは `spec.read`、`spec.edit` などの命令で行う。[仕様管理](specs/core/spec-management.md)）。新規仕様は `gwt-register-issue` の `references/spec-file.md` で起草し、登録時チェック後に仕様 PR を出す。別身元の承認は不要で、必須 CI 通過のみで自動マージする。
- 製品のコードを変える PR は、仕様も変えるか、本文に `Spec: <仕様のパス> <基準ID>` か `Spec unchanged: <理由>` を書く（[FR-044](specs/core/spec-management.md)）。
- 仕様策定ではユーザーインタビューを必須とし、技術実装・UX・懸念点・トレードオフまで踏み込んだ質問を、仕様が十分に詰まるまで継続する。曖昧さを推測で埋めたまま確定しない。
- 新規 work は `gwt-register-issue`、既存 Issue は `gwt-execute #N`、調査・議論は `gwt-discussion` から始める。設計の照合には `gwt-arch-review` を使う。
- TDD: 仕様の受け入れシナリオに基づき、**実装コードより先にテストコードを書き、RED（失敗）を確認してから実装に進む**。仕様が確定するまで実装に入らない。変えないと約束した振る舞いの部分は RED を求めず、変更前の版で通したテストを同じ期待値のまま通す（`gwt-execute` の behavior-preserving branch）。

## 進め方

- 中規模以上の作業では、実装前に短い Plan を作る（Goal / Non-goals / Acceptance criteria / What stays untouched を含める）。前提が崩れたら作業を止めて Plan を更新してから再開する。セッション全体を通して最大推論で走らせない（要求の明確化と Plan のレビューは強いモデル、記述と実行は軽いモデル）。
- 不具合修正は、再現手順の確立 → 原因特定 → 修正 → 再発防止確認を 1 サイクルで完了する。
- 調査への切り替え条件: SPEC の受け入れシナリオと実装の挙動が一致しない、テストが通るのに手動確認で期待と違う、変更の下流影響・上流前提・同時変更境界を分析していない等に気づいたら、実装を止めて調査と議論に入る（入口は `gwt-discussion`）。
- 中規模以上の作業では `tasks/todo.md` をローカル作業ログとして使い、進捗を残す（version 管理しない。恒久的に残す内容は Issue / PR / README へ転記する）。
- サブエージェントへ委任する場合は、担当範囲・完了条件・検証観点に加え、適用される制約と該当スキル名をブリーフに明記する。

## テスト規律

- テストは今回の変更の受け入れに仕えるものだけを足す。まず変更に関連する既存テストを走らせ、それで正しさが証明できるなら新規テストは足さない。新規テストは「既存テストが覆えない挙動変更」または「ユーザーの明示要求」がある場合に限る。完全網羅のための拡大、無関係モジュールへの後追い、snapshot 行列の量産をしない。
- テスト衛生ゲート（`crates/gwt-core/tests/test_hygiene_test.rs` が書いた時点で落とす）:
  - 壁時計に依存しない。`Duration::from_millis(N)` は `N >= 100` のみ許可、`from_micros` / `from_nanos` は不可。
  - テストで process env を書かない。値は `ScopedEnvOverride`（HOME は `ScopedGwtHome`）で thread-local に固定し、production は `gwt_core::env::var` / `var_os` で読む。子プロセスへは `Command::env` で渡す。
  - `test_hygiene_baseline.txt` と `process_env_baseline.txt` に行を足さない（縮む一方の台帳。違反を直したら該当行を削除する）。正当な例外は理由付きの `// test-hygiene: allow-*` 宣言でのみ認める。

## 検証と完了条件

- レビューは [REVIEW.md](REVIEW.md) に従う。
- エラーが残っている状態、未検証の状態で「完了」としない。実行不能な検証がある場合は、未実施理由・代替確認・残リスクを明示する。
- 完了前にセルフチェックする: 対象 SPEC が最新か / 全テスト通過・lint と型チェック成功か / 未実装・TODO が残っていないか / コミット＆プッシュ済みか / diff は最小で余計なファイルやデバッグ残骸が無いか。
- カバレッジの gate は 2 本: `gwt-core` と `gwt` は行カバレッジ 90% 以上（`node scripts/check-coverage-threshold.mjs target/coverage-summary.json 90 --scope "crates/(gwt-core|gwt)/"`）、残りの domain crates は 80% 以上（`--scope-exclude`）。PR の着地には必須チェック `coverage / Rust Coverage` の成功が必要で、ローカルで workspace 全体 90% を証明する義務はない。**未測定・集計失敗は「未測定（理由）」「集計失敗（理由）」と報告し、「未達」と報告しない。** 報告には対象 SHA・スコープ・除外の有無・covered / total lines・割合・適用閾値を併記する。除外対象の一覧と workflow の仕組みは docs/agent-operations.md を参照。
- 体感経路の所要時間や外部 API 消費量を減らす改善は、`docs/perf/README.md` の完了条件（改善前後の実測値・バジェット達成・回帰テスト）を満たすまで完了としない。
- **GUI / フロントエンドに影響する変更では、必ず実 Chromium の headless 実行による E2E テストを実施する。** Operator Design System（`crates/gwt/web/styles/tokens.css`）を使い、新規 UI CSS に raw hex / rgb / rgba を直書きしない。Modal 等は共有 primitive と WAI-ARIA dialog 契約を使う。UI のユーザー向け表示は英語の文を元にし、日本語は `crates/gwt/web/words/ja.js` に置く（[画面の言語](specs/gui/screen-languages.md)）。

## Ready PR Gate

- PR は原則 Ready で作成し、作成時に auto-merge を有効化する。人と PM がマージを止める手段は Draft 化のみで、auto-merge の無効化では止めない。レビューで差し戻された PR の auto-merge を gwt が解除し、解けたら付け直しを PM に頼む動きは別である（`specs/git/pr-management.md` FR-005）。Draft は止める目的でのみ使う。PR のスコープは単独で配信可能な大きさに切り、残件は follow-up Issue に立てる。
- PR 作成前に `gwt-verify --mode pre-pr` の `Overall: PASS` を確認する。`User Verification Result` は任意の記録欄で、オーナーが明示的に確認を求めた場合のみ必須とする。検証が通らない変更は PR を作らない。
- 起動経路は実行記録から判定する: `execution.status` の `launch_route` が `autonomous` なら自動実行として扱う。`GWT_AUTONOMOUS_EXECUTION` の未設定は manual の証拠にならない。
- 自動実行では、Ready PR Gate を満たしたら Ready PR の作成から CI 自動マージまで完結させる。ユーザーへ視覚確認を依頼せず、`User Verification Result: n/a (autonomous)` と、独立した `Agent Visual Check` の結果を記録する。agent 自身の確認を人間の `confirmed` と偽らない。視覚確認の不在を理由に `execution.blocked` を打たない（`execution.blocked` は terminal であり、一時的な検証待ちに使わない）。
- 旧 `deferred (autonomous execution)` は移行互換として扱う。`pr.list` の `deferred_user_verification` は新旧の自動実行値では `false`、manual / 一般の deferred では `true`。
- ブラウザ E2E は `verify.run` の `params.headed_e2e_commands` に Playwright コマンドを完全一致で指定する。headless のみで、窓の指定（`--headed` 等）は起動前に断る。
- PR の着地には必須 CI の全成功が必要。

## コミット規約

- 全コミットを Conventional Commits 形式で書き、変更内容と種別（`feat` / `fix` / `docs:` 等）を 1 対 1 で一致させる。
- コミット前に `bunx commitlint --from HEAD~1 --to HEAD` を実行し、エラーがあれば push しない。subject は 100 文字以内。
- `type!:` と `BREAKING CHANGE:` footer はバージョンを決めない。メジャー昇格はユーザーが Prepare Release で `bump=major` を明示した場合か、オーナーが決めた版番号を `.github/next-release-version` に書いた場合のみ。
- 1 コミットで複数タスクを抱き合わせない。変更点は日本語でコミットログに書く。
- develop への直接 push は許可するが、`origin/develop` を取り込んだ上で fast-forward を維持し、履歴を壊さない。

## ドキュメントとコミュニケーション

- 利用者向けドキュメントは README.md / README.ja.md に集約し、両言語の内容を同等レベルに保つ。設計判断の正本は `specs/` の仕様ファイルであり、README には設計を書かずリンクする。運用ルールは README に入れない。
- 回答は必ず日本語。CLI（gwtctl／gwtd）の表示は英語のみ。スキルを新規作成・更新する場合、SKILL.md 等のスキル本体は英語で記述する。
- ログ（`~/.gwt/logs/` 等）はこの環境から直接読み取って調査する。
- Rust の整形と Markdown の書式は検査しない。整形だけの変更を作らず、`cargo fmt` で変更していないファイルを書き換えない。設計ドキュメントにはソースコードを書かない。

## 詳細資料

- [運用文書](docs/agent-operations.md)（作業例、CI・検証、仕様登録、Hook、ブラウザ確認）
- [性能改善の完了条件](docs/perf/README.md)

該当するスキルを積極的に使う。以下の一覧に旧方式の案内があっても、仕様登録は上記の「実装前の必須条件」を優先し、`gwt-spec` Issue は新設しない。旧方式は移行まで既存分の更新に限る。

<!-- BEGIN gwt managed skills -->
## Available Skills & Commands (gwt)

Skills are located in `.claude/skills/<name>/SKILL.md`.
Commands can be invoked as `/gwt:<command-name>`.

### Public Task Entry Points

| Skill | Command | Description |
|-------|---------|-------------|
| gwt-register-issue | `/gwt:gwt-register-issue` | Register new work from a bug report, enhancement idea, docs task, or rough request. Creates a plain Issue or a design-required `gwt-spec` Issue after duplicate search. |
| gwt-execute | `/gwt:gwt-execute` | Execute an Issue-backed Work Item (`#N`) or approved standalone task through TDD, verification, and PR handoff. |
| gwt-discussion | `/gwt:gwt-discussion` | Investigate ideas, spec gaps, and implementation concerns. Updates `spec` / `plan` when discussion stabilizes and returns an action bundle for the next step. |
| gwt-plan-spec | `/gwt:gwt-plan-spec` | Generate or refresh `plan` / `tasks` and related planning artifacts for a SPEC. |
| gwt-verify | `/gwt:gwt-verify` | Environment-aware verification. Classifies changed surfaces and runs the correct matrix (cargo for Rust crates, Bun/Node helpers for frontend JS, Playwright only for WebView/browser UI, release scripts only for release-system changes). Called from `gwt-execute` verify phase (`--mode full`) and `gwt-manage-pr` before PR create/update (`--mode pre-pr`). |
| gwt-manage-pr | `/gwt:gwt-manage-pr` | Create, inspect, update, or unblock a PR through one visible PR lifecycle entrypoint. |
| gwt-arch-review | `/gwt:gwt-arch-review` | Scan codebase architecture: domain boundaries (DDD), module depth (Ousterhout), testability, and agent-friendliness. Generates prioritized improvement report. Closes the feedback loop back to gwt-discussion. |
| gwt-techniques | — | Choose and apply design techniques by `docs/design-catalog.md`: state model, ports and adapters, persistence boundary, state machine, idempotent commands, bounded buffers, event resync. |

### Search & Agent Management

| Skill | Command | Description |
|-------|---------|-------------|
| gwt-search | `/gwt:gwt-search` | Unified semantic search over SPECs, GitHub Issues, project source files, and docs using ChromaDB. Uses JSON payload `scopes` filters and resolves `gwtd` through the managed skill contract. Mandatory preflight before gwt-discussion, gwt-register-issue, and visible owner routing decisions. |
| gwt-agent | `/gwt:gwt-agent` | Unified agent pane management through JSON operations `pane.list`, `pane.read`, and `pane.close`. Auto-detects mode: no args → list panes; pane ID → read output; stop/close + pane ID → stop pane. Use Board for agent-to-agent communication. |

### Recommended Workflow

```text
gwt-register-issue
          ↓
     gwt-discussion → gwt-plan-spec → gwt-execute → gwt-manage-pr
          ↑                                                |
          └────────────────── gwt-arch-review ─────────────┘
```

1. **Register new work** → `gwt-register-issue` (plain Issue か `gwt-spec` design-required Issue かを決める)
2. **Execute an existing Issue** → `gwt-execute #N` (Issue 起点で direct / design-gated / standalone を自動選択する)
3. **Discuss and shape the work** → `gwt-discussion` (investigation → design clarification → action bundle)
4. **Plan implementation** → `gwt-plan-spec` (SDD architecture → tasks)
5. **Build with TDD** → `gwt-execute` (Red-Green-Refactor → verification via `gwt-verify`)
6. **Verify changes** → `gwt-verify` (surface→matrix selection; Playwright only for WebView/browser UI)
7. **Manage PRs** → `gwt-manage-pr` (create, check, or fix; requires `gwt-verify --mode pre-pr` PASS)
8. **Review architecture** → `gwt-arch-review` (analysis → improvement proposals)
<!-- END gwt managed skills -->
