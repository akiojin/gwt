---
id: release-flow
title: リリースフロー — ビルド配布・/release プロセス・CI 自動化・健全性チェック
area: release
version: 23
revision: 1
status: current
depends_on: []
issues:
  - 8632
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

前提：本仕様は #1927（インフラ SPEC）のビルド配布部分を継承・拡張したもの。Conventional Commits でコミットメッセージを管理（commitlint を手元の commit-msg hook で強制。FR-005）。Cargo.toml の `workspace.package.version` がバージョンの唯一のソース。main への PR は develop からのみ許可（pr-source-check.yml で CI 強制）。

## 対象外

- #5177 追補の Out of scope：version classification、protected-branch settings、build matrix and asset formats、PM runtime repair beyond the coordination boundary。
- #4339 追補の Out of Scope：hook 内のチェック内容変更、任意プロジェクトへの自動導入、UI 変更。

## 用語

- **Prepare Release**：`workflow_dispatch` で起動し、CI が develop を対象にバージョン更新・CHANGELOG 生成・Release PR 作成を行うワークフロー（2026-06-10 改訂で復活）。
- **frozen release PR snapshot**：version と CHANGELOG の変更が develop に着地した後、その正確な commit に固定された `release/vX.Y.Z` ref（#5177）。

## 振る舞い

### US-1: bunx/npx および GitHub Releases 経由で gwt を配布する（P0）

> 廃止済み（2026-12-25 に明記）：この節のうち npm・bunx に関わる部分。npm の配布は製品から無くなっており、GitHub Releases からの配布だけが有効である。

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

### US-2 追補: develop の保護を残したまま Release PR を準備する（2026-07-19 改訂、Issue #3268。2026-12-26 改訂）

開発者として、Prepare Release を一度起動すると、版の番号と CHANGELOG の commit が develop に入り、その commit を固定した main 向けの Release PR ができることを期待する。背景：`GITHUB_TOKEN` の push は develop の保護に拒まれる（GH006、run #229）。2026-07-19 の改訂は、この commit を develop 向けの PR で運ぶ定めにした。その後の実装は、保護を越えられる `PERSONAL_ACCESS_TOKEN` で直接 push している（Issue #3428）。オーナーは 2026-12-26 に、この直接の push を続けると決めた。PR で運ぶと、検査を待つ間に develop が進み、昇格する RC が develop を覆わなくなって（FR-RC6）、準備をやり直すことになるためである。

1. workflow は、版の番号と CHANGELOG の commit を develop へ直接 push する。同じ push で `release/vX.Y.Z` を作る（FR-RS1）。
2. 直接 push するのはこの commit だけとする。ほかの変更は、これまでどおり PR と required checks を通って develop に入る。develop の branch protection の設定は変えない。
3. この commit の土台は、公開済みの最新の RC が覆っている（FR-RC6）。RC は Build・Test・Lint の検査に通ってから公開される（FR-RC11）。版の番号と CHANGELOG の commit 自身は、main 向けの Release PR の required checks で確かめる。
4. token が未設定なら、version file を変更する前に明示的な error で停止する。
5. main 向けの Release PR は Draft で作り、オーナーが Ready にすることを承認とする（FR-RA10）。
6. main→develop 非同期、最新タグ相対 version 算出、構造化 version 編集の契約は変更しない。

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
- **FR-002**: npm パッケージ `@akiojin/gwt` の postinstall スクリプトが GitHub Releases からバイナリをダウンロードする。postinstall がスキップされた場合（bunx 等）、`bin/gwt.cjs` ラッパーが初回実行時にオンデマンドでダウンロードする。（廃止済み：npm と bunx での配布は 2026-05-21 の変更（コミット c8d269c072「npm の配布経路を外す」）で製品から無くなった。配布は GitHub Releases の installer と portable archive で行う。削除せず明記して残す）
- **FR-003**: Conventional Commits を解析してバージョンを判定する（feat→minor、fix→patch、!→major、それ以外→patch）。※転記注記 (1) 参照：現行規約と FR-RA2 により major 判定は置き換えられている。
- **FR-004**: `Cargo.toml` の `workspace.package.version` がバージョンの唯一のソース。全 crate は `version.workspace = true` で統一される。`package.json` のバージョンも同期する。（廃止済み：この行のうち、npm・bunx・`package.json` に関わる部分。npm の配布は 2026-05-21 に製品から無くなった。ほかの部分は有効）
- **FR-005**: commitlint により Conventional Commits 形式がローカル（husky commit-msg hook）で強制される。CI は形式の違反で落とさない。develop 向けの pull request では検査自体を動かさない（`specs/ci/pr-ci-throughput.md` FR-023）。

### /release プロセス

