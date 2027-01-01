---
id: workspace-initialization
title: ワークスペース初期化 — Clone ウィザード・リポジトリ検出・Bare 自動修復・Normal→Bare 移行・main 保護
area: workspace
version: 11
revision: 1
status: current
depends_on: []
issues:
- 1934
supersedes_issues:
- 1934
- 1928
---

# ワークスペース初期化 — Clone ウィザード・リポジトリ検出・Bare 自動修復・Normal→Bare 移行・main 保護

> 転記注記：出典は Issue #1934 のコメントに格納された SPEC 本体（issuecomment-4240520373）。本仕様は #1928（SPEC-10）の CORE-TUI 部分（workspace initialization）を分割したもの（Index lifecycle（Phase 8）は別 SEARCH SPEC へ）。US-6（Normal→Bare 移行）は SPEC-1787 で削除されたマイグレーション機能を現 GUI アーキテクチャ（wry + tao + WebView）で再導入するもの。原典には 2026-05-06（Workspace Home migration compatibility）・2026-05-13（Mandatory Migration／GitHub Repository Project Creation Revival）・2026-05-15（Branchless Clone Project）・2026-05-20（Open Project Auto-Select Retraction）の Update が含まれ、後段の Update が前段の一部を改訂・廃止している。改訂関係は各所に注記し、内容は原文どおり転記した。原典の SC-001〜SC-037 は AC-001〜AC-037 へ、NFR-001〜NFR-008 は NF-001〜NF-008 へ対応づけた。FR-001〜FR-054 は原典の ID を保持した（FR-004 は改訂、FR-006・FR-018 は廃止、US-6 シナリオ 7 と AC-018 の旧挙動は FR-035 で恒久廃止）。

## 目的と対象範囲

gwt は次の 4 つの起動シナリオを扱う必要がある。

1. **リポジトリなし** — 空ディレクトリまたは非リポジトリディレクトリで起動された場合 → クローンへとユーザーを誘導する
2. **既存リポジトリ（Bare + Worktree）** — gwt が想定する正規レイアウト → 通常のワークスペースに入る
3. **不完全な Bare リポジトリ** — bare リポジトリは存在するが develop worktree が欠落している場合 → develop worktree を自動作成して正常起動する ※2026-05-20 Update でこの前提は改訂された（US-4 廃止、後述）
4. **既存 Normal Git リポジトリ** — `<dir>/.git/` 直下にプロジェクトファイルがある通常レイアウト → ユーザー承諾を経て Nested Bare+Worktree レイアウトへ自動マイグレーションする

gwt の正規レイアウトは **Nested Bare + Worktree 構成**である（`<workspace>/<repo>.git/` + `<workspace>/<branch>/`）。Clone Wizard は Bare Shallow Clone を実行し、develop worktree を自動的にセットアップする（※2026-05-15／05-20 Update で改訂：Clone Project は local worktree を作成しない）。既存の Normal Git リポジトリは、起動時に検出され、ユーザーが承諾した場合に同じレイアウトへ移行する。これにより、Workbench 配下のすべての gwt 管理対象プロジェクトが同一構造で揃う。

## 対象外

原典に明示の対象外はない（Index lifecycle は別 SEARCH SPEC の範囲）。

## 用語

- **Nested Bare + Worktree 構成**：`<workspace>/<repo-name>.git/`（bare リポジトリ）と `<workspace>/<branch>/`（worktree 群）が同一の親ディレクトリに共存する gwt の正規レイアウト。
- **Workspace Home**：移行済みリポジトリのコンテナそのもの。Project の可視エントリポイントであり、default worktree の存在を前提としない（2026-05-06 Update）。
- **migration_pending**：Normal Git のまま未マイグレーションであることを示すタブの状態。true の間、Start Work 等のエントリポイントはブロックされる（FR-034）。

## 振る舞い

### US-1: 初回ワークスペースセットアップ（P0）

（読み替え、2026-12-26 に明記：旧い端末画面の要件である。今は、ブラウザーの「Open a project」の画面で開く。後継は specs/core/project-per-browser-tab.md と本仕様の FR-055 以降。削除せず明記して残す）

Git リポジトリのないディレクトリで gwt を起動する開発者として、すぐに作業を開始できるよう、リポジトリのクローンへとガイドされたい。

1. gwt が空ディレクトリで起動された場合、Initialization 画面（フルスクリーン・モーダルで他のナビゲーションをブロックする）が表示される。
2. Initialization 画面が表示されている状態でユーザーがリポジトリ URL を入力し Enter を押すと、Bare Shallow Clone（`git clone --bare --depth=1`）が実行され、続いて develop worktree が自動作成される。※2026-05-20 Update で FR-004 が改訂され、worktree の自動作成は廃止された。
3. クローンが正常に完了した場合、ワークスペースがその場で再読み込みされ（再起動なし）、Management レイヤーが表示される。
4. クローンに失敗した場合、エラーが表示された後、ユーザーは再試行のために URL 入力に戻される。
5. Initialization 画面が表示されている状態でユーザーが Esc を押すと、gwt は終了する。
6. 非空かつ非リポジトリのディレクトリで gwt が起動された場合、同じ Initialization 画面が表示される。

### US-2: Bare Clone + Worktree セットアップ（P0）

開発者として、worktree がワークスペース内に整理されるよう、gwt が Bare Clone + Worktree 構成でリポジトリをセットアップしてほしい。

1. Clone Wizard が呼び出され、ユーザーが URL を提供した場合、Bare Shallow Clone が実行され、bare ディレクトリはリポジトリ名ベースで命名される（例：URL `https://github.com/user/gwt.git` → `gwt.git`）。
2. クローン対象に `develop` ブランチが存在する場合、クローン完了時に `develop` worktree が自動作成される。※2026-05-20 Update で改訂：「クローン完了時は bare repo のみが作成される。worktree 生成は Start Work から user 操作で行う」へ。
3. クローン対象に `develop` が存在しない場合、デフォルトブランチで `develop` worktree が作成される。※同上改訂の対象。
4. クローン完了後のディレクトリ構成は `workspace/<repo-name>.git/`（bare リポジトリ）と `workspace/develop/`（develop worktree）。

### US-3: 既存リポジトリの検出（P0）

（読み替え、2026-12-26 に明記：旧い端末画面の要件である。今は、ブラウザーの「Open a project」の画面で開く。後継は specs/core/project-per-browser-tab.md と本仕様の FR-055 以降。削除せず明記して残す）

開発者として、gwt が既存の Bare + Worktree リポジトリを検出して直接ワークスペースに入ってほしい。

1. Bare + Worktree レイアウト内で gwt が起動された場合、起動時にリポジトリのルートを検出し、Branches タブを開いた Management レイヤーへ入る。
2. Worktree 内で gwt が起動された場合、起動時にメインリポジトリのルートを解決する。
3. 共有 project-index ランタイムが欠落・破損している場合、gwt が既存リポジトリへ入ったときに、検索機能が使用される前に `~/.gwt/runtime/chroma_index_runner.py` と管理対象の Python venv を修復する。

### US-4: Bare リポジトリの develop worktree 自動修復（P1）※2026-05-20 Update で廃止（deprecated）

bare リポジトリは存在するが develop worktree が欠落している場合の開発者として、gwt が自動的に develop worktree を作成して正常起動してほしい。※廃止後は `Bare { develop_worktree: None}` を通常の運用状態として扱い、Workspace Overview の empty state へ誘導する。

1. bare リポジトリで gwt が起動され、develop worktree が存在しない場合、gwt は `develop` ブランチの worktree を自動作成する。
2. `develop` ブランチが存在しない場合、デフォルトブランチで worktree を作成する。
3. 自動修復が成功した場合、作成された develop worktree で正常起動する。
4. 自動修復が失敗した場合、エラーメッセージと手動修復の手順を表示する。

### US-5: main ブランチのコミット保護（P1）

プロジェクトメンテナとして、main が誤った直接コミットから保護されてほしい。

1. gwt が新しいリポジトリをクローンした場合、クローン完了時に main でのコミットをブロックする pre-commit hook が自動でインストールされる。
2. hook がインストールされている状態で、いずれかのプロセスが main で `git commit` を試みた場合、明確なエラーとともにコミットが拒否される。

### US-6: 既存 Normal Git の Bare+Worktree 自動マイグレーション（P0）

既存の Normal Git ディレクトリ（`<dir>/.git/`）で gwt を起動した開発者として、Workbench 内の他プロジェクトと同じ Nested Bare+Worktree レイアウトに自動移行されてほしい。データ損失リスクを承諾するため、起動時に確認モーダルで明示的な合意を求める。

