---
id: release-flow
title: リリースフロー — ビルド配布・/release プロセス・CI 自動化・健全性チェック
area: release
version: 3
revision: 1
status: current
depends_on: []
issues:
  - 1932
  - 8213
supersedes_issues:
  - 1932
  - 1302
  - 1927
---

# リリースフロー — ビルド配布・/release プロセス・CI 自動化・健全性チェック

> 転記注記：出典は Issue #1932 のコメントに格納された SPEC 本体（issuecomment-5014660946、2026-07-19 時点で 2026-06-10 改訂・2026-07-19 改訂・#4339・#5177 の追補を含む現行形）。原典の SC-001〜SC-005 は AC-001〜AC-005 へ、SC-RA1〜SC-RA3 は AC-006〜AC-008 へ、AC-HK1〜AC-HK3 は AC-009〜AC-011 へ、AC-RS1〜AC-RS4 は AC-012〜AC-015 へ対応づけた。NFR-001・NFR-002 は NF-001・NF-002 へ対応づけた。FR 群（FR-001〜FR-030、FR-RA1〜FR-RA9、FR-HK1〜FR-HK3、FR-RS1〜FR-RS3）は原典の ID を保持した。
>
> 差異注記（転記時に確認した現行ルールとの差異。内容は原文どおり転記し、注記のみ付す）：(1) FR-003 は「!→major」とするが、現行のリポジトリ規約（Issue #4373）では `type!:` と `BREAKING CHANGE:` footer はバージョンを決めず、メジャー昇格は Prepare Release で `bump=major` を明示した場合のみである。2026-06-10 改訂の FR-RA2 も「`bump=auto` は breaking 検出時に失敗し、major は明示でのみ確定」とし、FR-003 の該当部分は実質置き換えられている。(2) FR-024 は main への PR を develop からのみ許可とするが、#5177 追補（FR-RS2）により versioned release PR も条件付きで受け入れる形へ拡張されている。(3) 本 Issue の本文側にはタスク一覧のみがあり、仕様本体はコメント側にある。

## 目的と対象範囲

gwt のリリースフローは、develop ブランチでのバージョン更新から GitHub Release 配布・npm publish までを一貫して管理する。本仕様は以下の 4 領域を統合的に定義する：

1. **ビルド配布**：5 プラットフォーム向けクロスコンパイル、GitHub Release アップロード、npm postinstall + on-demand fallback によるバイナリ配布
2. **/release プロセス**：LLM ベースの `/release` コマンドによる develop ブランチでのバージョン更新・CHANGELOG 生成・Release PR 作成
3. **CI 自動化**：main マージ後のタグ作成・GitHub Release・ビルド・npm publish の自動実行
4. **健全性チェック**：リリースフロー構成の整合性検証

リリースフロー全体像：develop（バージョン更新・CHANGELOG 更新・コミット）→ PR（develop → main）→ main（マージ）→ CI 自動実行（release.yml）→ GitHub Release（タグ・バイナリ・CHANGELOG）+ npm publish。develop → main は一方通行。main → develop の同期は行わない。

前提：本仕様は #1927（インフラ SPEC）のビルド配布部分を継承・拡張したもの。Conventional Commits でコミットメッセージを管理（commitlint で CI 強制）。Cargo.toml の `workspace.package.version` がバージョンの唯一のソース。main への PR は develop からのみ許可（pr-source-check.yml で CI 強制）。

## 対象外

- #5177 追補の Out of scope：version classification、protected-branch settings、build matrix and asset formats、PM runtime repair beyond the coordination boundary。
- #4339 追補の Out of Scope：hook 内のチェック内容変更、任意プロジェクトへの自動導入、UI 変更。

## 用語

- **Prepare Release**：`workflow_dispatch` で起動し、CI が develop を対象にバージョン更新・CHANGELOG 生成・Release PR 作成を行うワークフロー（2026-06-10 改訂で復活）。
- **frozen release PR snapshot**：version と CHANGELOG の変更が develop に着地した後、その正確な commit に固定された `release/vX.Y.Z` ref（#5177）。

## 振る舞い

### US-1: bunx/npx および GitHub Releases 経由で gwt を配布する（P0）