- **FR-010**: `/release` コマンドは develop ブランチでのみ実行可能。他ブランチではエラーで中断。
- **FR-011**: 実行時に `origin/main` と `origin/develop` およびタグを fetch し、develop を pull する。
- **FR-012**: 前回リリースタグから HEAD までのコミット数を確認し、リリース対象がなければエラーで中断。
- **FR-013**: 最新タグからの相対バージョン判定を行う。`git-cliff --bumped-version` は使用しない（全履歴再計算によるバージョン後退を防止）。
- **FR-014**: バージョン・変更ログ・コミット一覧をユーザーに提示し、承認を得てから続行。メジャーバージョン更新時は追加警告。
- **FR-015**: 以下のファイルを更新：ルート `Cargo.toml`（workspace version）、`package.json`、`Cargo.lock`（`cargo update -w`）、`CHANGELOG.md`（git-cliff）。（廃止済み：この行のうち、npm・bunx・`package.json` に関わる部分。npm の配布は 2026-05-21 に製品から無くなった。ほかの部分は有効）
- **FR-016**: `chore(release): v{VERSION}` のコミットを作成し develop に push。
- **FR-017**: リリース対象の Issue を収集し、本文先頭に現行または旧 SPEC ヘッダーを持つ Issue を自動クローズの対象から除外する。akiojin/gwt では仕様ファイルの supersedes_issues に記録した移行元も除外する。issues のみにある番号や他リポジトリの同番号にはこの追加除外を適用しない。
  - 廃止済み（裁定69） `scripts/release_issue_refs.py` で Closing Issue を収集。gwt-spec ラベル付き Issue は自動クローズ対象から除外。
- **FR-018**: `develop → main` の Release PR を作成または更新。PR 本文には Summary、Changes、Version、Closing Issues、Related Issues を含む。
- **FR-019**: Closing Issue に対してリリースバージョンと Release PR 番号を含むコメントを追記。

### CI ワークフロー

- **FR-020**: `release.yml` は main への push と develop への push で発動する。main への push では、`Cargo.toml` からバージョンを読み取り、タグを作成し GitHub Release を作成する（正式リリース）。develop への push では、FR-RC1〜FR-RC5 に従って RC のタグとプレリリースを作成する。（Issue #8213 で develop の経路を追加）（2026-12-29 追加：タグを作る段は 15 分で打ち切る。後から来たマージを長く待たせないためである。打ち切られた回の変更は、次の回の RC に入る）（2026-12-29 追加：RC では、Apple の公証の返事を待つ段も 30 分で打ち切る。その回の RC は公開しない。正式リリースは打ち切らない）
- **FR-021**: 5 プラットフォームの並列ビルドマトリックス（fail-fast: false）。
- **FR-022**: 全ビルドが成功し、公開に必要な成果物がそろった後、最後の公開工程で GitHub Release を作成する。全アセットのアップロードが完了してから公開する。再実行時に同じタグの既存ドラフトがあれば、アセットをそろえて公開する。
- **FR-023**: npm publish を実行（`@akiojin/gwt`）。（廃止済み：npm と bunx での配布は 2026-05-21 の変更（コミット c8d269c072「npm の配布経路を外す」）で製品から無くなった。配布は GitHub Releases の installer と portable archive で行う。削除せず明記して残す）
- **FR-024**: `pr-source-check.yml` が main への PR を develop からのみ許可。※転記注記 (2) 参照：FR-RS2 により versioned release PR が条件付きで追加された。

### 健全性チェック

- **FR-030**: `scripts/check-release-flow.sh` がリリースフロー構成の整合性を検証する。検証項目：release.yml に不要な sync-develop ジョブがないこと、release-guide ドキュメントが残っていないこと、README が release-guide を参照していないこと。

### Prepare Release（2026-06-10 改訂の追加要件）

- **FR-RA1**: `Prepare Release` ワークフローは `workflow_dispatch` で起動し、常に develop を checkout して操作する（起動 ref に依らず develop を対象とする）。
- **FR-RA2**: バージョン算出は `scripts/compute_release_version.py`（ユニットテスト付き）に集約する。
- **FR-RA3**: バージョン編集後の検証ゲートに失敗した場合、commit/push を行わず workflow を失敗させる。
- **FR-RA4**: `scripts/check-release-flow.sh` は `prepare-release.yml` の存在と、外部アクション非依存・main sync 非導入・`--bumped-version` 非使用・`compute_release_version.py` 使用を検証する。

### develop の保護と release commit（2026-07-19 改訂の追加要件、Issue #3268。2026-12-26 改訂）