1. Normal Git ディレクトリで gwt を起動し、リポジトリ種別が `Normal` と検出されると、フルスクリーンの Migration 確認モーダルが表示され、`Migrate`／`Skip`／`Quit` の 3 択を提示する。※2026-05-13 Update で `Skip`／`Quit` は廃止され Accept のみとなった（US-7（2026-05-13）、FR-032）。
2. ユーザーが `Migrate` を選択しマイグレーションが正常完了すると、同じ親ディレクトリに `<repo-name>.git/`（bare）、`<current-branch>/`（worktree）、`.gwt/project.toml` が作成され、元の `.git/` と直下のプロジェクトファイルは worktree 配下へ移動済み。
3. 対象が dirty（uncommitted 変更あり）の場合、ファイルを一時退避領域へ移し、`git worktree add --no-checkout` で空の worktree を作り、退避ファイルを復元、`git reset` でインデックスを再構築する。完了後、Working Tree の状態は移行前と同等。
4. 既存 worktree（複数）を含む Normal リポジトリの場合、`git worktree list --porcelain` で全 worktree を列挙し、すべて新レイアウト（`<workspace>/<branch>/`）に移行する。
5. locked worktree が存在する場合、検証段階で中止し、ロック解除手順とロック対象の一覧を表示する。
6. マイグレーションが任意のフェーズで失敗した場合、ロールバックが起動し、`.gwt-migration-backup/` から完全復元され、元の Normal Git レイアウトに戻る。
7. ユーザーが `Skip` を選択すると Normal Git のままで起動し、次回起動時に再度確認モーダルが表示される。※FR-035 により恒久廃止。
8. ユーザーが `Quit` を選択すると gwt が終了する。リポジトリは未変更。※2026-05-13 Update 後は、Cancel 相当の唯一の経路は OS の app close 操作である。
9. マイグレーション成功後、アプリ状態が再読み込みされると、`Model::reset(<branch_worktree_path>)` で再起動なしに Management レイヤーへ遷移する。

### US-7: Mandatory Migration on Open Project（P0、2026-05-13 Update）

開発者として、Normal Git ディレクトリを Open Project した時点で `Migrate` 以外の選択肢を取れず、必ず gwt の正規レイアウトに整列してほしい。背景：US-6 シナリオ 7 と AC-018 は当初「`Skip` → Normal Git のまま起動、次回再表示」を許可していたが、実運用では `migration_pending = true` のタブが残ったまま Start Work／Launch Wizard／Materialize に進めるため、SPEC-2359（Workspace／Start Work）経路で不可解なエラー（`Git error: fatal: invalid reference: origin/work/...`）で死ぬ。原因は (1) Normal Git layout のまま bare 化マイグレーションが未完了であり、(2) `.git/config` の単一ブランチ fetch refspec のせいで新規ブランチが remote-tracking ref に反映できないことの二重である。方針：マイグレーション確認モーダルから `Skip` を恒久的に廃止し Accept のみ提供する。マイグレーション executor に `remote.origin.fetch` の正規化と再 fetch を組み込む。Start Work／Launch Wizard／Materialize／Agent Prepare に `migration_pending` pre-check を追加する。

1. Normal Git レイアウトを Open Project し、リポジトリ種別検出が `Normal` を返すと、Accept 専用のマイグレーション確認モーダルが表示される。Cancel／Skip／Decline／Quit ボタンは UI 上に存在しない。
2. マイグレーション確認モーダルが表示されている状態でユーザーが Accept ボタンを押すと、`MigrationStart` イベントが発行され、マイグレーションが実行されて完了後 Workspace Home が表示される。
3. マイグレーション確認モーダルが表示されている状態でユーザーがアプリ window を OS の close／Cmd+Q 等で閉じると、Open Project は中断され、リポジトリは未変更、タブは生成されない（=Cancel 相当の唯一の経路）。
4. 単一ブランチ fetch refspec を持つ Normal Git でマイグレーションが実行されると、`remote.origin.fetch` が `+refs/heads/*:refs/remotes/origin/*` に正規化され、続く `git fetch origin --prune` で全ブランチの remote-tracking ref が同期される。
5. 過去セッションで `Skip` を選んで `migration_pending = true` の状態で残ったタブについて、同じプロジェクトを Open すると、タブを再利用しつつ Accept 必須のマイグレーション確認モーダルが再表示される。
6. `migration_pending = true` の状態でタブが残っている場合、ユーザーが Start Work／Launch Wizard／Materialize／Agent Prepare を試みると、`MigrationRequired` エラーで block され、操作は実行されない。エラー文言には「マイグレーションを完了してください」と該当タブ ID／repo path を含める。

新規エッジケース（US-7）：マイグレーション中の強制終了で `.gwt-migration-backup/` が残っているタブは、再 Open 時は既存 US-6 仕様の Recovery モーダル（Resume/Restore/Discard）を優先表示し、その後 Accept 必須マイグレーション確認モーダルへ遷移する。ユーザーが意図的にカスタム refspec を `.git/config` に書いている場合は、マイグレーション前モーダル本文に diff（旧 → `*:*` への正規化）を表示し、Accept で正規化、close（window 閉じ）で Open Project 中止。既に bare layout に移行済みのリポジトリで fetch refspec が単一ブランチのまま残っている場合は、bare 化フェーズは skip するが refspec 正規化は実行する（idempotent な phase 分離）。

### US-8: Create Project from GitHub Repository（P0、2026-05-13 Update）

開発者として、gwt の Project Picker から GitHub repository を選び、新しい gwt project をその場で作成したい。背景：旧 `gwt-tui` には Initialization 画面から repository URL を入力して project を clone する導線があったが、2026-04-15 の desktop promotion で `crates/gwt-tui` が retired され、現行 WebView 版へその clone 導線が移植されなかった。本 Update は、旧 Initialization clone wizard の能力を WebView の Project Picker に復活させる。既存の local folder Open Project と Normal Git migration は維持しつつ、GitHub URL 入力と GitHub repository search の 2 経路から Nested Bare + Worktree layout を直接作成する。

1. active project がない、または Project Picker を開いている状態でユーザーが `Clone from GitHub...` を選ぶと、Clone Project modal が表示され、`URL` と `Search` の 2 mode を切り替えられる。
2. URL mode でユーザーが GitHub HTTPS/SSH URL と保存先親フォルダを指定して clone を開始すると、gwt は `<parent>/<repo>/` を Workspace Home として作成し、`<repo>.git/` bare repository を作成するが、local `main`／`develop` worktree は作成しない。
3. Search mode でユーザーが query を入力すると、gwt は `gh search repos` で repository 候補を取得し、候補から選択した repository URL で同じ clone flow を実行する。
4. remote に `develop` branch が存在する場合、clone が完了すると bare repo は wildcard fetch refspec と `refs/remotes/origin/develop` を持ち、Project は Workspace Home として開かれる。
5. remote に `develop` branch が存在しない場合、clone が完了すると gwt は remote default branch から remote `develop` を自動作成し、local default worktree を作らず Workspace Home を開く。（2026-12-24 の決定で置き換え：develop が無い remote に、聞かずに develop を作らない。後継は FR-060〜FR-063。削除せず明記して残す）
6. clone が完了し backend が `clone_project_done` を送信すると、project tab が作成され、active tab になり、recent projects に `<parent>/<repo>/` が登録される。
7. `gh` が未導入、未認証、または search に失敗する場合、Search mode は user-facing error を表示し、URL mode は引き続き利用できる。
8. target `<parent>/<repo>/` が既に存在する場合、clone は実行されず、上書きしない error が modal に表示される。

### US-7（2026-05-20）: ローカル base branch worktree の non-auto-create / non-auto-select（P0）

開発者として、`main`／`master`／`develop` の local worktree が gwt によって自動作成・自動選択されないでほしい。workspace home の worktree topology は user が完全に制御できるべきである。

1. 新規 Clone Project が完了した workspace では、bare repo（`<repo-name>.git/`）のみが存在し、`develop/` worktree は生成されていない（AC-032 と整合）。
2. 既存 workspace に `develop/` worktree が残置されている状態で user が `git worktree remove develop` または gwt UI の Remove Worktree を実行すると、削除が成功し、その後 gwt を再起動しても `develop/` は再生成されない（FR-049 と整合）。
3. bare repo のみが存在する workspace home で gwt を起動すると、Workspace Overview が表示され、auto-repair は実行されない。

### US-8（2026-05-20）: Open Project は Workspace Overview を hub として開く（P0）

開発者として、Open Project で workspace home を選んだとき、`develop/` に強制 redirect されるのではなく Workspace Overview が表示されてほしい。Workspace Overview から作業対象 worktree を user が選ぶ。

1. `~/Workbench/<project>/`（bare + worktrees layout）を Open Project で選択すると、`develop/` を auto-select せず、workspace home を `ProjectKind::Git` として開き、Workspace Overview が表示される。
2. `~/Workbench/<project>/develop/` を Open Project で直接選択すると、直接指定された develop worktree が開かれる（直接指定は尊重）。
3. workspace home に worktree が 1 件も存在しない場合、Open Project で workspace home を選択すると、Workspace Overview の empty state を表示し、Start Work へ誘導する。

### Workspace Home migration compatibility の追加シナリオ（2026-05-06 Update）

Migration must not require users to keep a default `develop`／`main` worktree as the visible Project entry point. The migrated repository container is the Workspace Home, and the current checkout becomes the first internal workspace.

1. Given migration completes, when the Project is reopened from the repository container, then gwt treats the container as Git Workspace Home even if no `develop` worktree exists.
2. Given a migrated legacy branch does not use the internal `work/*` naming convention, when cleanup is requested, then deletion is blocked and the branch is preserved.
3. Given Workspace Home has no default worktree, when Start Work is opened, then remote default branch resolution uses `origin/HEAD` and does not require a local `develop`／`main` branch.

### エッジケース（原典の記録）

