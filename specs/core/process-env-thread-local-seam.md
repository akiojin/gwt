---
id: process-env-thread-local-seam
title: "ScopedEnvVar による process-global env 差し替えを variable 非依存の thread-local seam に一般化し、テストからの std::env::set_var を CI で禁止する"
area: core
version: 3
revision: 1
status: current
depends_on: []
issues:
  - 4072
supersedes_issues:
  - 4072
---

## 目的と対象範囲

### 調査で判明している事実

- `ScopedEnvVar` canonical: `crates/gwt-core/src/test_support.rs:76`。`env_lock()`（:33）は呼び手保持契約で、読み手（production）は lock を取らないため読み取りレースを防げない。
- 使用数（origin/develop、`git grep -c` 合計）: gwt 2,248（61 ファイル。`app_runtime/tests.rs` 955、`cli/execution_state.rs` 365 …）、gwt-core 12、gwt-agent 6、gwt-github 2。生 `set_var/remove_var` は gwt 101、gwt-docker 33、gwt-core 25、gwt-agent 8、gwt-github 7。
- キー分布上位: HOME 753 / USERPROFILE 743 / GWT_FAKE_GH_MODE 46 / GWT_TEST_GH 44 / GWT_HOOK_BIN 25 / CODEX_THREAD_ID 20 / CODEX_HOME 19 / PATH 15。HOME 系が約 2/3 で、`ScopedGwtHome` 導入後も約 750 箇所が未移行（#4054 は `cli::board` のみ移行）。
- `gwt_home()` を迂回して HOME を直読みする production 経路: `gwt-config/src/settings.rs`、`gwt-core/src/usage/{claude,codex,grok}.rs`、`gwt-agent/src/claude_capabilities.rs`、`gwt-git/src/issue.rs`、`gwt-skills/src/provider_hooks.rs`、`gwt/src/cli/tray/autostart.rs`、`gwt/src/docker_launch.rs`、`gwt/src/knowledge_bridge.rs`。#4060 型 TOCTOU の温床。
- PR #4063（#4057）は `ScopedGwtHome` を複製して `ScopedHookBin` + `HOOK_BIN_OVERRIDE`（`crates/gwt-skills/src/settings_local.rs:609-650`）を追加した。変数ごとに seam を増やすパターンが既に始まっている。
- CI: `--bin gwt` は `env_test_lock` deadlock（#4014）、`-p gwt-core` は未オーナーの 4 失敗を理由に default-parallel job から除外中。

## 対象外

- `--bin gwt` を default-parallel job へ復帰させること（#4014）
- 締切・時間依存テストの安定化（#3404 で対応済み）
- 子プロセス回収によるハング（#3845）
- production コードでの env 読み取り仕様の変更（挙動は同一、seam 挿入のみ）
- `env_lock` の廃止（seam 移行完了後に別 Issue で判断）

## 用語

### 背景 / ユビキタス言語

- **process-global env 差し替え**: テストが `std::env::set_var` / `remove_var`（または `gwt_core::test_support::ScopedEnvVar`）でプロセス全体の環境変数を書き換えること。同一プロセス内の並列テストは全て同じ値を観測する。
- **thread-local seam**: PR #4054（#4052）が HOME 用に導入した `ScopedGwtHome` + `thread_local! GWT_HOME_OVERRIDE` + `gwt_home_override()` のように、テスト側が thread-local に override を置き、production 側の読み取り関数（`gwt_core::paths::gwt_home()`）が `cfg(any(test, feature="test-support"))` 時のみ override を優先する構造。
- **読み手 seam**: production コードが env を直読み（`env::var("HOME")` / `dirs::home_dir()`）せず、override を参照できる 1 つの読み取り関数を経由すること。読み手が seam を通らない限り thread-local 化は効かない。
- **source-scan guard**: `crates/gwt-agent/src/environment.rs:516 agent_tests_never_mutate_the_process_path`（#3895 / PR #3907）のように、テスト領域のソースを文字列走査して禁止パターンを検出するテスト。
- **default-parallel job**: `.github/workflows/test.yml` の `test-windows-default-parallel`（#3404 AC-3）。`RUST_TEST_THREADS` を外して `cargo test -p gwt --lib --all-features` を 3 回連続実行する。

## 振る舞い

### シナリオ 1: 並列テストが他テストの env 差し替えを拾わない

- Given: あるテストが HOME（または任意の変数）を一時的に差し替えている
- When: 同時に別スレッドのテストが同じ変数を読む
- Then: 別スレッドのテストは自分の override（または本来の process env）だけを観測し、削除済み tempdir 等の他テストの値を拾わない（#4060 の再現テストが default parallelism で 3 回連続 PASS）

