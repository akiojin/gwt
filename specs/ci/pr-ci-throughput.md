---
id: pr-ci-throughput
title: PR CI の所要時間短縮 — 全作業の着地律速の解消
area: ci
version: 1
revision: 1
status: current
depends_on: []
issues:
  - 5170
supersedes_issues:
  - 5170
---

# PR CI の所要時間短縮 — 全作業の着地律速の解消

> 転記注記: 原典は Issue #5170 のコメント格納型 SPEC（spec=コメント ID 6881687359、2026-11-14 版。plan は複数コメントに分割）。原典は親 AC-1〜AC-7 と子 Issue ごとの節で構成され、FR 番号を持つのは #5599 の節（FR-5599-1〜4）だけのため、それ以外は転記時に付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。原典のチェック欄は持ち越さない。状態注記: Issue は OPEN のまま。AC-2／AC-3／AC-6 は確定済み、AC-1／AC-4／AC-5／AC-7 は未達（部分的に実測値が改善している段階）。子 Issue の有限スライスは多数が配送済みだが、親の長期性能基準は未完のまま保持する（各スライスの配送証跡は原典コメントに残し、本ファイルには確定した契約のみを転記する）。

## 目的と対象範囲

PR の CI が遅く、すべての作業の着地が律速されている問題（ユーザー判断により 2026-10-08 から最優先で扱う）を扱う。実測（2026-10-08、直近 25 本の develop マージ）: PR 作成→マージ p50 130 分／p90 512 分、Test workflow 1 周 p50 32 分／p90 48 分、マージ 1 本あたりの base 同期回数 4.4 回、着地間隔 p50 56 分、runner 待ち最大 16.6 分。クリティカルパスは (1) 必須 Flake detection が 1800 秒の固定予算を使い切る（p50 30.8 分）、(2) Windows の直列チェーン（five runs 14.7 分＋Test (Rust, Windows) 10 分で合計 26.8 分）、(3) Test (Rust workspace) 16.4 分と coverage 待ちの Clippy。merge queue はリポジトリが User 所有のため使えず（#4937）、develop の strict は 2026-10-08 に外した（#5169）。

## 対象外

- organization への移管（PM 裁定で行わない。URL・更新配信・インストーラへの影響が理由）
- 製品コード・UI の変更（本仕様は repo 固有の CI 政策）
- branch protection の変更そのもの（提案と owner 向け適用手順の記録まで。適用は owner 操作）
- release の macOS 移行のうち製品最低 OS・署名公証・artifact target の判断（#6532 の followup として別途扱う）

## 用語

- **required check**: branch protection で必須とされた CI チェック（当初 11 件、後に 13 件）
- **Flake detection**: 変更対象テストを反復実行して flake を検出する必須ジョブ
- **base 同期**: PR ブランチへ base（develop）の取り込みを行うこと
- **cancel_running**: 製品ツリー不変を証明できた場合に旧 run を取り消す classifier の判断

## 振る舞い

- CI の各ジョブは、正しさのゲートとして異なる目的を持つものだけを PR／push のクリティカルパスに置く。観測専用の計測は nightly／手動へ移す。
- Flake detection は required のまま維持し、反復は固定予算の使い切りではなく上限回数と総時間予算で制御する。
- 計測は repo 内のスクリプト（`scripts/ci_throughput.py`）で行い、各子 Issue は変更前後の数値をそれで記録する。計測の修復（測り方の修正）を速度向上と扱わない。
- 子 Issue: #5169（post-merge CI と strict=false）／#4821（Test のクリティカルパス）／#4135（テストバイナリの link fan-out）／#5105／#4174／#5171（Flake detection）／#5172（Windows 並列化）／#5173（Lint）／#5174（計測スクリプト）／#5175（quick-xml）。後続の子作業として #5566（Flake 総時間予算）、#5599（ジョブ棚卸し）、#6532（macOS runner 移行）と、本 Issue 自身の有限スライス群がぶら下がる。

## 機能要件

ジョブ棚卸しと不要計測の除外（子 Issue #5599）:

- **FR-001**: 現在の全 CI ジョブについて、目的・trigger・直近 50 回の完了 workflow run（サンプル数と証拠欠落を明示）・平均実行ジョブ時間・保護対象かどうか・最新の欠陥／失敗証拠を #5599 に記録する（原典 FR-5599-1）。
- **FR-002**: 異なる正しさのゲートを加えない冗長な作業は除去し、観測専用の計測は PR／push CI の外へ移す。保護対象 13 件の context・全テスト棚卸し・coverage 閾値・post-merge 失敗通知は保持する（原典 FR-5599-2）。
- **FR-003**: branch protection の変更案と owner 専用の適用手順は PR に記録し、リポジトリ保護を直接変更しない（原典 FR-5599-3）。
- **FR-004**: 変更前後の PR クリティカルパスの中央値を、時刻付きの source／run サンプルとともに記録し、実測と反事実（counterfactual）を区別する（原典 FR-5599-4）。

Flake detection の総時間予算（子 Issue #5566 による AC-2 の改訂）:

- **FR-005**: required CI の Flake job は、選択された変更対象だけを比較して 300 秒以内に終わらなければならない。detector の予算はコンパイル・テスト一覧取得・反復のすべてを含み、required CI では 220 秒に設定する（job の overhead の実測分を確保するため）。standalone 呼び出しの既定値は 600 秒で、これも総時間予算とする。この総時間の意味が、従来の「コンパイルを除く実行予算」の意味に優先する。追加の環境変数や互換モードは導入しない。残り予算は経過した setup と初回実行コストを差し引いて残りの対象で共有する。最大 20 回・library 2 回・診断の保持・決定的失敗の扱い・既存の品質ゲートは保持する（元は ID なし、転記時に付番。原典 #5566 節の規範内容）。

compiler 証拠に基づく Flake 選択（本 Issue の有限スライス）:

- **FR-006**: Flake の library 選択は、Cargo の完了済み listing の正確な library 実行ファイルと対応する rustc dep-info を使い、どの source ファイルがコンパイルされたかを証明する。変更された既存 source がその library に含まれないことが証明できた場合に限り、その library の選択から除外できる。メタデータの欠落・不正・source root の不一致・削除された source・テスト未対応のコンパイル済み source は、既存の full-target fallback を保持する。完全なテスト一覧・選択名の意味・2 回の必須比較・integration の上限・既定 threading・予算会計・診断は保持する（元は ID なし、転記時に付番。原典「compiler-proven Flake library ownership」節の規範内容）。
- **FR-007**: compiler 証拠で正に証明された空の library 選択は、証拠なしとして全件 fallback に倒さず保持する。新しい空経路を許すのは、一致する compiler メタデータで除外が証明された同一 crate の既存 source が少なくとも 1 つある場合に限る。コンパイル済みの変更入力・欠落／削除／未対応の入力・manifest／build／config／他 crate の変更・未知のパスは全件 fallback を保持する（元は ID なし、転記時に付番。原典「compiler-proven empty Flake selection」節の規範内容）。
- **FR-008**: classifier と Flake detector は、所有者の変更を「CI が実際にテストする commit」から導出する。pull_request イベントでは checkout は GitHub の merge commit であり、その第1親が現在の base tip・第2親が PR head である。HEAD がちょうど 2 親を持ち第2親がイベントの PR head SHA と一致する場合に限り、両者は first-parent...head を比較する。それ以外の形（非 merge checkout・head 不一致・履歴が読めない）は既存挙動（PR files API／イベント base）を保持する。push と merge_group の経路は変更しない（元は ID なし、転記時に付番。原典「current-base Flake selection」節の規範内容）。

重複 Test の回避（本 Issue の有限スライス）:

- **FR-009**: 製品ツリーが不変な bookkeeping のみの push では、現在の run を特定でき、すべての旧 active predecessor が（既存の .gwt bookkeeping を除いて）同一の製品ツリーを持つことを証明できた場合に限り、旧 run を取り消せる（cancel_running）。base source の変更・履歴の欠落／証明不能・順序不明・run 証拠の取得不能は新しい経路を許可しない。旧 check を新 head に再利用してはならず、現在の check はすべて実行する。base_only 診断と #5059 の base-sync 保持は維持し、metadata-successor の取消と base-sync の取消は既存 audit で区別する（元は ID なし、転記時に付番。原典「avoid duplicate Test work after metadata-only pushes」節の規範内容）。

計測の正しさ（本 Issue の有限スライス）:

- **FR-010**: skipped check は実行されていないため、その開始時刻を実行時間の証拠にしない。実行された required check には有効な開始時刻と非負の区間を要求する。skipped の開始は当該要件では無視し、実際の完了時刻は完了端点に保持する。実行済みチェックの時刻の欠落・不正は未測定のままとし、合成時刻や 0 時間を作らない。集計の開始が最後の required 完了より後になる場合は完了時間を未測定とし、値を吊り上げたり作ったりしない（元は ID なし、転記時に付番。原典「skipped-check completion measurement」節と集計窓補正の規範内容）。