- 認証が必要な Clone URL（SSH キー、トークン）— git のエラーを明確に表示する。
- ブランチが存在しないリポジトリ — 適切に処理する。
- 中断されたクローン（Ctrl+C）— 部分的なクローンディレクトリをクリーンアップする。
- pre-commit hook が既に存在する場合 — 上書きせずに gwt-managed ブロックのみ追記する（`upsert_managed_hook_block`）。
- ネストされた git リポジトリ — 最も近い親リポジトリを使用する。
- URL からリポジトリ名を抽出できない場合 — フォールバック名（例：`repo.git`）を使用する。
- bare clone 成功後に worktree add が失敗した場合 — bare ディレクトリをクリーンアップする。
- US-6：認証付きリモート URL でフェッチ失敗 — `git clone --bare` を諦め、ローカルのみのコピーで bare 化する（`origin` 設定は保持）。
- US-6：ディスク容量不足 — 検証段階で対象ディレクトリのサイズを計測し、空き容量が 2 倍未満ならマイグレーションをブロック。
- US-6：shallow clone — `git clone --bare` で shallow 状態を維持して bare 化する。
- US-6：`.gwt-migration-backup/` が既に存在 — タイムスタンプ付きでリネームしてから新しいバックアップを作成。
- US-6：マイグレーション中に gwt プロセスが強制終了 — 次回起動時に `.gwt-migration-backup/` の存在を検出し、ユーザーに「Resume／Restore／Discard」を提示。（2026-12-26 補足：見つけ方と、選べる操作の中身は FR-065）
- US-6：stash が存在 — Bare へコピーされる refs に `refs/stash` を含めて保全し、ユーザーには「stash は移行されます」と通知。

## 機能要件

- **FR-001**: 起動時にリポジトリ種別を検出する：`Normal`、`Bare { develop_worktree: Option<PathBuf>}`、`NonRepo`。検出は対象パス、その子ディレクトリ（`*.git` bare リポジトリと worktree マーカーのため）、および親ディレクトリをスキャンする。`Normal` は `.git/` ディレクトリを持つ checkout に限定し、`.git` が `gitdir:` を含む marker file の場合は linked worktree として扱い、migration を要求しない。※FR-051 により `develop_worktree` field の削除・unit variant 化が追加された。
- **FR-002**: `ActiveLayer::Initialization` をモデルへ追加する — フルスクリーンモーダルであり Ctrl+G をブロックする。（読み替え、2026-12-26 に明記：旧い端末画面の要件である。今は、ブラウザーの「Open a project」の画面で開く。後継は specs/core/project-per-browser-tab.md と本仕様の FR-055 以降。削除せず明記して残す）
- **FR-003**: Initialization 画面：URL 入力フィールド、クローンの進捗、エラー表示。（読み替え、2026-12-26 に明記：旧い端末画面の要件である。今は、ブラウザーの「Open a project」の画面で開く。後継は specs/core/project-per-browser-tab.md と本仕様の FR-055 以降。削除せず明記して残す）
- **FR-004**: クローンは `git clone --bare --depth=1 <url> <repo-name>.git` のみを実行する。`git worktree add../develop develop` の自動実行は廃止する（FR-046〜FR-049 と整合）。`prepare_start_work_remote_develop` による remote `develop` ref の準備（FR-047）は維持する。（原典原文：クローンは `git clone --bare --depth=1 <url> <repo-name>.git` を実行し、続いて `git worktree add../develop develop` で develop worktree を作成する。`develop` ブランチが存在しない場合はデフォルトブランチで fallback する。2026-05-20 Update で上記へ改訂）（2026-12-24 補足：`prepare_start_work_remote_develop` は `prepare_start_work_base` に替わり、`develop` を作らない。FR-060）（一部置き換え、2026-12-26 に明記：履歴は全部取り込む（`--depth=1` を付けない）。削除せず明記して残す）
- **FR-005**: クローン成功後、`Model::reset(develop_worktree_path)` がすべての状態をその場で再読み込みする。（読み替え、2026-12-26 に明記：旧い端末画面の要件である。今は、ブラウザーの「Open a project」の画面で開く。後継は specs/core/project-per-browser-tab.md と本仕様の FR-055 以降。削除せず明記して残す）
- **FR-006**: bare リポジトリで develop worktree が欠落している場合、worktree を自動作成して正常起動する。自動作成に失敗した場合のみエラー画面を表示する。※2026-05-20 Update で auto-repair を廃止。
- **FR-007**: クローン後に pre-commit hook が自動インストールされ、main へのコミットのみをブロックする。Bare 構成では `<repo-name>.git/hooks/pre-commit` に配置される。
- **FR-008**: hook は既存の hooks/pre-commit の内容を保持する（`upsert_managed_hook_block` で gwt-managed ブロックのみ追記）。
- **FR-009**: ワークスペース初期化は、リポジトリで管理されているランタイム資産から `~/.gwt/runtime/chroma_index_runner.py` を作成または修復する。
- **FR-010**: ワークスペース初期化は、`~/.gwt/runtime/chroma-venv` 配下にある管理対象 project-index Python venv を作成または修復する。
- **FR-011**: 既存リポジトリ起動時にも、検索機能のロード前に同じランタイム修復経路を実行する。
- **FR-012**: ランタイムブートストラップの失敗は警告通知へと格下げされ、起動やクローン完了を中断しない。
- **FR-013**: ランタイムブートストラップは、ブートストラップ用 Python 候補を実行によって検証し、サポートされる Python 3.9+ の候補のみを管理対象検索 venv の作成に採用する。
- **FR-014**: ランタイムブートストラップは Windows ランチャー候補をパスのヒューリスティックではなく実行によって検証し、Python 3.9+ の対応ランタイムを正しく報告する候補のみを受け入れる。
- **FR-015**: ランタイムブートストラップ失敗時の警告通知には、安定した project-index 区分とユーザー向け詳細を含める。インストール案内は、本当に候補が存在しない場合のみ予約される。
- **FR-016**: ランタイムブートストラップは、固定のベイクイン一覧を超えてバージョン付き `python3.x` 実行ファイルを発見できる。これにより将来の Python マイナーバージョンも PATH に存在すれば利用可能となる。
- **FR-017**: Clone Wizard は URL からリポジトリ名を抽出して bare ディレクトリ名（`<repo-name>.git`）に使用する。SSH URL（`git@host:user/repo.git`）と HTTPS URL（`https://host/user/repo.git`）の両方を処理する。
- **FR-018**: `Bare { develop_worktree: None}` 検出時に、`git worktree add` で develop worktree を自動作成する。`develop` ブランチが remote に存在しない場合はデフォルトブランチで作成する。※2026-05-20 Update で FR-006 と同じ理由で廃止。
- **FR-019**: `Normal` 検出時に Migration 確認モーダルを表示する。`Migrate`／`Skip`／`Quit` の 3 択を提示し、Migrate が選択されたときのみ実行する。※2026-05-13 Update でモーダルは Accept のみとなった（FR-032）。補足（2026-05-20）：Normal→Bare 移行時の `<current-branch>/` worktree 生成は維持する（移行前の作業継続性のため）。ただし `develop` への置換 fallback は行わず、現行 checkout branch を worktree 化する。
- **FR-020**: マイグレーション実行前に `<dir>/.gwt-migration-backup/` にフルバックアップを作成する。バックアップは `.git/`、すべての追跡ファイル、未追跡ファイル（`.gitignore` 対象を含む）を対象とする。
- **FR-021**: バックアップ後、`origin` リモート URL が取得可能なら `git clone --bare <url> <dir>/<repo-name>.git`、不可なら `.git/` をローカルでコピーして bare 化する。
- **FR-022**: `.git/hooks/` を `<dir>/<repo-name>.git/hooks/` にコピーする。`upsert_managed_hook_block` で既存内容を保護しながら main 保護フックを再適用する（FR-007/008 と整合）。
- **FR-023**: dirty（`git status --porcelain` が非空）の worktree は `git worktree add --no-checkout` で空の worktree を作り、退避ファイルを復元し、`git reset` でインデックスを再構築する。Working Tree のファイル状態（modified/staged/untracked）は移行前と同等。
- **FR-024**: clean な worktree は通常の `git worktree add <target> <branch>` で作成する。
- **FR-025**: `.gitmodules` が存在する場合、`git submodule update --init --recursive` で submodule を再初期化する。失敗は非致命的でログ警告のみ。
- **FR-026**: 各ローカルブランチに対して `git branch --set-upstream-to origin/<branch> <branch>` で上流トラッキングを再設定する。`origin/<branch>` が無いブランチはスキップ。
- **FR-027**: 移行成功後、`<dir>/.gwt/project.toml` に `bare_repo_name`、`remote_url`、`created_at`、`migrated_from = "normal"` を書き出す。
- **FR-028**: 任意のフェーズで失敗した場合、`rollback_migration()` を起動し `.gwt-migration-backup/` から完全復元する。ロールバック手順：(a) 部分作成された worktree を削除、(b) 部分作成された bare ディレクトリを削除、(c) バックアップから `.git/` とプロジェクトファイルを復元、(d) `.gwt-migration-backup/` を削除。
- **FR-029**: 移行成功後、`Model::reset(<branch_worktree_path>)` でアプリ状態を再起動なしに再読み込みする。（読み替え、2026-12-26 に明記：旧い端末画面の要件である。今は、ブラウザーの「Open a project」の画面で開く。後継は specs/core/project-per-browser-tab.md と本仕様の FR-055 以降。削除せず明記して残す）
- **FR-030**: Bare repo containers without default worktree must open as Git Workspace Home rather than forcing migration or default worktree creation.（2026-05-06 Update）
- **FR-031**: Migration-created or legacy branch worktrees that are not `work/*` must not be deleted by Workspace cleanup.（2026-05-06 Update）
- **FR-032**: マイグレーション確認モーダル（US-6/US-7 共通）は Accept ボタンのみを提供する。Cancel／Skip／Decline／Quit を含む既存ボタンは UI とキーバインド双方で削除する。（2026-05-13 Update）（2026-12-26 一部置き換え：変えないまま続ける操作が無いことは変わらない。画面から出る操作は FR-064 で足した）
- **FR-033**: マイグレーション executor は bare 化 phase と同時に、対象リポジトリの `remote.origin.fetch` を `+refs/heads/*:refs/remotes/origin/*` に書き換える。書き換え前の値はマイグレーションバックアップに記録し、ロールバック時に復元する。正規化後に `git fetch origin --prune` を実行して remote-tracking ref を全ブランチ分同期する。（2026-05-13 Update）
- **FR-034**: Start Work／Launch Wizard／Materialize／Agent Prepare の各エントリポイントは、対象タブの `migration_pending` フラグを実行前に検査し、true の場合は `GwtError::Migration`（or 同等）で拒否する。raw な `GwtError::Git(stderr)` を user-facing にしてはいけない。（2026-05-13 Update）
- **FR-035**: US-6 受け入れシナリオ 7 と SC-018 の旧挙動（`Skip` 後の継続起動と次回再表示）は本 Update で恒久廃止する。`Skip` ボタンが存在しないため再表示メカニズムも不要。（2026-05-13 Update）
- **FR-036**: Project Picker は existing folder 用 `Open Project...` と並べて `Clone from GitHub...` action を提供する。（2026-05-13 Update）
- **FR-037**: Clone Project modal は `URL`／`Search` の mode を提供し、URL mode は GitHub HTTPS URL と SSH URL を受け付ける。（2026-05-13 Update）
- **FR-038**: Clone Project modal は保存先親フォルダを必須入力とし、backend folder picker で選択できる。gwt は `<parent>/<repo>/` を clone target Workspace Home とする。（2026-05-13 Update）
- **FR-039**: GitHub search は `gh search repos` の JSON output を使い、repository の full name／description／URL／default branch／visibility／updated timestamp を表示できる形で frontend へ返す。（2026-05-13 Update）
- **FR-040**: `gh` search が失敗しても clone URL path は degraded mode として利用可能であり、search failure は clone modal 内の error として扱う。（2026-05-13 Update）
- **FR-041**: GitHub clone は Normal shallow checkout ではなく、SPEC-1934 正規 layout の Nested Bare Workspace Home（`<repo>.git/` + `.gwt/project.toml`）を直接作成する。Clone Project は local `main`／`develop` worktree を作成してはならない。（2026-05-13 Update）
- **FR-042**: Clone Project は remote `develop` branch を必ず ensure する。remote に `develop` が無い場合は remote default branch から `develop` を自動作成し、作成に失敗した場合は clone を error として中止する。（2026-05-13 Update）（2026-12-24 の決定で置き換え：develop が無い remote に、聞かずに develop を作らない。後継は FR-060〜FR-063。削除せず明記して残す）
- **FR-043**: Clone flow は progress／done／error backend events を WebView に送信し、done 時に `open_project_path_events(<parent>/<repo>)` 相当の project activation を実行する。（2026-05-13 Update）
- **FR-044**: Clone flow は既存 target directory を上書きしない。途中失敗時は作成途中の empty/partial target を best-effort cleanup し、cleanup できない場合は手動削除可能な path を error に含める。（2026-05-13 Update）（2026-12-26 補足：作る場所と、gwt が途中で終わった時は FR-066）
- **FR-045**: README.md／README.ja.md は WebView Project Picker の `Open Project...` と `Clone from GitHub...` を正しい user-facing 導線として説明し、retired Initialization wizard wording を使わない。（2026-05-13 Update）
- **FR-046**: Clone Project 後の bare repo は `remote.origin.fetch = +refs/heads/*:refs/remotes/origin/*` を持ち、`git fetch origin --prune` で remote-tracking refs を同期しなければならない。（2026-05-15 Update）
- **FR-047**: Clone Project は remote `develop` が存在しない場合、remote default branch から remote `develop` を作成しなければならない。作成失敗時は user-facing error を返し、partial Workspace Home を cleanup する。（2026-05-15 Update）（2026-12-24 の決定で置き換え：develop が無い remote に、聞かずに develop を作らない。後継は FR-060〜FR-063。削除せず明記して残す）
- **FR-048**: Clone Project done event と AppRuntime activation は `initial_worktree_path` に依存せず、Workspace Home を active Git project として開かなければならない。（2026-05-15 Update）
- **FR-049**: 既存の local `main`／`develop` worktree は自動削除しない。cleanup は既存の明示的な cleanup 導線に任せる。（2026-05-15 Update）
- **FR-050**: `find_develop_worktree()` を削除する。bare repo 内の worktree 列挙は Workspace Overview 側で `git worktree list --porcelain` から直接取得する。（2026-05-20 Update）
- **FR-051**: `RepoType::Bare { develop_worktree: Option<PathBuf>}` の `develop_worktree` field は型から削除し、`RepoType::Bare` を unit variant 化する。これにより auto-select 経路を型レベルで排除する。（代替：field は残し常に `None` を返す。実装フェーズで判断する。）（2026-05-20 Update）
- **FR-052**: `resolve_project_target` は bare 検出時に `project_root = canonical(workspace_home)`、`kind = ProjectKind::Git` を返す。`develop_worktree: Some(_)` 分岐は撤回する。（2026-05-20 Update）
- **FR-053**: `PROTECTED_BRANCHES = ["main", "master", "develop"]` は branch ref レベルの保護として維持する。worktree レベルの保護とは分離する。worktree の作成・削除は user 自由とする。（2026-05-20 Update）
- **FR-054**: 既存の local `main`／`master`／`develop` worktree が残置されている場合、gwt はそれを削除しない（FR-049 を再確認）。auto-select もしない（FR-052）。Workspace Overview から user が選択して開ける。（2026-05-20 Update）

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