### シナリオ 2: 新規テストの process-global 書き込みを CI が止める

- Given: 任意 crate のテストに `std::env::set_var("X", ...)` を追加した
- When: `cargo test --workspace` を実行する
- Then: workspace 横断の guard テストが失敗し、違反箇所（file:line）と allowlist 化の手順を出力する

### シナリオ 3: 変数ごとに seam を増やさない

- Given: 新しい変数（例: `CODEX_HOME`）をテストで差し替えたい
- When: 開発者が `gwt_core::test_support` の変数名を引数に取る guard を使う
- Then: 新しい `thread_local!` や専用 guard 型を追加せずに済み、`ScopedGwtHome` / `ScopedHookBin` も同じ機構の薄い alias になっている

### #4695: managed_assets fixture の隔離（限定実装）

既存 ScopedGwtHome は thread-local であり、変更対象はその一般化ではなく、managed_assets unit test の guard 欠落である。repoint_fixture が返却後も隔離 HOME と TempDir を同寿命で保持し、missing-worktree テストも独立した HOME を使う。未知 Work history の保存と incoming event 乖離拒否の契約を維持する。fixture の隔離と drop 後の復元を契約テストで検出し、全 home 依存テストの棚卸しと SPEC #4551 の見逃し理由を #4695 に記録する。coverage 経路の並列負荷下で連続5回 PASS を確認する。EINVAL と HOME 未隔離の因果は未証明であり、製品の repoint 挙動や fsync をこの slice で変更しない。

### #5339: 全体設定の実 HOME 保護

\#5322 のテストで Settings の HOME 直読みが既存 ScopedGwtHome を迂回し、実 config.toml を上書きした。FR-003 の読み手 seam 修正を config/core で共有し、事前 IO guard と番兵検証を追加する限定sliceとして #5339 で配送する。親の一般化 env guard・他変数の移行・AC-1〜9 全体の完了は含めない。成功基準は、CI の全テストの前後で `scripts/ci_home_guard.py` が、実 HOME の config と更新待ちの記録の内容・mtime、および project の置き場が変わっていないと答えること（2026-12-26、どこからも呼ばれていなかった `scripts/test-home-isolation.py` から移した）。

\#5339 pending-update保護の補足: AC-11の事前guardはpending-updateのmanifest.lock作成より先に適用する。AC-13では既存pending-update/manifest.jsonも内容とmtimeを読み取り比較し、変更・復元しない。更新mockは隔離されたdirを受け取る既存*_in APIを使う。

## 機能要件

- FR-001: `gwt_core::test_support` に変数名を引数に取る thread-local override guard（例: `ScopedTestEnv::set(key, value)` / `unset(key)`）と、production 側の対応する読み取り関数（例: `gwt_core::env::var(key)`; `cfg(test)`/`test-support` 時のみ override 優先、それ以外は `std::env::var_os`）を提供する。
- FR-002: `ScopedGwtHome`（gwt-core）と `ScopedHookBin`（gwt-skills、PR #4063）は FR-001 の機構の上に実装し、それぞれ独立した `thread_local!` を持たない。
- FR-003: production の env 読み取り（HOME / USERPROFILE / `dirs::home_dir()` 直読み 12 ファイル、GWT_HOOK_BIN、PATH 注入経路など）を FR-001 の読み取り関数または既存 seam（`gwt_home()` 等）経由に置換する。挙動は同一とし seam 挿入のみ行う。
  - #5339 限定slice: `gwt-config` の全体設定と `gwt-core` の HOME パスは同じ scoped override / 自動テスト HOME を参照する。通常起動の HOME / USERPROFILE 優先順位と設定形式は維持する。
  - #5339 の追加契約: テストが隔離外の実 HOME `.gwt` へ設定 IO / 共通 atomic API で書き込む場合、ディレクトリ作成・一時ファイル・置換より前に panic する。symlink と親 traversal による逸脱も拒否する。これは任意の std::fs syscall を置き換える OS sandbox ではない。