- **FR-RA5**: `prepare-release.yml` は、release commit を develop へ直接 push する。この commit が変えるのは `Cargo.toml`、`Cargo.lock`、`CHANGELOG.md` だけとする。push の形は FR-RS1 のとおりとし、履歴を書き換える push はしない。
- **FR-RA6**: `prepare-release.yml` は、release commit を作った後、push の直前にもう一度、その土台を最新の RC が覆っていることを確かめる。覆っていなければ、何も push せずに失敗する。
- **FR-RA7**: `prepare-release.yml` は `PERSONAL_ACCESS_TOKEN` を、develop の checkout、release commit と `release/vX.Y.Z` の push、Release PR の作成と更新にだけ使う。未設定なら、version file を変更する前に失敗する。Release PR をこの token で作るのは、`GITHUB_TOKEN` で作った PR では required checks が始まらないためである。
- **FR-RA9**: 最終の main 向け Release PR は、オーナーの承認（FR-RA10）を迂回する auto-merge の対象にしない。
- **FR-RA10**: Release PR は Draft で作成する。オーナーが内容を確認して Ready にすることを、正式リリースの承認とする。Ready になった後は、他の PR と同じく必須 CI の成功で自動マージする。gwt、workflow、agent は、オーナーの承認なしに Ready にしない。中断したリリースの復旧で作る Release PR（FR-RA9 の対象）も同じとする。FR-RA9 のうち「auto-merge 対象にしない」はこの要件で置き換え、Draft の間だけ対象外とする。FR-RC6 の「main へマージする」操作は、Ready にする操作を指す。
- **FR-RA8**: 直接の push に使う credential、token の事前の確認、develop と `release/vX.Y.Z` の同時の push、Release PR の作り方は、`release_workflow_contract_test` で検証する。
- **FR-RA11**: Release PR の本文は、版の番号の commit を push する前に作る。前の正式リリースからの PR と Issue は、GitHub の一覧から100件ずつまとめて読み、一覧に無い物だけを1件ずつ読む。読めない時は数回やり直す。それでも読めない物は、本文に番号を挙げて先へ進む。公開後の通知は、1件でも読めなければ送らない。
- **FR-RA12**: 公開する正式リリースの説明は、CHANGELOG のその版の節から作り、ファイルで渡す。節が GitHub の受け取れる長さ（125,000字）に近い時は、使う人に関わる変更（Features、Bug Fixes、Performance、Security）だけをこの順に載せ、それでも長ければ、短いまとまりは全部残し、長いまとまりは新しい物から載せる。載せていない件数と、そのタグの CHANGELOG へのリンクを必ず書く。長さや節の有無を理由に、組み立てが終わった後の公開を止めない。

### worktree の必須 Git hook materialization（Issue #4339）

- **FR-HK1**: gwt リポジトリの materialization で `core.hooksPath` と必須 hook 実体を検査し、既定 `.husky/_` の欠落は既存 Husky installer で冪等に補完する。任意プロジェクトの npm hook 自動実行には一般化しない。
- **FR-HK2**: 指定ディレクトリの欠落や修復失敗を、worktree・不足ファイル・復旧方法付きで起動経路へ報告する。正常な custom hooksPath は保持し、欠落する custom path を勝手に書き換えない。
- **FR-HK3**: 次回 materialization で既存 worktree も修復する。生成先の ignore を維持し、追跡差分を増やさない。

### Frozen release PR snapshot（Issue #5177）

- **FR-RS1**: Prepare Release lands the version and CHANGELOG changes on develop and creates a fixed `release/vX.Y.Z` ref at that exact commit in one atomic push. Either both refs change or neither does, and an existing release ref is never moved to newer develop content.
- **FR-RS2**: main accepts same-repository develop PRs for compatibility and versioned release PRs whose complete source tree matches their merge base with develop. New feature content and unrelated source branches are rejected. A main base synchronization that leaves the snapshot tree unchanged is permitted.
- **FR-RS3**: release.yml continues to recognize release branch merge commits. No main-to-develop synchronization is required: source/version edits already reside on develop, and release.yml only creates tags and distribution assets.

### develop へのマージで RC リリースを出す（オーナー指示 2026-12-05、実施の前倒し 2026-12-10、Issue #8213）

2026-12-10 のオーナー決定で、実施の時期を「再設計・再構築の後」から前倒しし、現行の gwt に入れる。RC を前提にした自動更新は installer-and-update の FR-RC1〜FR-RC5 が持つ。