ユーザーとして、`bunx @akiojin/gwt` または GitHub Releases からバイナリをダウンロードして gwt を使いたい。

1. `bunx @akiojin/gwt` を実行すると、初回は自動的にプラットフォーム向けバイナリがダウンロードされ、gwt が起動する。
2. 2 回目以降はキャッシュから即座に起動する。
3. GitHub Releases ページから手動でバイナリをダウンロードして実行できる。
4. 5 プラットフォーム（macOS arm64、macOS x86_64、Linux x86_64、Linux aarch64、Windows x86_64）のバイナリが利用可能。

### US-2: /release コマンドで Release PR を作成する（P0）

開発者として、`/release` コマンドを実行して develop ブランチでバージョン更新・CHANGELOG 更新を行い、main への Release PR を作成したい。

1. develop ブランチで `/release` を実行すると、Conventional Commits を解析してバージョンが自動判定される。
2. 変更内容とバージョンがユーザーに提示され、承認を得てからファイル更新が行われる。
3. メジャーバージョン更新時は追加の警告と承認フローが表示される。
4. Cargo.toml（workspace version）、package.json、Cargo.lock、CHANGELOG.md が更新される。
5. develop → main の Release PR が作成（または既存 PR が更新）される。
6. Release PR に Closing Issue が自動収集・記載される。

### US-2 改訂: どのブランチからでも Release PR を準備する（2026-06-10 改訂）

開発者として、develop に手動で移動せずに、どの worktree／ブランチからでもリリース準備を起動したい。背景：work/feature worktree で起動したエージェント、および「ただリリースしたいだけ」のユーザーが、`/release` のために develop へ手動移動を強いられていた。原因は release 手順が develop チェックアウト前提で、エージェントは PreToolUse フックにより develop へ移れないこと。release は gwt 製品の機能ではなく gwt リポジトリの開発手段であり、gwtd（製品バイナリ）に release サブコマンドを足すと他プロジェクトへ漏れるため不可。歴史的経緯：旧 `prepare-release.yml` は #712 で廃止され LLM ローカル化された。当時の失敗要因は ①外部アクション `akiojin/create-release-pr@v1` 依存、②git-cliff 全履歴 bump によるバージョン後退、③main→develop sync 前提の複雑さ。本改訂はこの 3 要因を回避して CI 側の準備を復活する。

1. GitHub Actions の `Prepare Release` ワークフロー（`workflow_dispatch`）を実行すると、CI が develop を対象にバージョン更新・CHANGELOG 生成・develop→main Release PR 作成を行う。
2. バージョンは最新タグ相対計算（`scripts/compute_release_version.py`）で判定する。`git-cliff --bumped-version` は使わない。`bump=auto` は breaking 検出時に失敗し、major は `--bump major` の明示でのみ確定する。
3. ファイル更新は構造化ツール（`cargo set-version` + `cargo update -w` + git-cliff）で行い、regex 編集に依存しない。更新後に `cargo metadata` パースと `release.yml` の読取り整合を検証し、不一致なら workflow を hard fail する。
4. 承認は生成された Release PR のレビュー／マージで行う（コミット前承認から PR レビューへ移行）。
5. develop→main の一方通行は維持し、main→develop sync は行わない。
6. `release.yml`（タグ・GitHub Release・5 プラットフォームビルド）は無改変。

### US-2 追補: protected develop を経由して Release PR を準備する（2026-07-19 改訂、Issue #3268）

開発者として、Prepare Release を一度起動すると、develop の branch protection を維持したまま release commit が required checks を通過し、develop→main Release PR が作成されることを期待する。背景：Prepare Release run #229 は version/changelog 検証まで成功した後、`GITHUB_TOKEN` で `develop` へ直接 push し、GH006（pull request 必須・9 required checks 未充足）で失敗した。repository の branch protection と workflow の直接 push 契約が矛盾していることが原因である。保護ルールの bypass 追加や admin credential による直接 push は、release 自動化だけを例外化して develop の品質ゲートを弱めるため採用しない。

