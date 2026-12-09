---
id: development-build-profiles
title: 開発・テストビルドの Cargo プロファイル（デバッグ情報の軽量化と rust-lld）
area: ci
version: 3
revision: 1
status: current
depends_on: []
issues:
  - 4824
supersedes_issues: []
---

# 開発・テストビルドの Cargo プロファイル（デバッグ情報の軽量化と rust-lld）

> 転記注記: 原典は `docs/build-profiles.md`（Issue #4824 の設計・計測記録）。原典は基準 ID を持たないため、FR／AC は転記時に付番した（対応は MIGRATION.md の対応表に記録。内容・確定状態は変えない）。計測の詳細記録（verify run の記録 ID とサンプル生値）は原典文書と verify store に残し、本ファイルの設計節には判定に使った要約のみを収める。採用済みの設定は移行時点で `Cargo.toml`（workspace プロファイル）と `.cargo/config.toml`（rust-lld）に実在することを確認した。

## 目的と対象範囲

開発・テストビルドのコスト（Issue #4824）を下げるため、workspace の dev／test プロファイルのデバッグ情報と Windows MSVC のリンカの置き方を定める。対象は次を含む。

- workspace メンバークレートと依存クレートの dev プロファイルの `debug` 設定（test プロファイルは dev を継承する）
- `x86_64-pc-windows-msvc` ターゲットのリンカ選択
- プロファイル／リンカ変更の採用判定（計測方法としきい値）と、ローカル受け入れの手順
- CI におけるビルドプロファイル変更の観測（比較計測の実行と解釈の規則）

## 対象外

- release プロファイルの設定（本仕様の採用変更では触らない）
- リポジトリの性能予算そのもの（AGENTS.md と `docs/perf/README.md` が所有し、本仕様では変更しないと原典が明記する）

## 用語

- **冷間（cold）ビルド**：対象 target を消去した状態からのビルド。計測は `cargo clean` ではなく対象 target のみの除去で行う。
- **ペアサンプル**：同一ホスト・同一 target・同一コマンドで、変更前（ベースライン）と変更後を対にした冷間計測。`target` の容量は各計測の直後に測る。
- **valid_for_comparison**：CI 観測の比較が有効かどうかを示すフラグ。ベースラインと候補の双方で、計測と復元の全 run が揃った比較だけが true になる。

## 振る舞い

- プロファイル／リンカの変更候補は、ペアサンプル（変更前・変更後の冷間 `cargo test --no-run` を各2回）で評価する。中央値の改善が両サンプルとも採用しきい値（10%）以上で、かつ容量が増えない候補だけを残す。片方のサンプルでも悪化した候補は、平均で速くても残さない。
- 採用した変更は、ローカル受け入れ（Windows フルテスト、バックトレースの位置確認、release ビルド）を通してから確定する。
- CI では、プロファイル／リンカ設定に触る変更について、候補ビルドの後に設定を復元してベースラインと比較する観測を走らせる。観測は必須チェックを置き換えず、失敗してもマージを妨げない。

## 機能要件