- **FR-RC1**: develop へのマージを契機に、RC リリースを出す。（Issue #8213）
- **FR-RC2**: RC リリースと正式リリースは、チャンネルを分ける。RC は正式リリースの最新版として扱わない。RC は GitHub のプレリリースとして公開する。GitHub は、プレリリースを最新のリリースとして返さない。（Issue #8213「正式リリースとのチャンネルの切り分け」）
- **FR-RC3**: RC リリースの版番号は、どのビルドから作られたかを 1 つに特定できる形で付ける。形は `vX.Y.Z-rc.N` とする。`X.Y.Z` は、直前の正式リリースからそのコミットまでの変更で決まる、次の正式リリースの版番号である（FR-RA2 の `bump=auto` と同じ決め方。オーナーが次の版を決めてある時は FR-RC12）。`N` は、その `X.Y.Z` の RC に 1 から順に付ける連番である。RC のタグは、その RC を作った develop のコミットに付ける。（Issue #8213「マージ／ビルド単位の採番」）
- **FR-RC4**: RC はビルド単位で出す。Release ワークフローは develop への push ごとに起動し、同じブランチでは 1 つずつ実行する。実行中のビルドは、新しい push が来ても取り消さない。待っている間に来た push は最新の 1 つにまとまり、その実行がまとめて含める。タグ作成後、公開の前に止まった実行はタグだけを残す。プレリリースが公開されていないタグは、直前の RC と数えない。次の場合は RC を出さない。(1) 直前に公開した RC（その版番号の RC がまだ無ければ直前の正式リリース）から、変更ファイルが 1 つも無いか、すべて `specs/` 配下の Markdown である。(2) Prepare Release が版番号を上げたコミットが develop にあり、その版番号の正式タグがまだ無い。（Issue #8213）
- **FR-RC11**: RC は、そのコミットで Build・Test・Lint の検査がすべて成功した後に限り公開する。検査は Release ワークフローの中で実行する（`specs/ci/pr-ci-throughput.md` FR-024）。検査に落ちた場合はタグだけが残り、FR-RC4 の「公開の前に止まった実行」と同じに扱う。正式リリースは、main 向けの Release PR が同じ検査を通っているため、繰り返さない。（Issue #5170）（2026-12-29 追加：RC の Mac の署名と公証は、この検査がすべて成功した後に始める。検査に落ちた RC は、公証の返事を待たずに終わる。公開されない RC が返事を待つ間、後のマージの RC が始まらないためである。正式リリースの順番は変えない）
- **FR-RC5**: RC の配布物は、正式リリースと同じ資産（FR-001、installer-and-update の asset 契約）を持つ。RC のバイナリは、自分の版番号として RC の版番号を返す。develop の `Cargo.toml` の版番号は正式リリースの版番号のままにし、RC の版番号はビルド用の作業コピーの中だけで当てる。Windows の MSI の版番号は数字だけなので `X.Y.Z` とし、同じ版番号の MSI による置き換え（RC から次の RC、RC から正式リリース）を許す。RC と正式リリースは、どちらも `Cargo.toml` の `[profile.release]` のとおりに、同じ設定で組み立てる。RC で試した組み立てのまま配るためである。設定の選び方と CPU の使い方の差は `docs/build-profiles.md` に記録する。（Issue #8213）
- **FR-RC6**: 正式リリースは、RC からの昇格として作る。昇格する RC は、その時点で最新の RC とする。昇格の操作は、リリースを起動する人（オーナー）が Prepare Release を実行し、作られた Release PR を main へマージすることである。Prepare Release は、次のすべてを満たす場合に限り、版番号の更新へ進む。(1) 直前の正式リリースより後の RC が 1 つ以上ある。(2) 最新の RC が公開済みで、資産を持つ。(3) 最新の RC のコミットから develop の先頭までの変更ファイルが 1 つも無いか、すべて `specs/` 配下の Markdown である。満たさない場合は、版番号のファイルを変える前に、理由を示して失敗する。版番号の更新を develop へ push する直前にも (3) を確かめ直す。（Issue #8213）
- **FR-RC7**: 正式リリースの版番号は、昇格する RC の `X.Y.Z` 以上とする。それより低い版番号（`bump` の明示で下がる場合）の Prepare Release は失敗する。RC を使っている利用者が、その正式リリースへ進めなくなるためである。（Issue #8213）
- **FR-RC8**: RC のタグは、正式リリースの境界として扱わない。直前のリリースのタグの取得、CHANGELOG の区切り、リリース後の feedback 通知の範囲は、正式リリースのタグだけを見る。RC の公開では、Issue を閉じ直す確認（#3545）と feedback への公開結果の記録を行わない。（Issue #8213）
- **FR-RC9**: インストーラーで入れた gwt と、別の実行ファイルから起動した gwt は、`HOME`（Windows では `USERPROFILE`）を分ければ同じマシンで同時に起動できる。待受ポート、`~/.gwt` 配下の保存状態、daemon の endpoint、保留中の更新は、`HOME` ごとに分かれる。更新の適用対象は、更新を取得した実行ファイルである（installer-and-update FR-RC3）。`HOME` を共有する 2 つの gwt は同時に起動できない（tray-only-browser-front-door FR-011、gwt-cli FR-099）。（Issue #8213 AC-7）
- **FR-RC10**: `HOME` を分けても分離できない箇所は、次のとおりとし、対処を併せて定める。(1) 同じ checkout を両方で開いた場合の、checkout の中にある `.gwt/work` と、管理対象の hook ファイル。対処：計測用の gwt には、計測専用の checkout か fixture を開かせる。(2) 設定で番号を固定する待受（OAuth の受け口）。対処：2 つ目の gwt は警告を記録して起動を続ける。その待受を使う操作は、先に起動した側で行う。（Issue #8213 AC-7）
- **FR-RC12**（2027-01-01）: オーナーが次の正式リリースの版番号を決めた時は、`.github/next-release-version` に `X.Y.Z` を1行で書く。RC は最初の1つからその版番号で出し（`v10.0.0-rc.1` から）、`bump=auto` の Prepare Release も同じ版番号にする。変更から決まる版番号の方が大きい時は、そちらを使う。その版が出た後は効かない。コミットの目印（`type!:`、`BREAKING CHANGE:`）がメジャーを上げない定め（Issue #4373）は変えない。このファイルを変えるのは、オーナーが版番号を決めた時だけとする。書き方が正しくない時は、RC も正式リリースの準備も、理由を示して止まる。

