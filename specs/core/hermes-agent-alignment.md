---
id: hermes-agent-alignment
title: Hermes エージェント整合 — 認証/設定 bridge・起動オプション parity・setup 導線
area: core
version: 4
revision: 1
status: retired
depends_on: []
issues:
  - 3152
supersedes_issues:
  - 3152
---

# Hermes エージェント整合 — 認証/設定 bridge・起動オプション parity・setup 導線

> 廃止の記録（2026-12-29）：オーナー決定（2026-12-25）により、Hermes Agent、OpenClaw、OpenCode は gwt の対応ツールではなくなった。本仕様は経緯の記録として残す。今も有効な契約は specs/core/tools-and-accounts.md の FR-043（前の作業が開けること、保存済みの設定と履歴を消さないこと）だけである。

> 転記注記：出典は Issue #3152 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed。Issue #6868 amendment「initial prompt delivery」を含む）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜6 を AC-001〜AC-006 へ、amendment の AS-7 / AS-8 を AC-007 / AC-008 へ、amendment の AC-6868-1〜3 を AC-009〜AC-011 へ（原典のチェック欄は持ち越さない）、成功基準を AC-012〜AC-015 へ対応づけた。FR-001〜FR-008 は原典 ID を保持する（FR-008 は #6868 amendment）。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の plan / tasks 節は転記対象外。FR-006 の移管と FR-004 の現行契約は差異注記として記録し、本文は原文どおり転記した。本 SPEC は独立した実装残件がないため 2026-08-07 に phase/done + completed として close された。

## 目的と対象範囲

ユーザーから「Hermes Agent はセットアップが必要だが対応済みか」を起点に investigation-first で調査した。結論は未対応であり、加えて起動オプションも Permission（`--yolo`）しか反映されていないことが判明した。

- gwt の Hermes 統合（commit `817cf5a4b` / PR #2650、agent-management（#1921）の FR-002/FR-004）のスコープは hook 連携のみ。認証/プロバイダの setup 連携は最初から対象外だった。
- 起動時に `HERMES_HOME=<worktree>/.gwt/hermes` へリダイレクトする（`crates/gwt-agent/src/launch.rs` `build_hermes_args`）が、`.gwt/hermes` に seed されるのは hooks だけの `config.yaml` + `agent-hooks/gwt-hook.sh` + gwt skills のみ（`crates/gwt-skills/src/provider_hooks.rs` `generate_hermes_hooks`、`write_text_atomically` で全置換）。
- 公式仕様（NousResearch/hermes-agent）では認証/設定は `HERMES_HOME`（既定 `~/.hermes`）配下に集約され、`~/.hermes/.env`（APIキー）、`~/.hermes/auth.json`（OAuth 認証情報）、`~/.hermes/config.yaml`（`model:` 等の構造設定と hooks を同居）。プロジェクトローカル config 探索や `--config` での個別 override は存在しない。
- 結果、gwt 経由起動の Hermes は隔離 HOME に資格情報もプロバイダ設定も無く、worktree ごとに毎回「未認証・未設定」で起動する。
- launch wizard が Hermes に出す調整は実質 Permission のみ（`agent_has_models()` は claude/codex/gemini のみ、reasoning/fast/version は性質上対象外、`backend_profile` は builder field があるが `build_hermes_args` が黙殺）。Hermes CLI は `--provider`（anthropic/openrouter/nous/openai-api/deepseek/bedrock 他20+）、`--model/-m`、`--profile/-p`、`--toolsets/-t`、`--skills/-s`、`--max-turns`、`--safe-mode`、`--ignore-user-config` 等を持つ。
- 前例 opencode-agent-alignment（#3151）の Out of Scope に「OpenCode 以外のエージェント（Hermes/OpenClaw/Gemini 等）の hook/起動経路の見直し」と明記され、Hermes は意図的に後回しにされていた。本 SPEC はその Hermes 版（agent 整合）であり、#3151 の構造に倣う。

Issue #6868 amendment（initial prompt delivery）：Hermes chat の初期タスク配送を `--query` 経由に統一し、初期タスク配送アダプタが確認できない provider を Monitor の claim/spawn 前に除外する。

## 対象外

原典の Out of Scope をそのまま保持する：