1. workflow は release commit を `develop` へ直接 push せず、run ごとに一意な一時 branch へ push する。
2. workflow は一時 branch から develop への PR を作成し、9 required checks が成功した後だけ auto-merge する。checks の failure、PR close、merge conflict、timeout は PR URL と原因を表示して失敗する。
3. develop への merge を確認した後にのみ、最新 develop から Closing/Related Issues を収集し、develop→main Release PR を作成または更新する。
4. develop 向け preparation PR の CI を承認待ちにしないため、既存 `PERSONAL_ACCESS_TOKEN` は preparation PR の create/auto-merge API にだけ使用する。git push の develop bypass や最終 develop→main Release PR の作成には使用しない。
5. token が未設定なら version file を変更する前に明示的な error で停止する。
6. 最終 develop→main Release PR は `GITHUB_TOKEN` で作成し、既存の人間による review/merge 承認ゲートを維持する。
7. `release.yml`、main→develop 非同期、最新タグ相対 version 算出、構造化 version 編集の契約は変更しない。

### US-3: main マージで自動リリースされる（P0）

開発者として、Release PR を main にマージすると、タグ作成・GitHub Release・バイナリビルド・npm publish が自動実行されることを期待する。

1. Release PR が main にマージされると、Cargo.toml からバージョンを読み取りタグが作成される。
2. CHANGELOG.md から該当バージョンのノートを抽出して GitHub Release が作成される。
3. 5 プラットフォームのバイナリがビルドされ GitHub Release にアップロードされる。
4. npm パッケージが自動 publish される。

### US-4: リリースフロー構成の健全性を検証する（P1）

開発者として、リリースフロー関連ファイルの整合性を検証するスクリプトを実行したい。

1. `scripts/check-release-flow.sh` を実行すると、リリースフロー構成の整合性がチェックされる。
2. 問題があれば具体的なエラーメッセージが表示される。

### 追補のユーザーストーリー

- #4339：gwt 開発者が worktree を起動すると、追跡済み `.husky/pre-commit`／`pre-push`／`commit-msg` を実行する hook 実体が準備される。
- #5177：work continues merging into develop while a release PR completes its required checks against a stable head. Recovery：for a rejected source tree, merge the intended changes into develop and prepare a new snapshot; never force-update a frozen release head. Diagnostics：the source check reports the head branch, develop snapshot commit, and differing files on refusal。

### エッジケース（原典の記録）

- npm postinstall がインターネット接続のない環境で実行される → on-demand fallback が bunx 実行時にリトライ。
- GitHub Release ワークフローで特定プラットフォームのビルドが失敗 → fail-fast: false で他プラットフォームは続行。
- Conventional Commits に該当しないコミットのみの場合 → patch bump。
- メジャーバージョン更新の検出 → ユーザー承認必須、マイナーへの変更オプション提供。
- 既存タグとバージョン重複 → エラーで中断。
- develop 以外のブランチから /release 実行 → エラーで中断。

## 機能要件

### ビルドと配布

- **FR-001**: GitHub Release ワークフローが 5 プラットフォーム（linux-x86_64、linux-aarch64、macos-x86_64、macos-aarch64、windows-x86_64）のバイナリを生成する。
- **FR-002**: npm パッケージ `@akiojin/gwt` の postinstall スクリプトが GitHub Releases からバイナリをダウンロードする。postinstall がスキップされた場合（bunx 等）、`bin/gwt.cjs` ラッパーが初回実行時にオンデマンドでダウンロードする。
- **FR-003**: Conventional Commits を解析してバージョンを判定する（feat→minor、fix→patch、!→major、それ以外→patch）。※転記注記 (1) 参照：現行規約と FR-RA2 により major 判定は置き換えられている。
- **FR-004**: `Cargo.toml` の `workspace.package.version` がバージョンの唯一のソース。全 crate は `version.workspace = true` で統一される。`package.json` のバージョンも同期する。
- **FR-005**: commitlint により Conventional Commits 形式が CI およびローカル（husky commit-msg hook）で強制される。

### /release プロセス