FR-020 との関係：`release.yml` は main への push に加えて develop への push でも発動する。main への push では従来どおり正式リリースを作り、develop への push では RC を作る（FR-020 を書き換えた）。Prepare Release と Release PR の流れ（FR-RA1〜FR-RS3）は残し、FR-RC6 の確認を先頭に足す。pr-source-check は変えない。

未整理の点（本変更では決めていない）：(1) 古い RC のプレリリースとタグを消す時期。(2) （v14 で決定：シンボルの保管の手順は FR-I04-2・FR-I04-3）。(3) RC のビルドの全体をやり直した場合、同じコミットに次の連番は付かず、資産の無いドラフトが残る。この残りの片付け。(4) develop へのマージが続いている間は FR-RC6 (3) が成り立ちにくい。特定の RC を指定して昇格する方式（RC のコミットからリリース用のブランチを作る）は、Prepare Release と pr-source-check の組み替えを要するため、本変更では採らなかった。

### 2026-12-10 のオーナー裁定 I04（シンボルの保管）

- **FR-I04-1**: デバッグ用のシンボルは、リリースごとに保管し、配布物には入れない。（オーナー裁定 2026-12-10、I04。保管したシンボルの使い方は developer-mode FR-018 が持つ）
- **FR-I04-2**: `release.yml` は、RC と正式リリースのどちらでも、署名と梱包の前に、シンボルをバイナリから取り出す（`scripts/release_symbols.py`）。取り出すものは、macOS が dSYM、Linux が `.debug`、Windows が PDB である。バイナリとシンボルの ID（Mach-O UUID、GNU build ID、PDB の GUID）が一致することを確かめ、版と ID の対応を `index.json` に書く。取り出せないとき、一致しないときは、組み立てを失敗させる。シンボルは関数の名前を持つ。Windows だけは、行番号の情報が無いと PDB に gwt の関数の名前が残らないので、行番号も持つ。ほかで行番号を持たないのは、組み立てが長くなり、正式リリースの最適化（fat LTO）では runner のメモリをほぼ使い切るためである（`docs/build-profiles.md`）。
- **FR-I04-3**: 取り出したシンボルは、その Release の実行の成果物 `symbols-<platform>` として保管する。期間は、正式リリースが 90 日（公開リポジトリで Actions の成果物を保管できる上限）、RC が 14 日とする。RC は次の RC で数時間のうちに置き換わり、1 回分が数百 MB あるためである。GitHub Release の資産には加えない。取り出し方と読み方は `docs/release-symbols.md` に置く。

## 受け入れ基準