\#7007 のリポジトリ移行画面とプロジェクト追加フローの項目（131・204）を統合する。移行そのものの契約（Accept 必須モーダル、Skip 経路の廃止）は既存の US-6／US-7 と FR-032〜FR-035 が持ち、本統合は #7007 で確定した画面の形を重ねるものである。

- **FR-055**: 通常の Git チェックアウト（Bare + Worktree 配置でないリポジトリ）を開いたときに検出し、移行の確認画面を出す。確認画面には、プロジェクトルート、現在のブランチ、未コミット変更の退避とサブモジュールの再初期化の注記、バックアップが `.gwt-migration-backup/` に保持される旨を出す。操作は「移行する」のみとし、Skip／Cancel は置かない（やめるときは画面を閉じる）。ワークツリーがロック中の場合は理由を出し、「移行する」を無効にする（#7007 項目131）。理由には、ロック中のフォルダーを全部と、それぞれを解く `git worktree unlock` の命令、解いた後にこの画面を読み直すことを書く（2026-12-26 一部置き換え：操作と言葉は FR-064。ロック中の扱いは変わらない）
- **FR-056**: 移行の実行中は、フェーズ（検証／バックアップ作成／Bare リポジトリ構築／ワークツリー設定／サブモジュール復元／上流追跡の復元／片付け）と進捗を出す（#7007 項目131）
- **FR-057**: 移行の失敗時は、失敗したフェーズ・エラー内容・復旧状況（変更なし／巻き戻し完了／一部手動確認が必要）を示す。移行保留の状態は維持され、次に開いたときに再提示される（#7007 項目131）（2026-12-26 補足：保留は、gwt を始め直しても残す。元に戻せた時は控えを消し、次の移行を妨げない。FR-065）
- **FR-058**: Git 管理されていないフォルダを開くときは、その理由と始め方（そのまま開く／Git 化して開く）を案内する画面をプロジェクト追加フローに置く（#7007 項目204）（v9 で具体化、2026-12-26：「そのまま開く」と「Git 化して開く」は、「このパソコンの中だけ」と「GitHub にも置く」に置き換える。どちらも Git に入れてから開く。FR-071〜FR-073）
- **FR-059**: 閉じたプロジェクトは、プロジェクト一覧の「閉じたプロジェクト」から一覧に戻せるようにする。閉じたプロジェクトの扱いは project-tab-management と相互参照する（#7007 項目204）

### 作業を始める元のブランチ（2026-12-24 の決定）

これまでは、GitHub に `develop` が無いと、clone と作業の開始で gwt が既定のブランチから `develop` を作り、聞かずに push していた。利用者のリポジトリの形を、断りなく変えることになるので、やめる。