- **FR-001**: Workspace crates use `debug = "line-tables-only"`: backtraces retain source file and line locations, but full debugger variable/type information is omitted. The test profile inherits the development profile.
- **FR-002**: Dependencies use `debug = false`. Dependency source locations and full debug information are deliberately omitted; workspace backtrace locations remain.
- **FR-003**: `x86_64-pc-windows-msvc` uses the Rust toolchain's `rust-lld` linker. This target setting applies to release builds too. Other targets keep their default linker. The existing `incremental = false` setting is unchanged.
- **FR-004**: プロファイル／リンカ変更の採用・維持は、ペアサンプルの中央値改善が両サンプルとも 10% 以上であることを条件とする。片方のサンプルでも悪化した候補は採用しない。
- **FR-005**: The local acceptance suite includes full Windows tests for `gwt-core` and `gwt` with all features, a workspace backtrace location check, and a release build to exercise the linker outside the development profile.
- **FR-006**: Linux Build and Windows Check compare profile/configuration changes using `python scripts/measure-build-profile.py measure --base HEAD^`. On pull requests, the checkout is GitHub's merge commit and its first parent is the base branch. For another local comparison, pass an explicit baseline revision with `--base`. The script applies baseline profiles and Cargo configuration to the same current source and lockfile, uses independent empty target directories, and measures cold/warm `cargo test -p gwt --no-run --locked` time and target bytes for both settings. It restores the original file bytes, records toolchain/settings and exit codes, and removes only its own temporary directories. Results appear in the job summary and `build-profile-Linux` / `build-profile-Windows` artifacts. These observations have a 15-minute limit and are non-blocking. They add no test execution suite and do not replace the existing required checks on Linux, Windows, and macOS.
- **FR-007**: A timed-out, failed, incomplete, or unrestored comparison is not acceptance evidence; inspect `valid_for_comparison` and all four runs.
- **FR-008**: For a debugging session needing full symbols, temporarily override the relevant Cargo profile settings instead of making full dependency symbols the default.（元は ID なし、転記時に付番。原典 `docs/build-profiles.md` の「Settings and tradeoffs」）
- **FR-009**: Each sample requires an actual, positive native timing and successful link; a cached Cargo invocation cannot qualify.（元は ID なし、転記時に付番。原典 `docs/build-profiles.md` の「Windows linker comparison」。リンカ比較のサンプルの条件）

## 受け入れ基準

- **AC-001**: 採用したプロファイルとリンカのもとで、既存のパニック捕捉テスト `cli::hook::envelope::tests::stop_additional_context_panics_in_debug_and_falls_back_in_release` が `RUST_BACKTRACE=full` で通過し、バックトレースに workspace のフレームが `crates/gwt/src/cli/hook/envelope.rs:178`、`:246`、`:360` で残る（パニックのヘッダー以外にも file／line 情報があることの確認）（検証方法：テスト実行とバックトレース出力の確認）
- **AC-002**: 採用変更のローカル受け入れ（Windows フルテスト、バックトレース位置確認、release ビルド）が全て通過する（検証方法：各コマンドの実行結果）
- **AC-003**: プロファイル／リンカ設定に触る変更の CI で比較がジョブサマリと成果物に出力され、`valid_for_comparison` が false の比較が受け入れ証拠として使われていない（検証方法：CI ジョブサマリと成果物の確認）

## 非機能要件

なし（数値条件は FR-004 の採用しきい値 10% と FR-006 の観測上限 15 分に置く）

## 依存仕様

なし。AGENTS.md の性能予算（`docs/perf/README.md` の完了条件）は本仕様では変更しない。

## 設計

採用判定の計測要約（原典 `docs/build-profiles.md`。記録 ID の詳細は verify store に残る）。

プロファイルの比較は 2026-10-02 に Windows で計測した（source `31d91a720`、Rust 1.95.0、LLVM 22.1.2、`CARGO_BUILD_JOBS=8`）。冷間の各 run は、レジストリとツールチェーンがキャッシュ済みの状態で、別々の空の target ディレクトリを使った。コマンドは `cargo test -p gwt --no-run --locked`（その target ディレクトリと候補のプロファイル上書きつき）。warm の run は同じコマンドを直後に繰り返した。4 つの候補はすべて既定の MSVC リンカを使った。

| 候補 | 冷間の秒数（2 run） | warm の秒数（2 run） | target の平均バイト数 |
| --- | --- | --- | ---: |
| Original full debug | 291.199 / 347.237 | 1.173 / 1.112 | 22,614,207,216 |
| Workspace line tables only | 240.946 / 256.411 | 1.089 / 1.076 | 13,015,222,492 |
| Dependency debug disabled | 265.313 / 272.186 | 1.151 / 1.122 | 15,522,693,670 |
| Both profile changes | 210.419 / 208.102 | 1.111 / 1.073 | 5,537,599,791 |