- **AC-001**: GitHub Release が 5 プラットフォームのダウンロード可能なバイナリを生成する。（検証方法：リリース確認。原典 SC-001）
- **AC-002**: `bunx @akiojin/gwt` が macOS、Linux で gwt を正常にダウンロードして起動する。（検証方法：実機検証。原典 SC-002）（廃止済み：npm と bunx での配布は 2026-05-21 の変更（コミット c8d269c072「npm の配布経路を外す」）で製品から無くなった。配布は GitHub Releases の installer と portable archive で行う。削除せず明記して残す）
- **AC-003**: `/release` コマンドが develop でバージョン更新・CHANGELOG 生成・Release PR 作成を完了する。（検証方法：実機検証。原典 SC-003）
- **AC-004**: Release PR の main マージ後、CI がタグ・GitHub Release・バイナリ・npm publish を自動実行する。（検証方法：CI 確認。原典 SC-004）（廃止済み：この行のうち、npm・bunx・`package.json` に関わる部分。npm の配布は 2026-05-21 に製品から無くなった。ほかの部分は有効）
- **AC-005**: `scripts/check-release-flow.sh` が全チェックをパスする。（検証方法：スクリプト実行。原典 SC-005）
- **AC-006**: develop 以外の worktree からワークフロー起動だけで develop→main Release PR が作成される。（検証方法：ワークフロー実行。原典 SC-RA1）
- **AC-007**: フォーマット不一致時に検証ゲートが workflow を失敗させ、壊れた bump コミットを作らない。（検証方法：ワークフロー実行。原典 SC-RA2）
- **AC-008**: develop の pull request 必須・strict required checks の設定を変えずに、Prepare Release が release commit を develop へ直接 push し、同じ commit を固定した `release/vX.Y.Z` から main 向けの Release PR を作成する。（検証方法：`release_workflow_contract_test` の `prepare_release_pushes_to_protected_develop_with_bypass_credentials` と `release_pr_freezes_the_pushed_develop_version`、ワークフロー実行。原典 SC-RA3）
- **AC-009**: 空の `.husky/_` を持つ worktree の materialization 後に必須 hook が揃い、再実行が冪等である。（検証方法：テスト実行。原典 AC-HK1、原典ではチェック済み）
- **AC-010**: 欠落検出・修復失敗診断と、他プロジェクトおよび正常 custom path を変更しないことを回帰テストで確認する。（検証方法：テスト実行。原典 AC-HK2、原典ではチェック済み）
- **AC-011**: Issue #4339 AC-6 の tests／clippy と関連検証が成功する。（検証方法：テスト実行。原典 AC-HK3、原典では未チェック）
- **AC-012**: Issue #5177 AC-1 fixed release head is proven.（検証方法：テスト実行。原典 AC-RS1、原典ではチェック済み）
- **AC-013**: Issue #5177 AC-2 source gate and release trigger are proven.（検証方法：テスト実行。原典 AC-RS2、原典ではチェック済み）
- **AC-014**: Issue #5177 AC-3 requires no reverse synchronization because all version/source edits land on develop first.（検証方法：確認。原典 AC-RS3、原典ではチェック済み）
- **AC-015**: Issue #5177 AC-4 workflow tests and actual release evidence are recorded.（検証方法：証跡確認。原典 AC-RS4、原典では未チェック）
- **AC-016**: 配布物を変える PR が develop へマージされると、そのマージを含む RC のタグとプレリリースが自動で作られる。実行中のビルドの後ろで待つ間に別のマージが来た場合は、両方を含む RC が公開される。タグだけを残して止まった実行の変更は、次の push が `specs/` だけの変更でも、その push の RC に含まれる。（検証方法：ワークフローの実行結果の確認と、`release_workflow_contract_test` の `develop_pushes_publish_a_prerelease_candidate`）（Issue #8213、FR-RC1・FR-RC4）
- **AC-017**: RC リリースが、正式リリースの最新版として取得されない。正式のチャンネルを向く利用者には、RC が更新の候補として出ない。（検証方法：RC を出した後の、正式チャンネルでの更新確認の結果）（Issue #8213）
- **AC-018**: RC リリースの版番号から、元になったビルドのコミットを 1 つに特定できる。（検証方法：RC のタグが指すコミットとの突き合わせと、`scripts/test_release_candidate.py` の採番のテスト）（Issue #8213、FR-RC3）
- **AC-019**: release workflow contract tests plus real Git fixture tests pass. One real versioned-head release merges while develop receives further merges, with unchanged release head and successful publication.（検証方法：テスト実行と実リリースの証跡確認。原典 Issue #5177 追補の Success criteria、元は ID なし、転記時に付番）
- **AC-020**: 最新の RC が公開されていない場合と、最新の RC より後に配布物を変えるマージが develop にある場合、Prepare Release は版番号のファイルを変える前に失敗する。最新の RC が develop を覆っている場合は、その RC の名前を Release PR の本文に記して進む。（検証方法：`scripts/test_release_candidate.py` の昇格のテストと、`release_workflow_contract_test` の `prepare_release_promotes_a_published_candidate_that_covers_develop`。実走はオーナーの確認）（Issue #8213、FR-RC6・FR-RC7）
- **AC-021**: `HOME` を分けた 2 つの gwt（インストール済みに見立てた実行ファイルと、checkout の実行ファイル）を同時に起動すると、待受ポートが重ならず、一方の起動・更新の適用・終了の後も、他方のプロセス、ブラウザとの接続、`~/.gwt` 配下の保存ファイル、実行ファイルが変わらない。`HOME` を共有した 2 つ目の起動は、起動済みである旨を表示して終了する。（検証方法：2 つの実行ファイルを別々の `HOME` で起動し、待受の一覧、保存ファイルのハッシュ、実行ファイルの inode、更新ログを前後で比べる。2026-12-10 の実施結果は Issue #8213 に記録）（Issue #8213 AC-7、FR-RC9）
- **AC-022**: Prepare Release と、中断したリリースの復旧が作る Release PR は Draft であり、オーナーが Ready にするまで、必須 CI がすべて成功してもマージされず、正式リリースは公開されない。（検証方法：`release_workflow_contract_test` と `release_status` のテスト）（FR-RA10）
- **AC-024**: PR が950件ある範囲でも、GitHub への問い合わせは40回より少ない。1件が続けて読めない時も本文ができ、その番号が「Not read」に出る。本文を作る段は、push の段より前にある。（検証方法：自動テスト）（FR-RA11）
- **AC-025**: 1万件の変更がある節でも、説明は GitHub の受け取れる長さに収まり、載せていない件数と全部の一覧へのリンクがある。短い節はそのまま載る。公開の段は、説明を命令の引数で渡さない。（検証方法：`scripts/test_release_notes.py` と `release_workflow_contract_test` の `a_long_changelog_does_not_stop_the_release_at_its_last_step`）（FR-RA12）
- **AC-023**: Build・Test・Lint のどれかの検査が失敗した develop の push では、RC が公開されない。（検証方法：`ci_concurrency_contract_test` の `a_release_candidate_waits_for_the_checks_pull_requests_skip`）（FR-RC11）
- **AC-026**: Build・Test・Lint のどれかの検査が失敗した RC では、Mac の署名と公証の段が始まらない。正式リリースでは、その段がこれまでどおり組み立ての後に始まる。（検証方法：`release_workflow_contract_test` の `a_failed_candidate_is_not_sent_to_apple`）（FR-RC11）
- **AC-027**: `.github/next-release-version` に `10.0.0` がある時、v9.188.0 の後の最初の RC は `v10.0.0-rc.1`、次は `v10.0.0-rc.2` になり、`bump=auto` の正式リリースは 10.0.0 になる。v10.0.0 が出た後は、変更から決まる版番号に戻る。（検証方法：`scripts/test_release_candidate.py` と `scripts/test_compute_release_version.py`）（FR-RC12）
- **AC-I04-1**: リリースの成果物にシンボルが含まれず、そのリリースのシンボルが保管場所から取り出せる。（検証方法：配布物の中身と保管場所の確認）（FR-I04-1）