- **FR-060（元のブランチ）**: 作業を始める元のブランチは、remote に `develop` があれば `develop`、無ければ remote の既定のブランチとする。clone、作業の開始、使い回す作業コピーの更新、担当に渡す指示（受け入れ基準を照合する相手と、取り込み先）、届いたかの判定、届いた作業の片付けは、同じ決め方を使う。`develop` がある時の動きは変えない（v8 で一部置き換え、2026-12-26：人が選んだブランチがあれば、それを先に使う。FR-070）
- **FR-061（作らない）**: gwt は、元のブランチになる `develop` を、remote に聞かずに作らない。clone と作業の開始で remote に書き込むのは、その作業のブランチ（`work/*`）だけとする。`develop` を作るのは、利用者がそう選んだ時だけとする
- **FR-062（既定のブランチが分からない時）**: `develop` が無く、remote の既定のブランチも確かめられない時は、推測した名前で進めない。clone と作業の開始を、理由を示して止める。clone で作りかけたものは片付ける（FR-044）
- **FR-063（前に作られた develop）**: 前の gwt が作った `develop` は、そのまま元のブランチとして使う。gwt は消さない
- **FR-064（配置を変えない時の出口と、言葉）**: 配置を変える確認の画面に、「Change the layout」と「Not now」の 2 つを置く。「Not now」は、そのプロジェクトの画面を出て、プロジェクトの一覧へ戻るだけとし、フォルダーにも、配置を変える必要があるという記録にも触れない。次に開いた時に、もう一度同じ確認を出す。変えるまで、そのプロジェクトでエージェントを始めないこと（FR-032 の目的）は変わらない。画面には、何がどこへ動くか、コミットしていない変更が残ること、先に控えを取ること、失敗した時に元に戻すこと、変えるまで始まらないことを、Git の配置の名前（Bare、Worktree、Normal）を使わずに書く。ロック中で変えられない時も、「Not now」は押せる
- **FR-065（途中で止まった移行）**: 配置を変えている途中で gwt が終わった時は、次に始めた時、開いた時に見つけ、利用者のファイルを失わずに戻せるようにする。
  - 控えの中（`.gwt-migration-backup/.gwt-migration/`）に、どこまで進んだか、外にある作業フォルダーの元の場所、書き換える前の fetch の設定を書く。プロジェクトを変え始める前に書き終える
  - 控えを取っている間に止まった時は、プロジェクトは何も変わっていないので、ふつうの確認から始める。変え始めた後に止まった時は、そのことを知らせ、元に戻すまで、そのプロジェクトで何も始めない
  - 選べる操作は、「続ける」（全部を元に戻してから、もう一度初めから変える）、「元に戻す」、「そのままにする」の 3 つとする。途中の段からの再開は持たない。どの段で止まっても、控えから始め直すほうが確かなため
  - 元に戻す時は、今フォルダーにある物を消さず、`.gwt-migration-set-aside-<時刻>/` へ移してから、控えを戻す。止まった後に書いた物も失わない。戻す途中でまた止まっても、同じ操作でやり直せる
  - 「そのままにする」は、確認を取ってから、控えを `.gwt-migration-set-aside-<時刻>/` へ名前だけ変えて残す。中身は消さない
  - 名前が `.gwt-migration-` で始まるフォルダーは gwt の物とし、控えにも、移す物にも入れない
  - 前の版の控えには、この記録が無い。gwt が作った `<名前>.git` がプロジェクトに残っていれば、途中で止まったと見なす。外にある作業フォルダーの控えがあって元の場所が分からない時は、自動では戻さず、控えの場所を示す
- **FR-066（途中で止まった取り込み）**: clone は、`<parent>/.gwt-clone-<repo>-<番号>/` の中で作り、全部そろってから `<parent>/<repo>` の名前にする。途中で gwt が終わっても、作りかけが `<parent>/<repo>` に残らず、次の clone が「もうある」と断られない。残った作りかけは、同じ場所への次の clone が片付ける。片付けるのは、gwt の名前と印のファイルがあり、ほかの gwt が取り込み中でない物だけとする。前の版が残した `<parent>/<repo>` は、利用者の物と見分けられないので消さない（FR-044 の補足）
- **FR-067**: 移行が終わった時、プロジェクトを開いた時と同じ条件で PM を始める。人が開き直す必要は無い。プロジェクトが止めてある時は、始める操作をした時に始まる。
- **FR-068（取り込む元のアドレス）**: clone は、パスワードやトークンを含むアドレスを受け付けず、何も作る前に、理由と直し方（含めずに入れる。サインインは git が聞くか、保存した物を使う）を示して断る。利用者名だけのアドレスは受け付ける。gwt が動かしたコマンドの表示と記録、clone の失敗の文は、アドレスの利用者名の部分と鍵を伏せる
- **FR-070（人が選んだ元のブランチ）**: 元のブランチは、プロジェクトごとに人が選べる。選ぶ所は、初めて開く時の「Starts from」の行と、プロジェクトの設定の「Merge changes into」の行とする。選んだ物は FR-060 の決め方より先に使い、FR-060 に挙げた全部の所で同じ答えにする。選べるのは remote にあるブランチだけで、`work/*` と PM の席のブランチは並べない。自動で決まるブランチを選ぶことは、選んでいないことと同じとする。選んだブランチが remote から無くなった時は、ほかのブランチへ黙って移らず、作業の開始を、理由を示して止める。動いているタスクには、始めた時のブランチへ届けるよう伝えてあるので、タスクが動いている間は変えられない。選んだ物はこのリポジトリの Git の共通のフォルダーに 1 つだけ保存し、remote には何も書かない。配置を変えても引き継ぐ。並べないブランチは、ほかの入口から頼まれても受け付けない。選んだブランチは共有のブランチとして扱い、担当は直接送れない
- **FR-071（Git に入っていないフォルダーの置き場所）**: Git に入っていないフォルダーを選ぶと、「Also on GitHub」と「Only on this computer」のどちらかを選んでもらう。GitHub に置く時は、GitHub での名前を直せる。選んでボタンを押すまで、フォルダーにも GitHub にも何も作らない。Git に入れた後は、もう一度中を読み、ふつうの確認の画面へ進む。開くのは、その画面の「Start」を押した時とする。このパソコンの中だけの時は、PM との相談ができ、タスクには GitHub が要ることを画面で伝える。いくつものプロジェクトが入ったフォルダー（ホーム、一番上のフォルダー、2 万ファイルを超えるもの）は断り、理由を出す
- **FR-072（最初の記録）**: 最初の記録は、フォルダーの中に一時的に作り、できあがってから一度で置く。途中で失敗した時は、フォルダーを元のままにする。利用者のファイルは、動かさず、書き換えず、消さない。`.gitignore` も作らない。GitHub に置く時は、非公開のリポジトリを作り、非公開だと GitHub が答えた時だけファイルを送る。送る所で失敗した時は、もう一度押すと、続きから送る。続きから送る前にも、送り先が非公開かを GitHub に聞き直し、非公開でなければ送らない。数えた後に増えたファイルがある時は、作らずに理由を返す
- **FR-073（最初の記録に入れないもの）**: 次は最初の記録に入れず、名前と理由を、作る前に画面に出す。秘密が入っていそうなものがある時は、一覧を開いて出す。名前か中身がパスワードや鍵に見えるもの、道具が作り直せるもの、GitHub が受け取らない大きさのもの、それ自体が別の Git リポジトリのもの、読めなかったもの。後の記録にも入らないよう、このリポジトリだけの除く一覧（`.git/info/exclude`）に書く。名前と中身での見分けは確かめの助けで、全部の秘密を見つけられるとは言わない。文字のファイルは、GitHub が受け取る大きさなら全部を読む
- **FR-074（後から GitHub に置く）**: このパソコンの中だけのプロジェクトは、プロジェクトの設定の「Place」の「Put on GitHub…」から、後で GitHub に置ける。押すと、まず送る物を見せる。GitHub に渡る形（主なブランチと、そこまでの全部の記録）を一時の場所に取り出して調べ、ブランチの名前、ファイルの数、先に見てほしい物を、名前と理由で出す。先に見てほしい物は、名前か中身がパスワードや鍵に見えるもの、読めなかったもの、前の記録にあって今は消した、鍵に見える名前のもの。前の記録の中身までは読まないことと、全部の秘密を見つけられるとは言えないことを出す。コミットしていない変更と、ほかのブランチは送らないことも出す。GitHub が受け取らない物（前の記録の分も含めて 100 MB を超えるファイル、Git LFS、全体で 2 GB を超える記録、履歴の一部だけを取ってきたもの）がある時や、どのブランチにもいない時、そのブランチにまだ記録が無い時は、理由を出し、リポジトリを作らない。GitHub での名前を直して「Create and send」を押すまで、リポジトリは作らず、何も送らない。送るのは、見せた記録ちょうどとし、その後に増えた記録は送らない。利用者の Git の設定がどうでも、タグとサブモジュールの分は送らない。作り方、非公開の確かめは FR-072 と同じにする。送る所で失敗した時は、リポジトリはできたがプロジェクトはまだ届いていないことを出し、行き先の住所を出し、もう一度見せてから続きを送る。その後に利用者が住所を変えた時は、続きを勧めない。1 つのプロジェクトを同時に 2 回は送らず、送っている間はどのページにもそう出す。リポジトリがあるプロジェクトには、新しく作らない。送り終えたら、閉じて開き直すとタスクが始められることを伝える。PM とスマートフォンからはできない
- **FR-075（置いた後も同じプロジェクト）**: GitHub に置いた後も、プロジェクトの key は変えない。会話、記憶、設定、ページの住所は、前のまま続く。決まりは project-data-directory FR-034 が持つ

## 受け入れ基準