- **FR-010**: `/release` コマンドは develop ブランチでのみ実行可能。他ブランチではエラーで中断。
- **FR-011**: 実行時に `origin/main` と `origin/develop` およびタグを fetch し、develop を pull する。
- **FR-012**: 前回リリースタグから HEAD までのコミット数を確認し、リリース対象がなければエラーで中断。
- **FR-013**: 最新タグからの相対バージョン判定を行う。`git-cliff --bumped-version` は使用しない（全履歴再計算によるバージョン後退を防止）。
- **FR-014**: バージョン・変更ログ・コミット一覧をユーザーに提示し、承認を得てから続行。メジャーバージョン更新時は追加警告。
- **FR-015**: 以下のファイルを更新：ルート `Cargo.toml`（workspace version）、`package.json`、`Cargo.lock`（`cargo update -w`）、`CHANGELOG.md`（git-cliff）。
- **FR-016**: `chore(release): v{VERSION}` のコミットを作成し develop に push。
- **FR-017**: `scripts/release_issue_refs.py` で Closing Issue を収集。gwt-spec ラベル付き Issue は自動クローズ対象から除外。
- **FR-018**: `develop → main` の Release PR を作成または更新。PR 本文には Summary、Changes、Version、Closing Issues、Related Issues を含む。
- **FR-019**: Closing Issue に対してリリースバージョンと Release PR 番号を含むコメントを追記。

### CI ワークフロー

- **FR-020**: `release.yml` は main への push で発動。`Cargo.toml` からバージョンを読み取り、タグを作成し GitHub Release を作成する。
- **FR-021**: 5 プラットフォームの並列ビルドマトリックス（fail-fast: false）。
- **FR-022**: ビルド成果物を GitHub Release にアップロードし、draft 状態を解除。
- **FR-023**: npm publish を実行（`@akiojin/gwt`）。
- **FR-024**: `pr-source-check.yml` が main への PR を develop からのみ許可。※転記注記 (2) 参照：FR-RS2 により versioned release PR が条件付きで追加された。

### 健全性チェック

- **FR-030**: `scripts/check-release-flow.sh` がリリースフロー構成の整合性を検証する。検証項目：release.yml に不要な sync-develop ジョブがないこと、release-guide ドキュメントが残っていないこと、README が release-guide を参照していないこと。

### Prepare Release（2026-06-10 改訂の追加要件）

- **FR-RA1**: `Prepare Release` ワークフローは `workflow_dispatch` で起動し、常に develop を checkout して操作する（起動 ref に依らず develop を対象とする）。
- **FR-RA2**: バージョン算出は `scripts/compute_release_version.py`（ユニットテスト付き）に集約する。
- **FR-RA3**: バージョン編集後の検証ゲートに失敗した場合、commit/push を行わず workflow を失敗させる。
- **FR-RA4**: `scripts/check-release-flow.sh` は `prepare-release.yml` の存在と、外部アクション非依存・main sync 非導入・`--bumped-version` 非使用・`compute_release_version.py` 使用を検証する。

### Protected develop mediation（2026-07-19 改訂の追加要件、Issue #3268）

- **FR-RA5**: `prepare-release.yml` は `git push origin develop` を含まず、一意な release preparation branch を head とする develop 向け PR で release commit を搬送する。
- **FR-RA6**: develop PR は required status checks を通過して auto-merge され、workflow は merged state を bounded polling で確認してから Release PR 作成へ進む。
- **FR-RA7**: `PERSONAL_ACCESS_TOKEN` は develop 向け preparation PR の CI 起動と PR 操作に限定し、protected branch への直接 push credential または最終 Release PR の主体として使用しない。
- **FR-RA9**: 最終 develop→main Release PR は `GITHUB_TOKEN` で作成し、既存の手動 review/merge gate を迂回する auto-merge 対象にしない。
- **FR-RA8**: `scripts/check-release-flow.sh` は direct develop push の不在、一時 branch PR、auto-merge、merged-state gate、token preflight の契約を検証する。

### worktree の必須 Git hook materialization（Issue #4339）