- Hermes 以外のエージェント（Claude / Codex / OpenCode / OpenClaw / Gemini 等）の起動経路・hook 見直し。
- `~/.hermes` の profile 自動列挙（discovery）。本 SPEC は Profile を free-text 入力に留め、自動列挙は follow-up。
- Codex 相当の backend proxy/override（`backend_profile` の Hermes 向け materialization）。
- `--safe-mode` 選択時に gwt hooks を別経路で維持する仕組み（safe-mode は user 選択の escape hatch として hooks 無効を許容）。
- reasoning / fast-mode / npm version 選択（Hermes は native binary かつ非対応のため対象外）。

Issue #6868 amendment の範囲外：認証、新規 provider 統合、GUI rendering の変更。

## 用語

- **HERMES_HOME**: Hermes が config / secrets / auth / sessions / skills / logs を探索する home ディレクトリ（既定 `~/.hermes`）。gwt は起動時 worktree の `.gwt/hermes` を渡す。
- **ソース HOME**: ユーザー実体の HERMES_HOME。env `HERMES_HOME` が設定済みならそれ、未設定なら `~/.hermes`。worktree の `.gwt/hermes` 配下を指す場合は自己参照回避のため未設定扱いとする。
- **credential bridge**: ソース HOME の `.env` / `auth.json` を worktree の `.gwt/hermes` へ symlink し、隔離 HOME でも認証を効かせる仕組み。symlink により OAuth トークン更新がグローバルへ書き戻る。
- **config merge**: ソース `config.yaml`（`model:` 等）を base に gwt の `hooks:` / `hooks_auto_accept` を注入して `.gwt/hermes/config.yaml` に書く処理（現状の全置換を廃止）。グローバル config は不変。
- **setup launcher**: gwt から `hermes setup --portal` / `hermes model` を HERMES_HOME=ソース HOME（実体 `~/.hermes`）で起動するアクション。worktree `.gwt/hermes` には向けない。
- **needs-setup**: ソース HOME に `.env`（非空）も `auth.json` も無い未設定状態の検知フラグ。
- **build_hermes_args**: `crates/gwt-agent/src/launch.rs` の Hermes 起動引数ビルダ。`hermes chat ...` を構築する。

## 振る舞い

gwt 利用者が一度 Hermes をセットアップ（`hermes setup` / `hermes model` で provider + APIキー/OAuth）すれば、全 worktree で認証済みの Hermes が起動でき、Codex / Claude Code と同様に provider / model / profile などの起動オプションを Launch wizard から選べる。未設定の場合は gwt がそれを検知し、ノンブロッキングで setup 導線を案内する。

1. **認証 bridge**: Given ソース HOME に `.env`（または `auth.json`）が存在、When gwt で Hermes を起動、Then `.gwt/hermes/.env`・`.gwt/hermes/auth.json` がソースへ symlink され、Hermes が認証済みで起動する（未認証エラーが出ない）。
2. **config merge**: Given ソース `config.yaml` に `model:` 設定あり、When 起動、Then `.gwt/hermes/config.yaml` に user の `model:` と gwt の `hooks:` の両方が含まれ、グローバル `~/.hermes/config.yaml` は不変。
3. **未設定検知**: Given ソース HOME に `.env`/`auth.json` が無い、When wizard で Hermes を選択、Then needs-setup 案内が表示され（ノンブロッキング、`available` は true 維持）、「Run Hermes setup」導線が提示される。
4. **setup launcher**: Given「Run Hermes setup」を実行、Then `hermes setup --portal`（または `hermes model`）が HERMES_HOME=実体 `~/.hermes` で pane 起動し、その結果が全 worktree で bridge 経由共有される。
5. **起動オプション parity**: Given wizard で Hermes に provider / model / profile / advanced を指定、Then `build_hermes_args` が `--provider` / `--model` / `--profile` / `--toolsets` / `--skills` / `--max-turns` / `--safe-mode` を正しく emit する。
6. **冪等性 / 移行**: Given 既存 `.gwt/hermes`（旧 hooks-only `config.yaml`）、When managed asset refresh、Then config は merge 済みに更新され、再実行で byte-identical、symlink は安全に再作成される。
7. **AS-7**（#6868 amendment）：Given a Monitor launch profile for Hermes and an initial task, the materialized command seeds the first interactive turn through `--query`; other launch controls remain intact.
8. **AS-8**（#6868 amendment）：A provider without a confirmed initial-task delivery adapter is skipped before Monitor claim/spawn, with a diagnostic reason. If all candidates are unsupported, the Issue remains queued without consuming an autonomous attempt or becoming `agent_failed`. Supported candidates remain selectable.

## 機能要件