## 非機能要件

- **NF-001**: postinstall／on-demand を介したバイナリダウンロードは典型的な接続環境で 60 秒以内に完了する。（測定条件：ダウンロード時間計測。原典 NFR-001）（廃止済み：この行のうち、npm・bunx・`package.json` に関わる部分。npm の配布は 2026-05-21 に製品から無くなった。ほかの部分は有効）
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
- v4 r1（2026-12-10、#8213）：意味変更。2026-12-10 のオーナー決定（RC フローの実施の前倒し）を受けて、RC の定めを確定した。FR-RC2・FR-RC3 を具体の形（GitHub のプレリリース、`vX.Y.Z-rc.N`）へ書き換え、FR-RC4〜FR-RC10 と AC-020・AC-021 を追加し、FR-020 に develop の経路を足し、AC-016・AC-018 をビルド単位の定めに合わせた。昇格は「最新の RC が develop を覆うときだけ Prepare Release が進む」方式とし、特定の RC を指定する方式は採らなかった（未整理の点に記録）。決定の原文（DECISIONS.md）は本リポジトリから参照できず、Issue #8213 が引く文面までを確かめた。
- v5 r1（2026-12-13、#8213）：FR-022・FR-RC4・AC-016 に、#8542 で配信した実行取り消しと公開工程の動作を反映した。
- v7 r1（2026-12-24、#1932）：意味変更。Release PR を Draft で作り、オーナーが Ready にすることを正式リリースの承認とする規則を FR-RA10・AC-022 に追加した。自動マージが Ready の PR すべてを対象にする現行の運用では、Release PR も承認なしにマージされるため。
- v8 r1（2026-12-24、#8213）：意味変更。FR-RC4 と AC-016 を、実行中の RC のビルドを取り消さない定めと、公開されていないタグを直前の RC と数えない定めに変えた。約 1 時間のビルドがマージのたびに取り消され、RC も昇格の対象も作られない時間が続いたためである。
- v9 r1（2026-12-24、#5170）：意味変更。RC の公開に、Build と Test の検査の成功を条件として加えた（FR-RC11・AC-023）。develop 向け PR から Mac と Windows のテストを外すのに合わせ、壊れた RC が自動更新で配られないようにするためである。
- v10 r1（2026-12-25、#8149）：npm・bunx での配布に関わる部分（US-1、FR-002・FR-004・FR-015・FR-023、AC-002・AC-004、NF-001）に「廃止済み」と明記した。Prepare Release の実装が develop へ直接 push していて FR-RA5〜FR-RA8 と食い違うことを、各行に記録した（どちらへ合わせるかは未決）。文面は変えていない。
- v11 r1（2026-12-25、#5177）：意味変更。FR-RS1 を、develop への反映と `release/vX.Y.Z` の作成を 1 つの push で行う定めに変えた。間で失敗すると、版だけが develop に残り、やり直しも次の RC も止まるためである。
- v12 r1（2026-12-25、#8149）：意味変更。FR-005 を、コミットの書式を手元の commit-msg hook で強制し、CI では落とさない定めに変えた。`lint.yml` の検査は以前から失敗を無視する設定で、「CI で強制」は実装と合っていなかった。オーナーは develop の時点での書式の検査を不要とした（2026-12-24、`specs/ci/pr-ci-throughput.md` FR-023）。
- v13 r1（2026-12-25、#8213）：意味変更。FR-RC5 に、RC の仕上げの最適化を正式リリースより軽くしてよいこと、正式リリースは `[profile.release]` のとおりに組み立てることを加えた。Mac の RC の組み立てが約 57 分から約 24 分になり、CPU の使い方の差は小さい。
- v14 r1（2026-12-25、#8213）：FR-I04-1 の保管の手順を FR-I04-2・FR-I04-3 として足し、未整理の点の (2) を閉じた。保管の場所を Actions の成果物にしたのは、追加の権限も費用も要らず、利用者のダウンロードに混ざらないためである。
- v15 r1（2026-12-26、#3428）：意味変更。US-2 追補、FR-RA5〜FR-RA9、AC-008 を、release commit を develop へ直接 push する今の実装に合わせた。2026-07-19 の改訂は PR で運ぶ定めだったが、実装は #3428 から直接 push しており、v10 で食い違いを記録していた。オーナーが 2026-12-26 に直接 push を続けると決めた。workflow と保護の設定は変えていない。
- v16 r1（2026-12-26、#8149）：意味追加。Release PR の本文を push の前に作り、GitHub への問い合わせをまとめる定め（FR-RA11、AC-024）を加えた。前の正式リリースからの PR が約千件に増え、1件ずつ読むと1時間の上限に届くためである。
- v17 r1（2026-12-29）：意味追加。タグを作る段に 15 分の上限を付けた（FR-020）。取得の返事を 58 分待った回があり、その間、後のマージの RC が作られなかったためである。
- v18 r1（2026-12-29）：意味追加。RC の公証の段に 30 分の上限を付けた（FR-020）。返事を 1 時間以上待った回があり、その間、後のマージの RC が作られなかったためである。
- v19 r1（2026-12-29）：意味追加。正式リリースの説明を GitHub の受け取れる長さに収める定め（FR-RA12、AC-025）を加えた。前の正式リリースからの変更が約3千件に増え、丸ごと渡すと、組み立てと公証が終わった後の公開の段で断られるためである。
- v20 r1（2026-12-29）：意味追加。RC の Mac の署名と公証を、検査の成功の後に始める定め（FR-RC11、AC-026）を加えた。検査に落ちた RC が公証の返事を約5時間待ち、その間、後のマージの RC が作られなかったためである。
- v21 r1（2026-12-30）：意味変更。FR-RC5 を、RC と正式リリースを同じ設定で組み立てる定めに変えた。v9.187.0 の正式リリースで、RC と違う重い設定の Windows の組み立てが、記憶の不足で落ちたためである。RC では気付けなかった。
- v22 r1（2026-12-30）：意味変更。RC の公開と、Mac の署名と公証の始まりの条件に、Lint の検査の成功を加えた（FR-RC11、AC-023、AC-026）。失敗しても何も止めない検査を流さない定め（`specs/ci/pr-ci-throughput.md` FR-030）に合わせた。
- v23 r1（2027-01-01）：意味追加。オーナーが決めた次の版番号を、RC の最初の1つから使う定め（FR-RC12、AC-027）を加えた。次の版を v10.0.0 にすると決まったが、版番号は変更から自動で決まり、メジャーは正式リリースの準備の時にしか選べず、RC が v9.189.0-rc.1 になるためである。