- FR-004: テスト領域（`#[cfg(test)]` 領域と `tests/`）からの `std::env::set_var` / `remove_var` / `ScopedEnvVar::set|unset` を workspace 全 crate で検出する source-scan guard を `gwt_core::test_support` 配下 1 箇所に置く。既存の gwt-agent PATH 専用 guard は統合する。
- FR-005: 真に process env を要する例外は allowlist とし、該当行に Issue 番号と理由をコメントで明示する。guard テストは allowlist 適用箇所を出力に列挙する。
- FR-006: ad-hoc guard 11 個（`ScopedEnv` / `EnvGuard` / `EnvVarGuard` / crate ローカル `ScopedEnvVar`: gwt-github `client/http.rs`・`tests/http_client_test.rs`、gwt `app_runtime/launch.rs`・`app_runtime/tests.rs`・`tests/board_reminder_hook_test.rs`・`tests/hook_health_test.rs`・`board_remote/slack.rs`・`cli/hook/identity.rs`・`cli/hook/runtime_state.rs`・`tests/daemon_runtime_hook_test.rs`・`tests/workspace_identity_session_start_test.rs`・`managed_assets.rs`）を削除し canonical 実装のみ残す。
- FR-007: 子プロセスへ env を渡す用途は `Command::env` へ移し、process env を書かない。
- FR-008: `test-windows-default-parallel` job に `cargo test -p gwt-core --lib --all-features` の 3 回連続実行を復帰させる。
- FR-009: #3983 / #4060 は本 SPEC に fold し、両 Issue の再現テストを本 SPEC の検証に含める。

## 受け入れ基準

### 成功基準

- default-parallel job で `-p gwt` と `-p gwt-core` が 3 回連続 PASS し、env 汚染起因の per-site Issue（#3895 → #4052 → #4057 → #3983 / #4060 型）が新規に起票されなくなる。
- 新規テストが process-global env を書くと CI で必ず検出される。
- env 差し替えの実装が canonical 1 箇所に集約され、変数ごとの seam 追加が不要になる。

### 受け入れ条件

- AC-1: 全 crate の `#[cfg(test)]` 領域と `tests/` から `ScopedEnvVar::set|unset(` および `std::env::set_var|remove_var(` の呼び出しが 0 件になる（allowlist 化した例外はコメントに Issue 番号と理由を持ち、guard テストの出力に列挙される）
- AC-2: `gwt_core::test_support` に変数名を引数に取る thread-local override guard と、production 側の対応する読み取り関数が存在し、`ScopedGwtHome` / `ScopedHookBin` がその上に実装される（別々の `thread_local!` を持たない）
- AC-3: `crates/gwt-core/src/paths.rs` の `gwt_home()` 以外に `env::var("HOME"|"USERPROFILE")` / `dirs::home_dir()` を直読みする production 経路が無い、または seam 経由に置換されている（#4060 の再現テストが default parallelism で 3 回連続 PASS）
- AC-4: ad-hoc guard（`ScopedEnv` / `EnvGuard` / `EnvVarGuard` / crate ローカル `ScopedEnvVar`）11 個が削除され、canonical 実装のみ残る
- AC-5: workspace 横断の guard テストが存在し、任意 crate のテストに `std::env::set_var("X", ...)` を追加すると `cargo test --workspace` が失敗する（RED 確認をコミットに含める）
- AC-6: `.github/workflows/test.yml` の Windows core の 5 回の反復（`cargo test -p gwt-core --lib --all-features`）が、先行版の前と main 向けの PR で必ず成功する
- AC-7: #3983 / #4060 の再現テストが本変更で PASS し、両 Issue が本 SPEC に fold される旨がそれぞれの Issue に記録される
- AC-8: `crates/gwt-agent/src/environment.rs` の PATH 専用 guard が一般化 guard に統合され、gwt-agent 単独の重複スキャンが残らない
- AC-9: **エージェント窓の起動環境変数が漏れてもテストが落ちない。** `GWT_AUTONOMOUS_EXECUTION` と `GWT_PM_SCRATCH_DIR` が process env に設定された状態で `cargo nextest run --workspace --all-features` が PASS する。検証は CI だけでなく、**autonomous 起動した実際のエージェント窓の中で 1 回**行う（CI runner にはこれらの変数が無いため、CI 緑は本 AC の証拠にならない）