- **AC-001**: 空ディレクトリで gwt を起動すると、空の Branches ではなく Initialization 画面が表示される。（検証方法：実機検証。原典 SC-001）（廃止、2026-12-27 に明記：旧い端末画面の Initialization は無く、プロジェクトが無い時はブラウザーの「Open a project」の画面から始める。FR-002・FR-003、specs/gui/first-run-setup.md の FR-044）
- **AC-002**: Clone Wizard は Bare Shallow Clone + develop worktree 作成を実行する。（検証方法：実機検証。原典 SC-002）※FR-004 改訂後は bare clone のみが正となる。（一部置き換え、2026-12-27 に明記：取り込むのは bare のリポジトリだけで、`develop` の作業フォルダーは作らず、履歴は全部取り込む。FR-004・FR-041）
- **AC-003**: クローン後、再起動なしで Management レイヤーへ遷移する。（検証方法：実機検証。原典 SC-003）
- **AC-004**: pre-commit hook によって main での `git commit` がブロックされる。（検証方法：実機検証。原典 SC-004）
- **AC-005**: bare リポジトリで develop worktree が欠落している場合、worktree が自動作成されて正常起動する。（検証方法：実機検証。原典 SC-005）※FR-006 廃止により現行の基準ではない。
- **AC-006**: `~/.gwt/runtime/chroma_index_runner.py` を削除して gwt を再起動すると、runner が自動的に再作成される。（検証方法：実機検証。原典 SC-006）
- **AC-007**: `~/.gwt/runtime/chroma-venv` を削除または破損させて gwt を再起動すると、管理対象 venv が自動的に修復される。（検証方法：実機検証。原典 SC-007）
- **AC-008**: ランタイムブートストラップは、Python 3.9+ の動作を正しく報告する Windows Store／launcher の Python エントリポイントを受け入れる。（検証方法：実機検証。原典 SC-008）
- **AC-009**: 利用不能または古すぎる Python 候補しか存在しない場合、起動またはクローン完了は継続し、警告は「Python 未インストール」と取り違えることなくランタイムの問題を報告する。（検証方法：実機検証。原典 SC-009）
- **AC-010**: 実行可能な Python 3.9+ 候補が存在しない場合、起動またはクローン完了は継続し、警告は Python のインストール方法と `python` または `py -3` の検証方法を説明する。（検証方法：実機検証。原典 SC-010）
- **AC-011**: Clone Wizard が URL からリポジトリ名を正しく抽出し、`<repo-name>.git` ディレクトリを作成する。（検証方法：実機検証。原典 SC-011）
- **AC-012**: クローン後のディレクトリ構成が `<repo-name>.git/` + `develop/` の Bare + Worktree レイアウトになる。（検証方法：実機検証。原典 SC-012）※2026-05-15／05-20 Update 後は local worktree なしが正となる（AC-032）。（一部置き換え、2026-12-27 に明記：取り込んだ直後にあるのは `<repo-name>.git/` だけで、`develop/` の作業フォルダーは作らない。FR-004・FR-041、AC-032）
- **AC-013**: 既存 Normal Git ディレクトリで gwt を起動すると Migration 確認モーダルが表示される。（検証方法：実機検証。原典 SC-013）
- **AC-014**: `Migrate` 承諾後、対象ディレクトリが `<repo>.git/` + `<branch>/` + `.gwt/project.toml` の Nested Bare+Worktree レイアウトに変換される。（検証方法：実機検証。原典 SC-014）
- **AC-015**: dirty（uncommitted）の Normal Git をマイグレーションした場合、移行後の Working Tree の `git status` が移行前と同等である。（検証方法：実機検証。原典 SC-015）
- **AC-016**: 複数 worktree を持つ Normal Git をマイグレーションした場合、すべての worktree が新レイアウトに移行する。（検証方法：実機検証。原典 SC-016）
- **AC-017**: マイグレーション失敗時、`.gwt-migration-backup/` から完全復元され、移行前の Normal Git レイアウトに戻る。（検証方法：実機検証。原典 SC-017）
- **AC-018**: `Skip` 選択時は Normal Git のまま起動し、次回起動時に再度確認モーダルが表示される。（原典 SC-018。FR-035 により恒久廃止され、AC-023 が上位互換の現行基準）
- **AC-019**: マイグレーション成功後、`~/.gwt/projects/<repo-hash>/` のデータ（`workspace.json`、`notes.json`、`coordination/`、`logs/`）が引き続き同じ repo-hash で参照できる（origin URL ベースの hash のため、移行前後で一致）。（検証方法：実機検証。原典 SC-019）
- **AC-020**: Open Project on Normal layout で生成されるマイグレーション確認モーダルに Accept 以外のボタンが存在しないことを UI テスト／WebView スナップショットで保証する。（検証方法：テスト実行。原典 SC-020、2026-05-13 Update）（2026-12-26 置き換え：後継は AC-047）
- **AC-021**: 単一ブランチ refspec の Normal repo をマイグレーションした後、`.git/config` の `[remote "origin"]` セクションの `fetch` 行が `+refs/heads/*:refs/remotes/origin/*` に正規化されている。（検証方法：設定確認。原典 SC-021）
- **AC-022**: `migration_pending = true` タブから Start Work／Launch Wizard／Materialize／Agent Prepare を呼ぶと、いずれも `MigrationRequired` 相当のエラーが返り、`work/*` branch は作成されない。生 `fatal: invalid reference:...` がユーザーに到達しない。（検証方法：テスト実行。原典 SC-022）
- **AC-023**: 過去に `Skip` を選んだ既存タブを持つユーザーが gwt を再起動して該当プロジェクトを Open し直すと、Accept 必須モーダルが再表示される（旧 AC-018 の動作の上位互換）。（検証方法：実機検証。原典 SC-023）
- **AC-024**: 旧 `Skip` 経路がコード（UI／WebSocket handlers／state machine）と SPEC（US-6 acceptance #7、SC-018、Keybindings の `S` 行）の双方で削除されている。（検証方法：コード確認。原典 SC-024）
- **AC-025**: 初回 Project Picker に `Clone from GitHub...` が表示される。（検証方法：実機検証。原典 SC-025）
- **AC-026**: URL mode から GitHub repository を clone すると、`<parent>/<repo>/<repo>.git` と `.gwt/project.toml` が作成され、local default worktree なしで Workspace Home project tab が active になる。（検証方法：実機検証。原典 SC-026）
- **AC-027**: Search mode は `gh search repos` の JSON response を candidates として表示し、選択した candidate の URL で clone を開始できる。（検証方法：実機検証。原典 SC-027）
- **AC-028**: `develop` が存在する remote では既存 `develop` が使われ、`develop` がない remote では remote default branch から `develop` が自動作成される。どちらの場合も local default worktree は作られない。（検証方法：実機検証。原典 SC-028）（2026-12-24 の決定で、`develop` が無い remote の部分を置き換え。後継は AC-043。削除せず明記して残す）
- **AC-029**: `gh` search failure は modal error に限定され、URL clone path は利用不能にならない。（検証方法：実機検証。原典 SC-029）
- **AC-030**: 既存 target directory は上書きされず、clone error として報告される。（検証方法：実機検証。原典 SC-030）
- **AC-031**: main-only remote を Clone Project した直後、remote `develop` が作成され、local bare repo に `refs/remotes/origin/develop` が存在する。（検証方法：実機検証。原典 SC-031、2026-05-15 Update）（2026-12-24 の決定で置き換え。後継は AC-043。削除せず明記して残す）
- **AC-032**: Clone Project 後に `<parent>/<repo>/main` や `<parent>/<repo>/develop` は自動作成されない。（検証方法：実機検証。原典 SC-032）
- **AC-033**: Clone Project done 後の recent project は Workspace Home（`<parent>/<repo>/`）を指し、Project tab も Workspace Home を Git project として扱う。（検証方法：実機検証。原典 SC-033）
- **AC-034**: `~/Workbench/<project>/` を Open Project で選択した直後、表示画面は Workspace Overview であり、`~/Workbench/<project>/develop/` への redirect は発生しない（US-8（2026-05-20）シナリオ 1）。（検証方法：実機検証。原典 SC-034）
- **AC-035**: `~/Workbench/<project>/develop/` を直接 Open Project で選択した場合、`develop` worktree が開かれる（US-8（2026-05-20）シナリオ 2）。（検証方法：実機検証。原典 SC-035）
- **AC-036**: bare repo のみが存在し worktree が 0 件の workspace home を Open Project した場合、Workspace Overview の empty state が表示され、Start Work への誘導 UI が出る（US-8（2026-05-20）シナリオ 3）。（検証方法：実機検証。原典 SC-036）（一部置き換え、2026-12-27 に明記：Workspace Overview の画面は無く、開くとそのプロジェクトの PM との会話が出て、作業はタスクの一覧から始め、作業フォルダーが 1 つも無くても開けることは変わらない。specs/gui/operator-design-system.md の FR-063、specs/gui/gui-full-refresh.md の FR-009）
- **AC-037**: user が `develop/` worktree を削除した後に gwt を再起動しても、`develop/` は再生成されない（US-7（2026-05-20）シナリオ 2）。（検証方法：実機検証。原典 SC-037）

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