- **FR-HK1**: gwt リポジトリの materialization で `core.hooksPath` と必須 hook 実体を検査し、既定 `.husky/_` の欠落は既存 Husky installer で冪等に補完する。任意プロジェクトの npm hook 自動実行には一般化しない。
- **FR-HK2**: 指定ディレクトリの欠落や修復失敗を、worktree・不足ファイル・復旧方法付きで起動経路へ報告する。正常な custom hooksPath は保持し、欠落する custom path を勝手に書き換えない。
- **FR-HK3**: 次回 materialization で既存 worktree も修復する。生成先の ignore を維持し、追跡差分を増やさない。

### Frozen release PR snapshot（Issue #5177）

- **FR-RS1**: version and CHANGELOG changes land on develop first. Prepare Release then creates a fixed `release/vX.Y.Z` ref at that exact commit, without moving an existing release ref to newer develop content.
- **FR-RS2**: main accepts same-repository develop PRs for compatibility and versioned release PRs whose complete source tree matches their merge base with develop. New feature content and unrelated source branches are rejected. A main base synchronization that leaves the snapshot tree unchanged is permitted.
- **FR-RS3**: release.yml continues to recognize release branch merge commits. No main-to-develop synchronization is required: source/version edits already reside on develop, and release.yml only creates tags and distribution assets.

### develop へのマージで RC リリースを出す（オーナー指示 2026-12-05、Issue #8213）

実施の時期は、再設計・再構築の後とする。本節は、その時点の到達形を先に定める変更要求である。既存の Prepare Release と Release PR の流れ（FR-RA1〜FR-RS3）をどう扱うか（残すか、置き換えるか）は未決である（下の未整理の点）。

- **FR-RC1**: develop へのマージを契機に、RC リリースを出す。（Issue #8213）
- **FR-RC2**: RC リリースと正式リリースは、チャンネルを分ける。RC は正式リリースの最新版として扱わない。（Issue #8213「正式リリースとのチャンネルの切り分け」）
- **FR-RC3**: RC リリースの版番号は、どのマージ（またはビルド）から作られたかを 1 つに特定できる形で付ける。付け方の具体は未決である。（Issue #8213「マージ／ビルド単位の採番」）

未整理の点（本変更要求では決めていない）：(1) RC の版番号の具体の形。(2) チャンネルの分け方の実体（GitHub Release の prerelease の印を使うか、別の経路にするか）。(3) 正式リリースを出す手順（現行の Prepare Release と Release PR）との関係。(4) 版番号の決め方（コミットの種別からの自動判定、FR-RA2）を RC にどう当てるか。(5) RC リリースごとのシンボルの保管（developer-mode の定め）の手順。

### 2026-12-10 のオーナー裁定 I04（シンボルの保管）

- **FR-I04-1**: デバッグ用のシンボルは、リリースごとに保管し、配布物には入れない。（オーナー裁定 2026-12-10、I04。保管したシンボルの使い方は developer-mode FR-018 が持つ）

## 受け入れ基準