- **FR-001**（credential bridge）: `crates/gwt-skills/src/provider_hooks.rs` の `generate_hermes_hooks` を拡張し、ソース HOME の `.env` / `auth.json` を `.gwt/hermes` へ symlink する（存在時のみ、貼り直し idempotent）。unix は `std::os::unix::fs::symlink`、Windows / symlink 失敗時は copy フォールバック。ソースが worktree `.gwt/hermes` 配下を指す場合は未設定扱いで skip。
- **FR-002**（config merge）: `serde_yaml`（gwt-skills 導入済み）でソース `config.yaml` を base に `hooks:` / `hooks_auto_accept` を注入し `.gwt/hermes/config.yaml` へ書く。user の `model:` 等を保持、グローバル config 不変、冪等。`crates/gwt-skills/src/lib.rs` の `merge_hooks_safe` を参考にする。ソース config 不在時は従来どおり hooks のみ config を書く。
- **FR-003**（launch options builder）: `AgentLaunchBuilder` に `provider` / `profile` / `toolsets` / `skills` / `max_turns` / `safe_mode` を追加（+ setter）し、`build_hermes_args` で `--provider <p>` / `--model <m>` / `--profile <name>` / `--toolsets <csv>` / `--skills <name>` / `--max-turns <N>` / `--safe-mode` を emit する。（一部置き換え、2026-12-26 に明記：つなぎ先とモデルは、起動の時に人が選ばない。使うアカウントと熟練度で決める。ほかの起動の項目は変わらない。後継は AC-005 の注記と同じ。削除せず明記して残す）
- **FR-004**（wizard 反映）: `crates/gwt/src/launch_wizard/{state.rs,options.rs,view_model.rs}` と `crates/gwt/web/app.js` に Hermes 向けの Provider 候補リスト（anthropic/openrouter/nous/openai-api/deepseek/bedrock + other）、Model free-text（空ならマージ済み `config.yaml` の `model:` に委譲）、Profile 入力、Advanced（toolsets/skills/max-turns/safe-mode）を gating 付きで追加する。`--safe-mode` / `--ignore-user-config` は user config を無効化し gwt hooks も無効化しうる旨を UI に明記する。（2026-12-25 のオーナー決定で置き換え：モデルは人が選ばず、つなぎ先は実行環境で決める。モデル以外の Hermes の項目（Profile、Toolsets、Skills、Max turns、Safe mode）は変わらない。後継は specs/core/frontend-tools-alignment.md の FR-002。削除せず明記して残す）
- **FR-005**（needs-setup 検知 + 案内）: `hermes_is_configured(source_home)` =（`.env` が存在し非空）or（`auth.json` が存在）を実装し、未設定時に wizard / web へノンブロッキング案内を表示する（`available` は true 維持、ハードブロックしない）。
- **FR-006**（setup launcher）: 「Run Hermes setup」アクションを追加し、`hermes setup --portal`（または `hermes model`）を pane に起動する。HERMES_HOME はソース HOME（実体 `~/.hermes`）を指す（worktree `.gwt/hermes` ではない）。`hermes chat` 以外のコマンド起動経路（専用 launch variant か汎用 run-in-pane）を実機確認の上で確定する。
- **FR-007**（capability / types 整理）: `crates/gwt-agent/src/types.rs` に必要な capability fn（例 `supports_provider_selection` / `supports_profile` / free-text model 可否）を追加し Hermes を含める。`backend_profile` を Hermes が黙殺している現状を整理し、対象外であることを明示する。
- **FR-008**（#6868 amendment）: Hermes chat launches must pass an initial task with `--query`, never as a positional argument. Both ordinary prompts and the short instruction used for file-backed long prompts follow the same provider-specific argv assembly.
  - 置き換え（2026-12-25、#8152）：最初の指示は、環境変数 `GWT_INITIAL_PROMPT` で gwt のプラグイン（`.gwt/hermes/plugins/gwt-hook-bridge`）に渡し、プラグインが対話の最初のターンとして始める。`--query` は使わない。Hermes Agent 0.19.0 の `chat --query` は 1 回答えると終了し、セッションが残らないため（公開されているソースで確認）。位置引数で渡さないことと、短い指示と長い指示を同じ道で渡すことは変わらない。AS-7・AC-007 の `--query` も同じように読み替える

差異注記（FR-006 / 受け入れシナリオ 4 の移管、原典 Current Baseline より）：FR-006 / AS-4 の in-pane launcher の所有は #3160 へ正式に移管済みである（2026-08-07 baseline）。本仕様内の setup 導線は FR-005 のバナー（ターミナルで `hermes setup` を実行する案内）で充足され、in-pane launcher の再実装は本仕様では行わない。なお #3151 の FR-010（command_override 機構）が develop に着地済みであることが移管の前提である。