- AC-10 (#5339 AC-1): Settings::global_config_path を含む全体設定パスが ScopedGwtHome / Cargo test の隔離 HOME に向かい、config/core の解決先が一致する。
- AC-11 (#5339 AC-2): テストの実 HOME `.gwt` への書き込みをファイル変更前に panic で拒否し、親ディレクトリ・一時ファイルにも触れない。
- AC-12 (#5339 AC-3): gwt-config / gwt-core / gwt の全体設定・HOME 書き込みテストを監査し、隔離経路と実子プロセスの一覧を PR に記録する。
- AC-13 (#5339 AC-4): 実 HOME の番兵と既存 config.toml の内容・mtime が `cargo test -p gwt-core -p gwt -p gwt-config --all-features` 前後で不変と確認できる。

- AC-14 (#8954 AC-1, AC-2): テスト用の偽の実行ファイルは `gwt_core::test_support::write_fake_program` で書く。書き込み先が、リンクをたどった結果も含めて一時の場所の外なら panic し、何も作らない。既存のリンクは、その先のファイルを書き換えずに置き換える。
- AC-15 (#8954): テストのコードが `std::env` から HOME / USERPROFILE を直接読むと、ソースの検査が失敗する。書き込みに使わない読み取りだけ、理由つきの `// home-seam: allow` で許す。

### Notes

- **2026-09-30 の実測（AC-9 の一次証跡）。** #4777 の担当が canonical verify を回したところ、7 本中 nextest だけが FAIL した。

  ```
  FAIL  gwt cli::hook::board_reminder   2 件
  FAIL  gwt cli::pr                     4 件

  env -u GWT_AUTONOMOUS_EXECUTION -u GWT_PM_SCRATCH_DIR cargo nextest ...
    → 6/6 PASS
  ```

  原因は本 SPEC が既に名指ししている機序と同一（**読み手が process env を直読みする**）だが、漏れ元が異なる。#3983 / #4060 は並列実行する他テストが漏らしていたのに対し、**これはエージェント窓の起動環境そのものが漏れている。**

  帰結が違う。CI runner にこれらの変数は無いので **CI はいつまでも緑のまま**で、一方 **autonomous 起動した窓では全件再現しうる** — つまり実装エージェントが canonical verify を通せない側の障害でありながら、CI からは見えない。AC-9 を CI ではなく実際の窓で検証すると定めたのはこのため。

  当該 PR（#4777 T-1、frontend の変更）とは無関係であり、担当には `env -u` で回避して先へ進むよう裁定した。テスト側の修正は本 SPEC の範囲。

- PM default ruling (override available): guard は clippy lint / runtime panic / CI grep ではなく **source-scan テスト（#3895 方式の一般化、gwt-core に 1 つ）**とした。理由: clippy `disallowed-methods` は cfg(test) 領域に限定できず production の正当な `set_var` も弾く。runtime panic は std を hook できない。
- PM default ruling (override available): 一般化の粒度は **テスト側 thread-local override + production 側 1 つの読み取り関数**。書き手側だけの一般化では読み手直読みの TOCTOU（#4060）が消えないため。
- PM default ruling (override available): #3983 / #4060 は本 SPEC に **fold**。同一機序（読み手が process env を直読み）で、単独修正は seam を 3 個目・4 個目に増やす。#3983 に着手済み PR があれば「読み手の seam 化」に限定した先行 merge を許容する。
- PM default ruling (override available): 移行は **Phase 分割・Issue は 1 つ**（A: seam + guard を allowlist 付きで導入 → B: HOME/USERPROFILE 約 750 箇所 → C: 残変数 + ad-hoc guard 削除）。guard を先に入れて増加を止めることを最優先にする。
- PM default ruling (override available): gwt-docker の生 `set_var` 33 箇所は Phase A の inventory で production/test を切り分けてから AC-1 対象か Out of scope かを決める。

## 非機能要件

なし

## 依存仕様

- 親: #3404（closed、default-parallel job の由来）
- per-site 先行: #3895（PR #3907）、#4052（PR #4054、`ScopedGwtHome`）、#4057（PR #4063、`ScopedHookBin`）、#3609
- fold: #3983、#4060
- 隣接: #4014（`env_test_lock` deadlock）
- canonical test_support の由来: #3016（SPEC-3016 FR-003）

## 変更履歴

- v1 r1（2026-12-03）：Issue #4072 から移行（初版）
- v2 r1（2026-12-25）：#8954 を受けて、AC-14（偽の実行ファイルは一時の場所にだけ書き、リンクの先を書き換えない）と AC-15（テストが本物の HOME を直接読まない検査）を加えた。
- v2 r2（2026-12-25）：FR-008 を実装し、AC-6 のファイル名を、この job が移った先の nightly.yml に直した。要件は変えていない。
- v2 r3（2026-12-26）：#5339 の成功基準を確かめる道具を、どこからも呼ばれていなかった `scripts/test-home-isolation.py` から、CI の全テストの前後で動く `scripts/ci_home_guard.py` に移した。守る中身は変えていない。
- v3 r1（2026-12-30、#5170）：意味変更。AC-6 の 3 回連続の確認を、毎晩の job から、先行版の公開を止める Windows core の 5 回の反復へ移した（毎晩の検査をやめたため。`specs/ci/pr-ci-throughput.md` FR-030）。