macOS runner の移行（子 Issue #6532）:

- **FR-011**: 非 release CI（build.yml/check-macos、lint.yml/lint-macos、cache-warm.yml/warm-macos）の実 runner selector は標準 arm64 の macos-15 とする。既存の job ID／check 名・trigger／needs／concurrency／timeout・Rust 版・Rust home reset・cache 共有・compile／lint／test の範囲・required contexts／coverage 基準は維持する。release.yml の portable macOS selector 2 箇所も同じ macos-15 へ揃える（AC-R1。rustup reset の実行内容は維持し、image 限定コメントを整合させる＝AC-R2）（元は ID なし、転記時に付番。原典 #6532 節と release 追補の規範内容）。

## 受け入れ基準

- **AC-001**: 連続 10 本の全緑 PR run で、Test workflow の所要時間が p50 18 分以下・p90 22 分以下（変更前は 32／48 分）（未達: 原典の最終実測では Test p50/p90 は数値上しきい値圏まで改善したが、literal な全緑が 10 本中 2〜4 本に留まり未確定）。
- **AC-002**: required checks の完了（最初の job の開始から最後の check の完了まで）が p50 20 分以下（確定済み: 2026-11-15 の最新 10 本連続マージ PR で中央値 1060 秒＝17 分 40 秒、欠測 0。current 13 件と旧 11 件名の投影の両方で同じ中央値）。
- **AC-003**: PR 作成→マージが p50 60 分以下、マージ 1 本あたりの base 同期回数が 0.5 回以下。変更前と同じ方法で測定する（確定済み: 原典でチェック済み。実測では merge p50 18 分台・同期 0.1 回）。
- **AC-004**: runner 待ちが p90 2 分以下（未達: 原典の最終実測で p90 4〜5 分台）。
- **AC-005**: どの required check も所要時間が固定予算で決まらない。各 required check の p90 が 18 分以下（未達: Flake の p90 が単発の外れ値で 18 分を超える事例が残る）。
- **AC-006**: develop の post-merge CI の失敗が検出され、Issue として起票される（#5169）（確定済み）。
- **AC-007**: 計測スクリプトが repo にあり、各子 Issue が変更前後の数値をそれで記録している（未達: スクリプト（`scripts/ci_throughput.py`）は存在し子 Issue 群は数値を記録しているが、全子 Issue の前後記録の完全性は未証明と原典が保持）。

## 非機能要件

なし（数値目標と計測条件は受け入れ基準が保持する）。

## 依存仕様

なし（coverage 閾値などの既存ゲートは変更せず保持する前提）。

## 設計

- PM default ruling（いずれも override available）: (1) Flake detection は required のまま残し、反復を「固定予算」から「上限回数」へ変える。理由: 30 分の原因は予算の使い切りであり検出力ではない。required から外すには設定変更が要る。(2) Windows の five runs は nightly へ移さず並列化だけ行う。理由: SPEC #4740 の AC-8 を弱めないため。(3) organization への移管は行わない。理由: URL・更新配信・インストーラへの影響。strict=false と 1 周 20 分以下で十分に効果が出る見込み。
- 有限スライスの進め方: 各スライスは単独で配送可能に切り、最終 HEAD の実 CI と before／after の実測を記録してから着地させる。1 本の結果から親の長期基準を満たしたと主張しない。
- 否決された実験の記録: lint.yml audit の ubuntu-slim 移行は実測で通常 VM 26〜35 秒に対し slim 57 秒と遅く、証拠に基づいて否決し workflow と契約を byte 同一に復元した（PR #7422 は merge 前に close）。再試行しないための記録として保持する。
- macOS cache の根本原因（#7444 で配送）: Clippy 先着による不完全 cache の固定が原因で、3 workflow の macOS 共有 key を揃え Check／Clippy を restore-only にした。

## 変更履歴

- v1 r1（2026-12-04）: 初版。Issue #5170（コメント格納型 SPEC、2026-11-14 版）から転記。原典 FR-5599-1〜4 を FR-001〜FR-004 へ対応づけ、FR 番号のなかった各節の規範内容に FR-005〜FR-011 を付番した。原典 AC-1〜AC-7 を AC-001〜AC-007 へ対応づけ、確定状態を本文に明記した。