- **AC-038**: 通常の Git チェックアウトを開くと移行の確認画面が出て、プロジェクトルート・現在のブランチ・未コミット変更の退避とサブモジュールの再初期化の注記・バックアップの保持先（`.gwt-migration-backup/`）が表示され、操作は「移行する」だけで Skip／Cancel が無い。ワークツリーがロック中の場合は理由が表示され「移行する」が無効になる。ロック中のフォルダーと、それを解く命令が全部出る。（検証方法：実機検証、frontend unit）（#7007 項目131）（2026-12-26 一部置き換え：操作と言葉は AC-047）
- **AC-039**: 移行の実行中に、フェーズ（検証／バックアップ作成／Bare リポジトリ構築／ワークツリー設定／サブモジュール復元／上流追跡の復元／片付け）と進捗が表示される。（検証方法：実機検証）（#7007 項目131）
- **AC-040**: 移行が失敗すると、失敗したフェーズ・エラー内容・復旧状況（変更なし／巻き戻し完了／一部手動確認が必要）が示され、移行保留のまま次に開いたときに確認画面が再提示される。（検証方法：実機検証）（#7007 項目131）
- **AC-041**: Git 管理されていないフォルダを開くと、その理由と始め方（そのまま開く／Git 化して開く）を案内する画面がプロジェクト追加フローに出る。（検証方法：実機検証）（#7007 項目204）（v9 で置き換え、2026-12-26：AC-058）
- **AC-042**: 閉じたプロジェクトがプロジェクト一覧の「閉じたプロジェクト」から一覧に戻せる。（検証方法：実機検証）（#7007 項目204）

### 作業を始める元のブランチ（2026-12-24 の決定）

- **AC-043**: `develop` が無い remote を clone すると、remote に `develop` ができず、既定のブランチの追跡 ref と `refs/remotes/origin/HEAD` が手元にできる。`develop` がある remote では、`develop` が元になる。（検証方法：実際の Git を使うテスト。clone の前後で remote のブランチの一覧を比べる）（FR-060、FR-061）
- **AC-044**: `develop` が無いリポジトリで作業を始めると、`work/*` が既定のブランチの先頭から作られ、remote に増えるのは `work/*` だけである。既定のブランチの名前が `main` でなくても同じである。（検証方法：実際の Git を使うテスト）（FR-060、FR-061）
- **AC-045**: `develop` が無いリポジトリで、既定のブランチへマージされた PR が、作業が届いた記録として扱われる。`develop` があるリポジトリでは、これまでどおり `main` へのマージを届いた記録として扱わない。（検証方法：単体テスト）（FR-060）
- **AC-046**: `develop` が無く、既定のブランチも確かめられない remote では、clone が理由を示して失敗し、作りかけのフォルダーが残らない。（検証方法：実際の Git を使うテスト）（FR-062）
- **AC-047**: 配置を変える確認の画面に「Not now」と「Change the layout」だけがある。「Not now」を押すとプロジェクトの一覧へ移り、何も送られず、開き直すと同じ確認が出る。Esc では閉じない。ロック中は「Change the layout」だけが押せない。画面に Bare、Worktree、Normal Git、Migrate の言葉が無い。（検証方法：単体テストと画面の試験）（FR-064）
- **AC-048**: 配置を変えるどの段で gwt が終わっても、次に開いた時に見つかり、「元に戻す」で、コミットしていない変更、Git に入れていないファイル、外にある作業フォルダーが、始める前と同じ内容に戻る。止まった後に書いたファイルは、別のフォルダーに残る。戻した後に、もう一度変えられる。（検証方法：段ごとに止める自動テスト）（FR-065）
- **AC-049**: 移行が失敗して元に戻った後、または確認に答えないまま gwt を始め直した後も、そのプロジェクトで何も始まらず、同じ確認が出る。前の版から、配置を変えずに使っていたプロジェクトは、今までどおり始まる。（検証方法：自動テスト）（FR-057・FR-065）
- **AC-050**: 途中で止まった時の画面に、「Not now」「Leave as it is…」「Continue」「Put everything back」の 4 つがある。「Leave as it is…」は、控えの場所と、消さないことを示して、もう一度確かめるまで何も送らない。Esc では閉じない。失敗した後の画面には「Not now」と「Try again」がある。390px の幅でも、ボタンの字が切れない。（検証方法：単体テストと画面の試験）（FR-065）
- **AC-051**: 取り込みの途中で gwt が終わった跡がある場所で、同じリポジトリをもう一度取り込める。跡は消え、ほかの gwt が取り込み中の物と、印の無いフォルダーは残る。失敗した取り込みは、何も残さない。（検証方法：実際の Git を使うテスト）（FR-066）
- **AC-052**: 移行を待っている間は PM が始まらず、移行が終わると、開き直さずに PM が1つ始まる。（検証方法：Rust unit）（FR-067）
- **AC-053**: パスワードやトークンを含むアドレスの clone は、フォルダーを作らずに断られ、断る文にその値が出ない。利用者名だけのアドレスは断られない。コマンドの表示と記録に、アドレスの利用者名の部分が出ない。（検証方法：自動テスト）（FR-068）
- **AC-055**: `develop` のあるリポジトリで別のブランチを選ぶと、どの worktree から聞いても、作業の元、届いたかの比べ先がそのブランチになる。無い名前は断られ、前の答えが残る。選んだブランチが remote から消えると、作業の開始は名前の入った理由で止まる。`develop` を選び直すと、選んでいない状態に戻る。（検証方法：実際の Git を使うテスト）（FR-070）
- **AC-056**: 初めて開く画面で別のブランチを選ぶと、gwt がそのブランチの必須の検査を読み直してから「Start」を押せるようになり、開いたプロジェクトはそのブランチから始まる。（検証方法：画面のテスト、検査を読む所の自動テスト）（FR-070）
- **AC-057**: プロジェクトの設定で選ぶと、サーバーが答えた物が出る。タスクが動いている間は、理由が出て変わらない。（検証方法：画面のテスト、自動テスト）（FR-070）
- **AC-058**: Git に入っていないフォルダーを選ぶと、2 つの置き場所と、入るファイルの数、入れないものと理由が出る。押すまで何も送られない。GitHub で同じ名前があると、その理由が出て、名前を直して押し直せる。できあがると、ふつうの確認の画面へ進む。（検証方法：画面のテスト、単体テスト）（FR-071）
- **AC-059**: `.env`、鍵の入ったファイル、`node_modules`、中の別のリポジトリがあるフォルダーで始めると、それらは最初の記録に入らず、その後の `git status` にも出ない。`.env.example` と、鍵ではない `.key` のファイルは入る。フォルダーの中身は変わらず、増えるのは `.git` だけ。（検証方法：実際の Git を使うテスト）（FR-072・FR-073）。名前で分かる設定の鍵（`.envrc`、`*.tfstate`、`master.key`、`.ssh/` の中など）と、ファイルの後ろの方や UTF-16 の文字で書かれた鍵も入らない
- **AC-060**: GitHub が非公開だと答えなかった時は、何も送られない。同じ名前がある時は、作らずに理由を返す。送る所で失敗した後にもう一度押すと、リポジトリを 2 つ作らずに送る。記録の途中で失敗すると、フォルダーは元のままになる。（検証方法：実際の Git を使うテスト。GitHub は代わりのものを使い、本物の GitHub では未確認）（FR-072）。続きから送る時に、リポジトリが公開に変わっていたら、送らずに理由を返す
- **AC-061**: このパソコンの中だけのプロジェクトの設定で「Put on GitHub…」を押すと、送る前に、ファイルの数と、鍵の入ったファイル、前に消した `id_rsa` が、理由と一緒に出る。その時点では GitHub に何も頼まず、プロジェクトも変わらない。名前がすでにある時は、その理由が出て、直して押し直せる。見せた後に増えたコミットは送られない。つながらずに送れなかった後は「Send it…」が出て、リポジトリを 2 つ作らずに送り終える。100 MB を超えるファイルが前の記録にあるか、Git LFS を使っている時は、理由が出て、GitHub に何も作られない。スマートフォンの設定には出ない。（検証方法：実際の Git を使うテスト、画面のテスト。GitHub は代わりのものを使い、本物の GitHub では未確認）（FR-074）
- **AC-062**: 置いた前と後で、プロジェクトの key が同じになる。gwt の配置でも、普通のチェックアウトでも、後から作った worktree から聞いても同じになる。（検証方法：実際の Git を使うテスト）（FR-075）

## 非機能要件

- **NF-001**: クローンは進捗表示を行う。（測定条件：表示確認。原典 NFR-001）
- **NF-002**: クローン完了後の Model リセットは 2 秒以内に完了する。（測定条件：処理時間計測。原典 NFR-002）
- **NF-003**: pre-commit hook は既存の hook を妨げない。（測定条件：動作確認。原典 NFR-003）
- **NF-004**: ランタイム修復は冪等である。資産のドリフトがない状態で起動を再実行しても依存関係の再インストールは行われない。（測定条件：再実行確認。原典 NFR-004）
- **NF-005**: マイグレーション（US-6）は冪等ではないが、ロールバック後の状態は移行前と完全一致する。（測定条件：復元確認。原典 NFR-005）
- **NF-006**: マイグレーション中の進捗は WebView 上で 100ms 以下の遅延で更新される。（測定条件：更新遅延計測。原典 NFR-006）
- **NF-007**: マイグレーションのロールバックは 30 秒以内に完了する（バックアップサイズに比例するが、典型ケースで）。（測定条件：処理時間計測。原典 NFR-007）
- **NF-008**: マイグレーション失敗時のエラーメッセージは技術的詳細とユーザー向けのリカバリ手順の両方を含む。（測定条件：文言確認。原典 NFR-008）

## 依存仕様