- 2 つのプロファイル変更を合わせた候補は、冷間時間の平均を 319.218 秒から 209.260 秒へ短縮し（34.45%）、target 容量を 75.51% 削減した。workspace のみ・依存のみの冷間平均の短縮は 22.10% と 15.81%。合わせた候補はペアサンプルの両方で 10% の採用しきい値を超えた（27.74% と 40.07%）。2026-10-01 の PM 裁定により、2 つのプロファイル設定は 1 つの候補として評価してよい。しきい値未満で残した候補はない。1 秒前後の warm の値からは、意味のある速度改善は言えない。記録：`vrr-e7290e38c9a94845a880f3af4754da80`。
- 容量は target ディレクトリ配下のファイル長の合計で（ハードリンクされたパスは別々に数える）、割り当て済みディスクブロックではない。
- リンカの比較：プロファイル採用後、`gwtd` バイナリを MSVC 14.50.35717 と `rust-lld` で交互に 2 回ずつリンクした（Rust のコンパイルと Cargo のオーバーヘッドを除いた、リンカ自身の `/TIME` の総経過時間）。MSVC は 2.484／2.500 秒（平均 2.492 秒）、rust-lld は 1.736／1.761 秒（平均 1.7485 秒）。平均リンク時間の 29.84% 短縮が 10% の採用しきい値を超えるため、`rust-lld` を残した。記録：`vrr-c1bfce5838104597b6eff7bfbff0e604`。
- 最終の組（両プロファイルと `rust-lld`）：同じ source での独立した空 target の run は、冷間 200.51 秒、warm 1.31 秒、target 5,597,305,665 バイト。元の 2 run の冷間平均より 37.19% 速い。採用を決めるのは、上のプロファイル比較とリンカ比較である。
- バックトレース：採用したプロファイルとリンカのもとで、workspace のフレームが `crates/gwt/src/cli/hook/envelope.rs:178`、`:246`、`:360` に残った（AC-001）。
- CI 観測の証跡（Issue #4824 のコメント 5940385210・5940928533、2026-10-01）：PR #4893 の Build run 36923113467 で、成果物 `build-profile-Linux`／`build-profile-Windows` の双方が `source_restored=true`、`valid_for_comparison=true`、4 run、終了コードすべて 0 だった（冷間は Linux 325.284 秒 → 240.543 秒、Windows 440.810 秒 → 229.173 秒）。マージ後の最終 run の Windows の再計測は 15 分の上限内に before の組しか得られず `valid_for_comparison=false` となり、受け入れ証拠から除外された。

## 変更履歴

- v1 r1（2026-12-04）：`docs/build-profiles.md`（Issue #4824）から移行（初版）。原典に基準 ID がないため FR-001〜FR-007・AC-001〜AC-003 を転記時に付番した（対応は MIGRATION.md の対応表に記録）。
- v2 r1（2026-12-08、#8149）：AC-001 と設計節の計測要約を原典（`docs/build-profiles.md`、CI 観測の証跡は Issue #4824 のコメント 5940385210・5940928533）から転記し直した。v1 の AC-001 のバックトレース位置（`test/unit/terminal.rs:106`／`:111`）と、設計節の日付 2026-07-12・候補 A〜E とその数値・PR #4827 は原典に無かった（原典は `crates/gwt/src/cli/hook/envelope.rs:178`／`:246`／`:360`、2026-10-02、候補 4 つとリンカ比較、PR #4893）。FR-001〜FR-007、AC-002・AC-003 は変えていない。
- v3 r1（2026-12-09、#8149）：原典（`docs/build-profiles.md`）と箇条単位で照合し、和訳で原典の文が落ちていた 6 件（FR-001・FR-002・FR-003・FR-005・FR-006・FR-007）を原典の全文（英文のまま）へ差し替えた（FR-001・FR-002 のトレードオフの文、FR-003 の「This target setting applies to release builds too」、FR-005 の「for `gwt-core` and `gwt` with all features」と release ビルドの目的、FR-006 の `--base HEAD^`・計測スクリプトの動作・成果物名、FR-007 の原文。v2 の FR-007 の「詳細記録へのリンクはジョブサマリに残す」は原典に無い）。原典にあって本ファイルに無かった ID なしの規範文 2 件を FR-008・FR-009 として原文で追加した。FR-004 と AC-001〜AC-003 は変えていない。（差し替え 6 件、追加 2 件）