差異注記（FR-004 の Provider リストの現行契約、原典 tasks より）：FR-004 の固定 Provider 候補リストは、実装で `hermes_provider_choices` による config.yaml からの動的列挙に置き換えられ、ハードコードは廃止された。現行契約は動的列挙である。

状態注記（FR-008 の配信、#6868 amendment より）：FR-008 は owner Issue #6868、PR #6896 で develop へ配信済み（merge commit `b0045f6f3479e0bac1632e53f081f50eb5e469f6`）。検証は Hermes の通常/長文 argv と Monitor の unsupported-only/mixed pools の regression tests、インストール済み Hermes parser によるオフラインのフラグ受理確認による。

## 受け入れ基準

- **AC-001**: 受け入れシナリオ 1（認証 bridge）の期待結果を満たす。
- **AC-002**: 受け入れシナリオ 2（config merge）の期待結果を満たす。
- **AC-003**: 受け入れシナリオ 3（未設定検知）の期待結果を満たす。
- **AC-004**: 受け入れシナリオ 4（setup launcher）の期待結果を満たす（in-pane launcher は #3160 へ移管済み。機能要件の差異注記を参照）。
- **AC-005**: 受け入れシナリオ 5（起動オプション parity）の期待結果を満たす。（2026-12-25 のオーナー決定で置き換え：モデルは人が選ばず、つなぎ先は実行環境で決める。モデル以外の Hermes の項目（Profile、Toolsets、Skills、Max turns、Safe mode）は変わらない。後継は specs/core/frontend-tools-alignment.md の FR-002。削除せず明記して残す）
- **AC-006**: 受け入れシナリオ 6（冪等性 / 移行）の期待結果を満たす。
- **AC-007**: AS-7（#6868 amendment）の期待結果を満たす。
- **AC-008**: AS-8（#6868 amendment）の期待結果を満たす。
- **AC-009**: AC-6868-1 — Hermes initial-prompt argv and long-prompt transport regression checks pass（#6868 amendment。原典のチェック欄は持ち越さない）。
- **AC-010**: AC-6868-2 — Unsupported Monitor profiles are excluded before claims, with no failed attempt consumed（#6868 amendment）。
- **AC-011**: AC-6868-3 — Issue #6868 source is verified and merged into develop（#6868 amendment）。
- **AC-012**: `cargo test -p gwt-skills -p gwt-agent -p gwt --all-features` が GREEN（bridge symlink / config merge / `build_hermes_args` の各フラグ / wizard gating / `hermes_is_configured` のテストを含む）（原典 成功基準）。
- **AC-013**: `cargo clippy --all-targets --all-features -- -D warnings` がエラー無し、`cargo fmt` 差分なし（原典 成功基準）。
- **AC-014**: 実機（browser-check 隔離起動）で AS-1（認証 bridge 起動）/ AS-3（未設定案内）/ AS-4（setup launcher）/ AS-5（起動オプション反映）を観察できる。`hermes` バイナリ未導入の環境では UI 表示とファイル生成（symlink / merge / フラグ生成）で検証し、実起動 smoke の未実施理由を明示する（原典 成功基準）。
- **AC-015**: プロジェクト全体のテストカバレッジ 90% 以上を維持する（原典 成功基準）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

なし。その他の参照（front matter の depends_on には入れない）：opencode-agent-alignment（#3151、agent 整合パターンの前例。FR-010 の command_override 機構が FR-006 移管の前提）、#3160（未転記。FR-006 / AS-4 in-pane launcher の移管先）、#1921 エージェント管理（未判定）、#2014 Launch Wizard（未転記）、#1933 設定とプロファイル（未転記）、Issue #6868（FR-008 の owner）。

## 変更履歴

- v4 r1（2026-12-29、オーナー決定 2026-12-25）：意味変更。対応をやめたため、廃止にした。要件の文は変えていない。
- v2 r1（2026-12-25、#9052）：意味変更。起動画面で Provider と Model を人が選ぶ部分に「置き換え」と後継を明記した。
- v1（2026-12-04、#8148）：Issue #3152 から転記。受け入れシナリオ・成功基準へ AC 番号を付番した。
- v2 r1（2026-12-25、#8152）：意味変更。FR-008 の渡し方を、`--query` から gwt のプラグインに置き換えた。元の文面は残した。
- v3 r1（2026-12-26、#8149）：意味変更。FR-003 に AC-005 と同じ置き換えを明記した。文面は変えていない。