- **AC-001**: GitHub Release が 5 プラットフォームのダウンロード可能なバイナリを生成する。（検証方法：リリース確認。原典 SC-001）
- **AC-002**: `bunx @akiojin/gwt` が macOS、Linux で gwt を正常にダウンロードして起動する。（検証方法：実機検証。原典 SC-002）
- **AC-003**: `/release` コマンドが develop でバージョン更新・CHANGELOG 生成・Release PR 作成を完了する。（検証方法：実機検証。原典 SC-003）
- **AC-004**: Release PR の main マージ後、CI がタグ・GitHub Release・バイナリ・npm publish を自動実行する。（検証方法：CI 確認。原典 SC-004）
- **AC-005**: `scripts/check-release-flow.sh` が全チェックをパスする。（検証方法：スクリプト実行。原典 SC-005）
- **AC-006**: develop 以外の worktree からワークフロー起動だけで develop→main Release PR が作成される。（検証方法：ワークフロー実行。原典 SC-RA1）
- **AC-007**: フォーマット不一致時に検証ゲートが workflow を失敗させ、壊れた bump コミットを作らない。（検証方法：ワークフロー実行。原典 SC-RA2）
- **AC-008**: develop の pull request 必須・strict required checks を維持した状態で Prepare Release が release commit を develop に取り込み、develop→main Release PR を作成する。（検証方法：ワークフロー実行。原典 SC-RA3）
- **AC-009**: 空の `.husky/_` を持つ worktree の materialization 後に必須 hook が揃い、再実行が冪等である。（検証方法：テスト実行。原典 AC-HK1、原典ではチェック済み）
- **AC-010**: 欠落検出・修復失敗診断と、他プロジェクトおよび正常 custom path を変更しないことを回帰テストで確認する。（検証方法：テスト実行。原典 AC-HK2、原典ではチェック済み）
- **AC-011**: Issue #4339 AC-6 の tests／clippy と関連検証が成功する。（検証方法：テスト実行。原典 AC-HK3、原典では未チェック）
- **AC-012**: Issue #5177 AC-1 fixed release head is proven.（検証方法：テスト実行。原典 AC-RS1、原典ではチェック済み）
- **AC-013**: Issue #5177 AC-2 source gate and release trigger are proven.（検証方法：テスト実行。原典 AC-RS2、原典ではチェック済み）
- **AC-014**: Issue #5177 AC-3 requires no reverse synchronization because all version/source edits land on develop first.（検証方法：確認。原典 AC-RS3、原典ではチェック済み）
- **AC-015**: Issue #5177 AC-4 workflow tests and actual release evidence are recorded.（検証方法：証跡確認。原典 AC-RS4、原典では未チェック）
- **AC-016**: develop へ PR が 1 つマージされると、そのマージに対応する RC リリースが 1 つ作られる。（検証方法：ワークフローの実行結果の確認）（Issue #8213）
- **AC-017**: RC リリースが、正式リリースの最新版として取得されない。正式のチャンネルを向く利用者には、RC が更新の候補として出ない。（検証方法：RC を出した後の、正式チャンネルでの更新確認の結果）（Issue #8213）
- **AC-018**: RC リリースの版番号から、元になったマージ（またはビルド）を 1 つに特定できる。（検証方法：版番号とコミットの突き合わせ）（Issue #8213）
- **AC-019**: release workflow contract tests plus real Git fixture tests pass. One real versioned-head release merges while develop receives further merges, with unchanged release head and successful publication.（検証方法：テスト実行と実リリースの証跡確認。原典 Issue #5177 追補の Success criteria、元は ID なし、転記時に付番）
- **AC-I04-1**: リリースの成果物にシンボルが含まれず、そのリリースのシンボルが保管場所から取り出せる。（検証方法：配布物の中身と保管場所の確認）（FR-I04-1）

## 非機能要件

- **NF-001**: postinstall／on-demand を介したバイナリダウンロードは典型的な接続環境で 60 秒以内に完了する。（測定条件：ダウンロード時間計測。原典 NFR-001）
- **NF-002**: `/release` コマンドは LLM エージェントが実行する前提で設計され、各ステップの判定条件とエラーメッセージが明示的に定義される。（測定条件：手順定義の確認。原典 NFR-002）

## 依存仕様

- 本仕様は #1927（インフラ SPEC、未転記）のビルド配布部分を継承・拡張したもの。
- 関連 artifacts（#5177 追補）：`.github/workflows/prepare-release.yml`、`.github/workflows/pr-source-check.yml`、`.github/workflows/release.yml`、SPEC #5170（未転記）。

## 設計

原典の実装詳細：npm パッケージは `"name": "@akiojin/gwt"`、`"bin": { "gwt": "bin/gwt.cjs" }`、`"scripts": { "postinstall": "node scripts/postinstall.js" }`。`scripts/postinstall.js` は OS／アーキテクチャを検出し、GitHub Release からバイナリをダウンロードして `bin/` に配置する。`bin/gwt.cjs` はバイナリ存在チェック → 不在時はオンデマンドダウンロード → Rust バイナリを spawn する。バージョン管理は `Cargo.toml` の `[workspace.package] version` が唯一のソースで、全 crate は `version.workspace = true` で追従し、`/release` コマンドが `Cargo.toml`、`package.json`、`Cargo.lock` を同時に更新する。