- 本仕様は #1928（未転記）の CORE-TUI 部分を分割したもの。Index lifecycle（Phase 8）は別 SEARCH SPEC（未転記）。
- US-6 は SPEC-1787（旧 specs/ 由来、未転記）で削除されたマイグレーション機能の再導入であり、設計参照は旧スナップショット（`crates/gwt-core/src/migration/{executor,validator,rollback}.rs`、`crates/gwt-core/src/config/bare_project.rs`）。
- FR-034 の契約は SPEC-2359（Workspace／Start Work、未転記）側で `migration_pending` pre-check として実装されることが望ましいと原典に記される。SPEC-2359 は bare 検出時の Open Project routing 先となる Workspace Overview を所有する。
- SPEC-1644（Local Git Backend Domain、未転記）：`GwtError::Git(stderr)` を raw のまま user-facing で伝搬する call site の総点検が本 Update を機に行われる。

## 設計

原典の実装詳細の要約：

- ActiveLayer の拡張：`Initialization`（空ディレクトリ／NonRepo）、`Migration`（既存 Normal Git 検出時、US-6）、`Main`、`Management`。
- リポジトリ検出フロー：path/.git/ directory → Normal → Migration。path/.git file marker → linked worktree → Management。path 自体が bare（HEAD+objects+refs）→ Bare → Management。子ディレクトリに *.git bare → Bare → Management。子ディレクトリに.git/ → Normal → Migration。子ディレクトリに.git worktree marker → メインリポジトリ解決 → Management。親ディレクトリに.git → Normal → Migration。いずれも無し → NonRepo → Initialization（clone wizard）。
- Migration フェーズ：Confirm → Validate（disk space／locked worktree／write permission）→ Backup（`.gwt-migration-backup/` 作成）→ Bareify（`<repo>.git/` 作成、origin clone or local copy）→ Worktrees（各 worktree を新レイアウトへ移行、dirty 退避／復元含む）→ Submodules → Tracking（upstream 設定）→ Cleanup（旧.git、旧ファイル、backup を削除）→ Done（Model::reset で再読み込み）。Error 時は Retry／Restore／Quit、RolledBack で完全復元完了。
- リポジトリ名の抽出：末尾の `.git` を除去し、最後のパスセグメントをリポジトリ名として使用する（`https://github.com/user/gwt.git` → `gwt`、`git@github.com:user/gwt.git` → `gwt`、`ssh://git@host/path/repo.git` → `repo`）。抽出に失敗した場合は `repo` をフォールバック名とする。Normal リポジトリで `origin` URL が無い場合、対象ディレクトリ名から導出する。
- Worktree の配置：Worktree はワークスペースルート内に配置され、ブランチ名そのものを相対ディレクトリ階層として使用する（`feature/feature-1` → `feature/feature-1/`）。bare リポジトリと全 worktree が同一の親ディレクトリに共存する。
- フル初期化（リポジトリ内での初回起動時）：(1) `~/.gwt/config.toml` を存在しなければデフォルト値で作成、(2) `<repo-name>.git/hooks/pre-commit` に main のコミット保護をインストール、(3) `~/.gwt/runtime/chroma_index_runner.py` を欠落または陳腐化時に書き出す、(4) `~/.gwt/runtime/chroma-venv/` を作成または修復する、(5) Skill 埋め込みはエージェント起動時へ繰り延べ（SPEC-1438 のライフサイクルに従う）。
- Project Index ランタイムのライフサイクル：ランタイム資産はリポジトリ内に存在し、ワークスペース初期化時および通常起動時の修復処理で `~/.gwt/runtime/` にコピーされる。venv が欠落している、`chromadb` を欠いている、または import プローブに失敗した場合、gwt は警告を表示する前に一度だけ再構築を試みる。ランタイム修復が失敗しても起動とクローン完了は継続する。
- Pre-commit Hook：`>>> gwt-managed:` と `<<< gwt-managed` の境界マーカー間のみを `upsert_managed_hook_block` が更新し、それ以外のスクリプト本体は保持する。hook 本体は main ブランチでの commit をエラーで拒否する。
- キーバインド（Initialization 画面）：`Enter` クローン開始、`Esc` gwt を終了、Typing URL 入力、`Backspace` 文字削除。
- キーバインド（Migration 確認モーダル、2026-05-13 Update 後）：`M`／`Enter`／`Return` が Migrate（Accept）。Cancel 相当の唯一の経路は OS の app close 操作。GUI（WebView）では Accept ボタンのみを表示する。（旧テーブル：`M` Migrate、`S` Skip、`Q` Quit、`Esc` Quit と同じ — FR-032／AC-024 により削除）

## 変更履歴

- v3 r1（2026-12-26、#7007）：意味変更。移行の後に PM が始まることを足した（FR-067、AC-052）。
- v1 r1（2026-12-04）：Issue #1934 から転記。原典はコメント格納型（issuecomment-4240520373）で、2026-05-06（Workspace Home migration compatibility、FR-030・FR-031）・2026-05-13（Mandatory Migration：US-7、FR-032〜FR-035、AC-020〜AC-024／GitHub Repository Project Creation Revival：US-8、FR-036〜FR-045、AC-025〜AC-030）・2026-05-15（Branchless Clone Project：FR-046〜FR-049、AC-031〜AC-033）・2026-05-20（Open Project Auto-Select Retraction：US-7／US-8 の再定義、FR-050〜FR-054、AC-034〜AC-037、FR-004 改訂、FR-006・FR-018 廃止）の Update を含む。改訂・廃止の関係は各所に注記し、内容は原文どおりとした。番号の対応づけは転記注記と `specs/MIGRATION.md` の対応表に記録した。
- 束ね記録（2026-12-04、#8148 第29弾）: Issue #1928（SPEC-10: プロジェクトワークスペース — 初期化・クローン・マイグレーション）の US-1（初回ワークスペースセットアップ）・US-2（Normal Clone）・US-3（既存リポジトリの検出）・US-4（レガシー bare リポジトリのマイグレーション案内）・US-5（develop ブランチのコミット保護）の CORE-TUI ドメイン分を本仕様へ束ねた。根拠は #1928 自身のドメイン分割コメントで、配分先として #1934 が明示されており、本仕様の転記注記にも「#1928（SPEC-10）の CORE-TUI 部分（workspace initialization）を分割したもの」と明記されている。#1928 の Phase 8（index lifecycle）は semantic-search-infrastructure（#1939）へ束ね済みであり、#1928 の範囲は全て後継が確定した。#1928 は COMPLETED クローズされたもので、不採用ではない。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B17 として、項目131・204 を統合し、FR-055〜FR-059・AC-038〜AC-042 を追記した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-24、#1934）：意味変更。`develop` が無い remote に、聞かずに `develop` を作る動きをやめ、既定のブランチから始める形へ変えた。FR-060〜FR-063・AC-043〜AC-046 を追加し、食い違う FR-042・FR-047・AC-028・AC-031 と US-8（2026-05-13）シナリオ 5 に置き換えを、FR-004 に補足を明記した。元の文面は消していない。
- v2 r2（2026-12-25、#7007）：移行の確認画面に、ロック中のフォルダーと解く命令を出すことを FR-055・AC-038 に加えた。
- v4 r1（2026-12-26、#7007）：意味変更。配置を変える確認の画面に、やめる方法「Not now」と、やさしい言葉を足した（FR-064・AC-047）。食い違う FR-032・FR-055・AC-020 に置き換えを明記した。Skip（変えないまま続ける）を戻すものではない。初めて使う人の目で通した確認で、変えたくない人が進めなくなることが分かったため。
- v5 r1（2026-12-26、#1934）：意味変更。配置を変えている途中で gwt が終わった時に、見つけて元に戻せるようにした（FR-065・AC-048・AC-050）。移行の保留を、始め直しても残すようにした（FR-057・AC-049）。Resume は「戻してから初めから」、Discard は「控えを残したまま、そのままにする」とした。
- v5 r2（2026-12-26、#1934）：取り込みの途中で gwt が終わっても、次の取り込みが断られないようにした（FR-066・AC-051）。FR-044 に補足を足した。
- v6 r1（2026-12-26、#8149）：意味変更。旧い端末画面の要件の読み替えと、取り込む履歴の範囲を明記した。文面は変えていない。
- v7 r1（2026-12-26、#1934）：意味変更。clone が受け付けるアドレスと、コマンドの表示の決まりを足した（FR-068・AC-053）。
- v8 r1（2026-12-26、#7007、#1934）：意味変更。作業を始める元のブランチを、開く前とプロジェクトの設定で選べるようにした（FR-070、AC-055〜AC-057）。FR-060 に、選んだ物を先に使うことを足した。
- v9 r1（2026-12-26、#7007）：意味変更。Git に入っていないフォルダーを、「GitHub にも置く」か「このパソコンの中だけ」を選んで始められるようにした（FR-071〜FR-073、AC-058〜AC-060）。FR-058 と AC-041 の始め方を置き換えた。
- v10 r1（2026-12-26、#7007）：意味変更。最初の記録に入れない名前と、GitHub へ送る前の確かめを足した（FR-072・FR-073、AC-059・AC-060）。選べる元のブランチを、画面に並ぶ物だけにそろえた（FR-070）。
- v10 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 4 件に、置き換えの印を付けた（AC-001、AC-002、AC-012、AC-036）。
- v11 r1（2026-12-31、#7007）：意味変更。このパソコンの中だけのプロジェクトを、後から GitHub に置けるようにした（FR-074・FR-075、AC-061・AC-062）。承認済みのモックで、設定から置けることになっていたためである。