リリースフロー関連ファイル一覧（原典）：`.claude/commands/release.md`（/release コマンド定義）、`.github/workflows/release.yml`（main マージ後の CI 自動化）、`.github/workflows/pr-source-check.yml`（develop → main 限定の PR ガード）、`cliff.toml`（git-cliff CHANGELOG 生成設定）、`commitlint.config.cjs`（Conventional Commits ルール）、`scripts/release_issue_refs.py`（Closing Issue 収集ヘルパー）、`scripts/postinstall.js`（npm postinstall バイナリダウンロード）、`bin/gwt.cjs`（npm bin ラッパー + on-demand fallback）、`scripts/check-release-flow.sh`（リリースフロー健全性チェック）。

## 変更履歴

- v1 r1（2026-12-04）：Issue #1932 から転記。原典はコメント格納型（issuecomment-5014660946）で、2026-06-10 改訂（branch-agnostic Prepare Release）・2026-07-19 改訂（protected develop mediation、#3268）・#4339（worktree hook materialization）・#5177（frozen release PR snapshot）の追補を含む。現行ルールとの差異（FR-003 の major 判定、FR-024 の PR source）は転記注記に記録し、内容は原文どおりとした。番号の対応づけは転記注記と `specs/MIGRATION.md` の対応表に記録した。

- 束ね記録（2026-12-04、#8148 第15弾）: Issue #1302（自動更新のレースコンディション修正。原典の仕様 ID は SPEC-1238）を本仕様へ束ねた。照合結果: #1302 の FR-001（GitHub Release をドラフトとして作成し、全アセットのアップロード後にドラフトを解除する）は、本仕様 FR-022（ビルド成果物を GitHub Release にアップロードし、draft 状態を解除）に引き継がれている。FR-003（アセットが存在するキャッシュは 24 時間 TTL）は、installer-and-update（#2041）の FR-001・FR-010（24h TTL キャッシュ）の契約と一致する。FR-002（アセットなしキャッシュの 5 分 TTL）は、ドラフト方式の採用により「アセットのない新バージョンが /releases/latest に見える」状態が通常経路では発生しなくなったため、前提の消滅により引き継がない。#1302 は 2026-03-09 に「Superseded by Unity migration #1553」で閉じられたが、Unity 移行系列（#1539〜#1557）は不採用のため束ね先とはならず、現行仕様である本仕様を束ね先とする（目視判定）。
- 束ね記録（2026-12-04、#8148 第29弾）: Issue #1927（SPEC-9: インフラ — ビルド配信・Docker UI・組込スキル・フック）の US-1（GitHub Release および bunx/npx 経由で gwt を配布する、BUILD ドメイン）を本仕様へ束ねた。根拠は #1927 自身のドメイン分割コメント（BUILD／DOCKER／DESIGN／SEARCH の 4 ドメインへの分割）で、本仕様の転記注記にも「#1927（インフラ SPEC）のビルド配布部分を継承・拡張したもの」と明記されている。#1927 の残りの US も全て後継が確定している（US-2 は docker-devcontainer-ui、US-3〜US-7 は skill-system-and-hooks、US-8 は semantic-search-infrastructure へ束ね）。#1927 は COMPLETED クローズされたもので、不採用ではない。
- v1 r2（2026-12-08、#8149）：オーナー指示（2026-12-05、Issue #8213）を反映し、develop へのマージで RC リリースを出す定め（FR-RC1〜FR-RC3、AC-016〜AC-018）を追加した。実施は再設計・再構築の後。版番号の形、チャンネルの実体、現行の Release PR の流れとの関係は未整理（本文に記録）。変更要求ドラフトであり、決定の原文（DECISIONS.md「リリース方式」）との突き合わせは未了。
- v2 r1（2026-12-09、#8149）：原典（Issue #1932 の spec コメント 5014660946）と箇条単位で照合し、仕様のどの行にも当たらなかった Issue #5177 追補の Success criteria 1 件を AC-019 として原文のまま追加した（差し替え 0 件、追加 1 件）。既存の行は変更なし。
- v3 r1（2026-12-10、#8149）：2026-12-10 のオーナー裁定 I04 を反映し、FR-I04-1 と AC-I04-1 を追加した（シンボルはリリースごとに保管し、配布物に入れない）。 既存の文面は変えていない。
