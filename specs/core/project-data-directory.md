---
id: project-data-directory
title: プロジェクトデータディレクトリ統合 — projects/<repo-hash> 集約・PoC パス廃止・マイグレーション
area: core
version: 12
revision: 1
status: current
depends_on:
  - workspace-persistence
  - project-tab-management
  - coordination-domain
  - notification-error-bus
issues:
  - 2021
  - 8541
  - 8554
supersedes_issues:
  - 2021
  - 3524
---

# プロジェクトデータディレクトリ統合 — projects/<repo-hash> 集約・PoC パス廃止・マイグレーション

> 転記注記：出典は Issue #2021 の本文に格納された SPEC 本体（`artifact:spec`、ステータス completed）。原典の成功基準 SC-001〜SC-005 は AC-001〜AC-005 へ、NFR-001〜NFR-003 は NF-001〜NF-003 へ対応づけた。FR-001〜FR-013 は原典 ID を保持する。原典の tasks 節と、コメント側の plan / research / data-model / quickstart は転記対象外（quickstart / research は出典として Issue に残る）。

## 目的と対象範囲

gwt では、プロジェクトスコープのデータが `~/.gwt/` 配下の複数パスに散在していた。特に旧 GUI の `~/.gwt/poc/terminal/workspace.json` は、アプリ全体のタブ情報と各プロジェクトのワークスペース状態を単一ファイルに混在させており、複数プロジェクトの分離境界が弱かった。本仕様は保存境界を次のように固定する。

- プロジェクト単位で独立すべき active data は `~/.gwt/projects/<repo-hash>/` 配下へ集約する。
- アプリ全体で 1 つだけ持つべき GUI セッション状態は `~/.gwt/session.json` に保存する。
- 旧 PoC パス `~/.gwt/poc/terminal/workspace.json` は起動時 migration で分割し、成功後に削除する。
- removed Memo / notes は active project data として扱わない。

2026-05-10 の現行判断：プロジェクト単位で現在 active contract を持つデータは `~/.gwt/projects/<repo-hash>/` 配下に集約済みである。GUI セッション状態は global `~/.gwt/session.json` に分離し、旧 PoC workspace file は起動時 migration で session と project-scoped workspace に分割する。Memo / notes domain は #2007 と #2016 で removed となったため、本仕様の active contract から外す。既存の notes helper は legacy 互換の名残であり、現行 product surface の保存境界ではない。Memo または notes を再導入する場合は、本仕様を再開せず、Board / Knowledge Bridge / Workspace projection との責務分担を見直す新しい owner SPEC を作る。親 SPEC は #1784。

## 対象外

- removed Memo / notes の active data としての保存（#2007・#2016 で除去済み）。
- global data（cache / runtime / config / sessions）の path 変更。

## 用語

- **repo-hash**：プロジェクトスコープを識別するハッシュ。Git repo では repo hash、非 Git path では path hash（`project_scope_hash()`）。
- **中断した一時ファイル**：書き込みの途中で処理が終わり、正式な名前に置き換わらないまま残ったファイル。書き込みの最中のものは含まない。
- **空に見えるプロジェクト**：project directory はあるが、作業の記録や利用者のデータが見当たらないもの。
- **active contract**：現行の製品面が実際に読み書きする保存境界。legacy 互換の名残は含まない。

## 振る舞い

### US-1: プロジェクトデータが 1 つの project directory に集約される (P0) -- completed

1. プロジェクトを開いて workspace 状態が保存されると、`~/.gwt/projects/<repo-hash>/workspace.json` に書き込まれる。
2. 構造化ログは `~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD` に書き込まれる。
3. coordination イベントの永続化は `~/.gwt/projects/<repo-hash>/coordination/` を使う。
4. Workspace current projection / journal は `~/.gwt/projects/<repo-hash>/workspace/current.json` と `workspace/journal.jsonl` を使う。

### US-2: アプリ全体の GUI セッション状態は global file に分離される (P0) -- completed

1. 複数の project tab が開かれている状態でセッション状態を保存すると、`session.json` に `tabs`, `active_tab_id`, `recent_projects` が保存される。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
2. 再起動時の復元では、`session.json` からタブ一覧を読み、各タブの workspace は対応する project-scoped `workspace.json` から別途読み込む。

### US-3: 旧 PoC workspace file から透過的に移行できる (P0) -- completed

1. `~/.gwt/poc/terminal/workspace.json` に旧データがある状態で起動すると、`session.json` と `projects/<repo-hash>/workspace.json` に分割保存される。
2. 新しい project-scoped `workspace.json` が既に存在する場合は、既存の新ファイルを上書きしない。
3. 旧ファイルの書き戻し先がすべて正常に保存できた場合に限り、旧 `~/.gwt/poc/terminal/workspace.json` は削除される。

### US-4: global cache/runtime/config は従来どおり残る (P1) -- completed

1. `~/.gwt/cache/issues/<repo-hash>/<issue-number>/` の SPEC/Issue cache path は変更されない。
2. `~/.gwt/config.toml`, `~/.gwt/runtime/`, `~/.gwt/sessions/` の global path は変更されない。

### エッジケース

- `origin` を持たない非 Git ディレクトリでは `project_scope_hash(repo_path)` が path hash に fallback する。
- 旧 path と新 path の両方に workspace data がある場合は新 path を優先し、既存ファイルは上書きしない。
- 旧単一 workspace payload は repo-hash を持たないため、起動対象の `project_root` を fallback target として移行先を決める。
- `~/.gwt/projects/` や個別 project directory が存在しない場合は初回保存時に自動作成する。
- Memo / notes は removed のため、新規 active writer を持たない。

## 機能要件

- **FR-001**: `gwt_core::paths::gwt_projects_dir()` は `~/.gwt/projects/` を返す。
- **FR-002**: `gwt_core::paths::gwt_project_dir(repo_hash)` は `~/.gwt/projects/<repo-hash>/` を返す。
- **FR-003**: `gwt_core::paths::project_scope_hash(repo_path)` は、Git repo では repo hash、非 Git path では path hash を返す。
- **FR-004**: `gwt_core::paths::gwt_session_state_path()` は `~/.gwt/session.json` を返す。
- **FR-005**: GUI workspace 状態は `gwt_project_dir(hash).join("workspace.json")` に保存する。
- **FR-006**: GUI session 状態は `~/.gwt/session.json` に保存し、`tabs`, `active_tab_id`, `recent_projects` を保持する。
- **FR-007**: `session.json` の tab payload は workspace を内包せず、workspace は各プロジェクトの `workspace.json` から別ロードする。
- **FR-008**: 起動時 migration は旧 `~/.gwt/poc/terminal/workspace.json` を `session.json` と project-scoped `workspace.json` に分割して書き出す。
- **FR-009**: `gwt_core::paths::gwt_coordination_dir(repo_hash)` は `~/.gwt/projects/<repo-hash>/coordination/` を返す。
- **FR-010**: `gwt_core::paths::gwt_project_logs_dir(repo_hash)` は `~/.gwt/projects/<repo-hash>/logs/` を返す。
- **FR-011**: global data (`cache/`, `runtime/`, `config.toml`, `sessions/`) の path は変更しない。
- **FR-012**: Workspace current projection と journal は `~/.gwt/projects/<repo-hash>/workspace/` 配下に保存する。
- **FR-013**: removed Memo / notes は active project data contract から除外する。
- **FR-014**: `workspace.store_consolidate` は `project_root` を明示 param として受理し、未知 param を拒否する。apply authority は ambient `GWT_SESSION_ID` に束縛し、永続化された Session record の worktree から解決した project identity が対象と一致する場合のみ許可する。Session id を param から受け取らない（元 Issue #3524 の AC-1、着地形はコメント ID 5321957698）。
- **FR-015**: refusal は現行 manifest hash を返さない。dry run が審査記録 `project-state/store-consolidation-plan.json` を発行し、apply は hash・canonical identity・Session の一致を要求する。hash が disk と一致していても審査記録が無ければ `plan_not_issued` で落ちる（元 Issue #3524 の AC-2、同コメント）。
- **FR-016**: 移行は canonical と全 orphan の `project-state/works.lock` を sorted order で try-lock し、quarantine 移動から rebuild までを 1 トランザクションで保持する。busy は待たずに `WriterBusy` の refusal とする（元 Issue #3524 の AC-3、同コメント）。統合した store の作業イベントは、canonical の `work-events-closed.jsonl` にも足す。後の作り直しは隔離した store を読まないため（2026-12-25）。rebuild は canonical の今の一覧（`works.json`）を土台にし、隔離した store の記録だけを足す。canonical の作業イベントは作業場所の `.gwt/work/events/` にもあり、統合の中では読まないため（2026-12-25）。
- **FR-017**: 拒否は、安定した `reason_code` / `target.project_root` / `target.project_hash` / `retryable` / `detail` を持つ JSON を envelope の output に出し、exit 3 で返す（元 Issue #3524 の AC-4、同コメント）。
- **FR-018**: orphan の `works.json` の eventless 行も legacy metadata として引き継ぎ、readback で「入力に存在した Work id が 1 件も欠けていない」ことを検証する。欠けた場合は `readback_failed` で fail closed とする（元 Issue #3524 の AC-5、同コメント）。
- **FR-019**: `workspace_execution_container_same` は worktree_path 優先の identity 判定とし、same-origin + same-branch + 2 worktree で片方を失わない（元 Issue #3524 の AC-6、同コメント）。

### gwt の外で変わった記録（2026-12-28 の決定）

gwt は、プロジェクトの記録を 2 つ持つ。自分で確定した世代と、ほかの処理が読む写しである。写しが gwt の書いた物と違う時は、読みも書きも断る。そのままではプロジェクトで何も始まらないため、直し方を次のように定める。

- **FR-029**: 違いが 1 つのフォルダーの移動だけで説明でき（場所の区切りが `\` か `/` か、引用で `\` が重なっているか、Windows での大文字と小文字は問わない）、写しの指すフォルダーにこのプロジェクトのリポジトリがあり、確定した世代の指すフォルダーには無い時は、gwt が自分で写しを新しい世代として確定する。ほかの違いが 1 つでもある時と、両方のフォルダーにリポジトリがある時は、自分では決めない。
- **FR-030**: gwt が自分で決めない時は、プロジェクトの画面に理由と、人が選ぶ操作を出す。フォルダーだけの違いなら 2 つのフォルダーを、リポジトリがあるかと一緒に並べる。それ以外なら、gwt が確定した記録へ戻す操作を出し、その記録の指すフォルダーにリポジトリがもう無い時は、押す前にその場所と一緒に伝える。写しが変わった時刻も添える。見せた後に記録が変わっていたら、選んだ物を使わずに断る。
- **FR-031**: 選ばれなかった方の記録は、消さずに記録の横へ残す。どちらのフォルダーの中身、作業ツリー、ブランチにも触れない。選んだフォルダーが今のものと違えば、プロジェクトはそのフォルダーで続く。
- **FR-032**: フォルダーは、画面では人が書くとおりに `~/…` と書く。利用者のフォルダーの直下にあるリンク（Windows の junction を含む）が別のディスクを指す時は、その先のフォルダーもリンクの名前で書く。人が `~/…` で書いた場所は、開く時（端末の `gwt open` と `project.open` を含む）、調べる時、複製する時、設定する時に、どの OS でも利用者のフォルダーから読む。記録、比べ方、Git へ渡す場所は、これまでどおり実体の場所のままにする。`~/…` で開いても実体の場所で開いても、同じ 1 つのプロジェクトになる。利用者のフォルダーの中へ戻るリンク、それを含むフォルダーへのリンク、隠れたリンク、ほかの計算機を指すリンクの名前は使わない。答えないリンク（つながらない共有フォルダーなど）を待って画面を止めず、答えるまでは前に読んだ名前を使う。
- **FR-033**: プロジェクトの一覧（`~/.gwt/session.json` の `recent_projects`。開いているプロジェクトも入る）は、実体の場所と並べて、人が書くとおりの場所（`~/…`）も `home_path` に覚える。リンクの先が変わって今は `~/…` で書けなくなった場所は、前に覚えた書き方を残す。gwt を始める時、実体の場所が無くなっていて、`~/…` の先に同じリポジトリのプロジェクトがある時は、そこを新しい実体の場所とする。同じリポジトリかどうかは、最後に開いた時の key で確かめる。開いていたプロジェクトも一緒に移す。worktree を開いていて、移した後の Git がその worktree を知らない時は、プロジェクトのフォルダーで開く。移した場所はすぐに保存する。フックや常駐の部分など、始める時のほかに一覧を読む物は、場所を探さない。違うプロジェクトや、origin が無くて確かめられないプロジェクトは、そのままにして、今までどおり人に場所を聞く。実体の場所がある間は、`~/…` を使わない。FR-032 の「記録は実体の場所のまま」は変えず、`home_path` を知らない版でも同じファイルを読める。
- **FR-034**: origin が無くてフォルダーの場所から決めた key を、後から origin を付けても使い続けられるように、リポジトリの Git の設定 `gwt.projectKey` に、key と、それが当てはまる origin のハッシュを残せる。今の origin がそれと同じ時だけ使い（Git の `insteadOf` で書き換わった住所でも、元の住所で合えば同じとする）、検索の処理（`chroma_index_runner.py`）も同じ決まりで読み、形の違うものは無視する。フォルダーを写して別の origin を付けた物は、別のプロジェクトになる。worktree から聞いても同じ key になる。origin が無い間は、今までどおり場所から決める。この key は、このパソコンの中だけの物とする。ほかのパソコンと話す時、GitHub の住所と比べる時は、origin から決めた物を使う（`origin_hash`）。Git の設定は clone で渡らないので、ほかのパソコンの同じリポジトリの key は、origin から決めた物になる。GitHub に置いた後にフォルダーを移し、元の場所に origin の無い別のプロジェクトを作ると、場所から決めた key が同じになる。これは今の決まり（場所から決める）の限りとして残す。この設定を書くのは、gwt がプロジェクトを GitHub に置く時（workspace-initialization FR-074）だけとする。

### 保持と削除（2026-12-11〜2026-12-13 の決定）

`~/.gwt/` のデータを、いつ、だれの操作で消すかを定める。この節の期間は 2026-12-13 の裁定14（材料の推奨案の採用）による。前日のオーナー裁定（#8554、session 30 日・ログ 7 日・孤立した lock は保持）のうち、裁定14 が期間や条件を定めたものは裁定14 で置き換わる。

- **FR-020**: 中断した一時ファイルは、次の起動時に削除する。古さの条件は付けない。書き込みに失敗したときは、書き込み元がその場で片付ける。（推奨案の採用、2026-12-13、裁定14）
- **FR-021**: 停止したセッションの記録は 90 日保持し、その後に削除の対象とする。復元や実行にまだ要るものは、90 日を過ぎても消さない。（期間は推奨案の採用、2026-12-13、裁定14。要るものを残す条件は #8554 の裁定 2026-12-12）
- **FR-022**: lock ファイルは、保持していたプロセスがもう無いことを確かめられたものだけを、起動時に削除する。保持元が生きているか、確かめられないものは残す。古さだけを理由に消さない。（推奨案の採用、2026-12-13、裁定14）
- **FR-023**: 空に見えるプロジェクトは自動で削除しない。180 日を超えて使われていないものを一覧にして示し、削除は利用者の操作で行う。使われていない日数は、その置き場のファイルとディレクトリの最終更新で数え、1 つでも 180 日以内に更新されていれば一覧に出さない。（推奨案の採用、2026-12-13、裁定14。数え方は 2026-12-25、#8554）
- **FR-024**: PM の作業場所の `target` と、移行していない旧い設定ファイルは自動で削除しない。削除は利用者の明示の操作に限る。（オーナー裁定 2026-12-12、#8554。`target` のうちビルド成果物は FR-026 の条件を満たすものを除く）
- **FR-025**: ログは 30 日の保持と 2 GB の上限を併用する。どちらかを超えた分を、古いものから削除する。性能の記録（specs/core/always-on-performance-measurement.md FR-004）の保持は、その仕様が定める。（推奨案の採用、2026-12-13、裁定14。2 GB を数える単位は未決事項 1）
- **FR-026**: ビルド成果物は、次の 3 つをすべて満たし、そこから 7 日たったものを削除してよい。(1) 対応する PR がマージ済みである。(2) 対応する課題が close 済みである。(3) 未コミットの変更が無い。（推奨案の採用、2026-12-13、裁定14）（例外、2026-12-26 に明記：ディスクの空きが足りない時は、この 3 つと 7 日を待たずに、使っていない作業ツリーのビルドの控え（作り直せる物だけ）を消す。取り込んだ物を先にし、足りなければ取り込んでいない物も対象にする。ソースと未コミットの変更には触れない（#4391、#4704）。削除せず明記して残す）
- **FR-027**: データの形式の移行で使わなくなった旧ファイルは、移行の後、2 リリースかつ最低 14 日のあいだ保持する。過ぎたら、旧い形式へ戻す必要が無いことを確かめたうえで、起動時に削除する。（期間はオーナー裁定 2026-12-11、#8541 裁定3。戻す必要が無いことの確認は、設計者議論の結論を採用した裁定31、2026-12-13）（v8 で実装の範囲を明記、2026-12-27：窓の並びの旧ファイルは、移行の後も残す。期間を過ぎた後に消す処理はまだ無く、残り続ける。Board の旧い記録は、取り込んだ後に消す形のままである）
- **FR-028**: 移行の処理に、移行と関係の無い掃除（中断した一時ファイル、古いセッション、lock、空に見えるプロジェクトなど）を含めない。掃除は FR-020〜FR-026 の規則で別に行う。（オーナー裁定 2026-12-11、#8541 裁定4）

現行の実装との差（develop b831dddb7 を読んだ範囲、2026-12-24。セッションの項は 2026-12-25 に更新）：セッションは、実装（`crates/gwt/src/session_retention.rs` の `SESSION_RETENTION_DAYS`）も `docs/troubleshooting.md` の案内も 90 日に揃えた。ログも、実装（`crates/gwt-core/src/logging/config.rs` の `retention_days`、`writer.rs` の `MAX_LOG_BYTES`）と案内を 30 日と 2 GB に揃えた。日数は起動時とプロジェクトのログへの初回書き込み時に、2 GB はログのフォルダーごとに、書くたびに見る。`docs/troubleshooting.md` の lock の案内は「消さない」のままである。空に見えるプロジェクトの一覧（FR-023）は `workspace.project_prune` が出し、利用者が選んだものだけを退避する。画面での一覧は無い。残りの実装と案内を本節へ揃える作業は、別に行う。

### 未決事項

1. ログの 2 GB の上限を、プロジェクトごとに数えるか、端末全体の合計で数えるか。裁定の文面からは決まらない。

## 受け入れ基準

- **AC-001**: GUI の tab/recent/active 状態が `~/.gwt/session.json` に保存される（原典 SC-001）。
- **AC-002**: 各プロジェクトの workspace が `~/.gwt/projects/<repo-hash>/workspace.json` に保存される（原典 SC-002）。
- **AC-003**: logs と coordination の path helper が `projects/<repo-hash>/` 配下を返す（原典 SC-003）。
- **AC-004**: 旧 `~/.gwt/poc/terminal/workspace.json` からの自動 migration が動作する（原典 SC-004）。
- **AC-005**: 関連 SPEC（#2020, #2013, #1924, #1974, #2007, #2016, #2359）の保存境界が現行状態と矛盾しない（原典 SC-005）。
- **AC-006**: 既存の分裂 store を、Work を 1 件も失わずに canonical store へ統合できる（元 Issue #3524 の成功基準 1。元は ID なし、転記時に付番）。
- **AC-007**: 移行は live writer と競合しない（元 Issue #3524 の成功基準 2。同上）。
- **AC-008**: 移行前に plan を読まずに apply することが構造的に不可能である（元 Issue #3524 の成功基準 3。同上）。
- **AC-009**: 判断不能ケースが構造化 `needs_human` として観測可能である（元 Issue #3524 の成功基準 4。同上）。
- **AC-010**: 中断した一時ファイルを置いて起動すると、そのファイルは消え、正式な名前のファイルは変わらない（検証方法：隔離したデータの置き場での自動テスト）。（FR-020）
- **AC-011**: 停止から 89 日のセッションの記録は残り、91 日のものは消える。復元に要る 91 日のものは残る（検証方法：時刻を与える自動テスト）。（FR-021）
- **AC-012**: 保持元のプロセスが終わった lock は起動時に消え、保持元が生きている lock と、保持元を確かめられない lock は残る（検証方法：自動テスト）。（FR-022）
- **AC-013**: 181 日使われていない空に見えるプロジェクトは、一覧に現れるだけで、起動しても消えない。利用者が削除の操作をしたものだけが消える（検証方法：自動テストと画面の確認）。（FR-023）
- **AC-014**: 31 日前のログは消える。30 日以内でも合計が 2 GB を超えると、超えた分が古いものから消える（検証方法：自動テスト）。（FR-025）
- **AC-015**: 3 つの条件のどれかを欠くビルド成果物、または条件を満たしてから 7 日たたないビルド成果物は残る（検証方法：条件を 1 つずつ外した自動テスト）。（FR-026）（例外、2026-12-26 に明記：ディスクの空きが足りない時は、この 3 つと 7 日を待たずに、使っていない作業ツリーのビルドの控え（作り直せる物だけ）を消す。取り込んだ物を先にし、足りなければ取り込んでいない物も対象にする。ソースと未コミットの変更には触れない（#4391、#4704）。削除せず明記して残す）
- **AC-016**: 移行の後、2 リリースと 14 日の両方を過ぎるまで旧ファイルが残る。過ぎても、戻す必要が無いことを確かめられない場合は残る（検証方法：リリースと時刻を与える自動テスト）。（FR-027）
- **AC-017**: フォルダーを手で移し、記録の写しの場所だけを書き換えた状態から始めると、順番も止める指示も失わずに使えるようになり、前の世代が横に残る。区切りの混ざった記録でも同じである。画面と gwtd が同時に始まっても、記録は 1 回だけ直り、どちらも失敗しない。場所のほかに 1 つでも違うと、何も変えない（検証方法：自動テスト）。（FR-029）
- **AC-018**: 両方のフォルダーにリポジトリがあると gwt は決めず、選んだ方で続く。どちらを選んでも、両方のフォルダーのファイルとブランチは 1 つも変わらない（検証方法：自動テスト）。（FR-029、FR-030、FR-031）
- **AC-019**: 記録を断られたプロジェクトの画面に、選ぶ知らせが出る。押した後は 2 度押せず、うまくいかなければもう一度選べる（検証方法：frontend unit、Rust unit）。（FR-030）
- **AC-020**: 別のディスクへのリンクが利用者のフォルダーにある時、画面の場所は `~/<リンクの名前>/…` になり、その文字のまま開ける。同じプロジェクトを `~/…` と実体の場所で続けて開いても、タブと最近の一覧は 1 つのままで、記録の場所も実体のまま変わらない。答えないリンクが 1 つあっても、ほかのリンクの名前は決まった時間のうちに出る（検証方法：自動テスト）。（FR-032）
- **AC-021**: `~/Workspace` のリンクの先を別のディスクに変え、プロジェクトも移して gwt を始めると、聞かれずに新しい場所で開く。リンクを変えた後に、動いていた gwt が一覧を保存していても同じである。同じ名前の別のプロジェクトがそこにある時は、移さない。何も動いていない時は、読んだ中身が前と同じになる（検証方法：自動テスト）。（FR-033）
- **AC-022**: origin が無い時に決めた key を `gwt.projectKey` に残して origin を付けると、フォルダーからも worktree からも同じ key が出る。形の違う値を入れるか、origin をほかの住所に変えると、origin から決めた key になる。GitHub の住所と比べる所は、残した key があっても origin で合う（検証方法：自動テスト）。（FR-034）

## 非機能要件

- **NF-001**: migration は起動時に同期的に行い、追加のユーザー操作を要求しない（原典 NFR-001）。
- **NF-002**: migration は冪等であり、既に新形式のファイルがある場合はそれを優先する（原典 NFR-002）。
- **NF-003**: 旧ファイル削除は、新しい保存先への書き込み成功後にのみ行う（原典 NFR-003）。

## 依存仕様

- ワークスペース永続化（`workspace-persistence`、#2020）：`projects/<repo-hash>/workspace.json` の owner。
- プロジェクトタブ管理（`project-tab-management`、#2013）：`session.json` の owner。
- Coordination ドメイン（`coordination-domain`、#1974）：`projects/<repo-hash>/coordination/` の owner。
- 通知・エラー基盤（`notification-error-bus`、#1924）：`projects/<repo-hash>/logs/` の owner。
- Workspace / Start Work（#2359、未判定）：`projects/<repo-hash>/workspace/current.json` と `journal.jsonl` の owner。未転記のため depends_on には入れず本文で言及する。
- プロジェクトメモストア（`project-memo-store`、#2007、retired）とメモウィンドウ（`memo-window`、#2016、retired）：removed のため active contract から除外する根拠。

## 設計

原典の `~/.gwt/` ディレクトリ構成（現行 active contract）：

```text
~/.gwt/
├── config.toml
├── session.json
├── cache/
├── runtime/
├── sessions/
└── projects/<repo-hash>/
    ├── workspace.json
    ├── workspace/
    │   ├── current.json
    │   └── journal.jsonl
    ├── coordination/
    └── logs/
```

global data の owner 対応：`config.toml`（グローバル設定、owner なし）、`session.json`（GUI セッション状態、#2013）、`cache/issues/<repo-hash>/<issue-number>/`（SPEC/Issue cache、#1930）、`runtime/`（検索 infrastructure、#1939）、`sessions/`（Agent session metadata、#1942）。

project-scoped active data の owner 対応：`projects/<repo-hash>/workspace.json`（GUI workspace 状態、#2020）、`projects/<repo-hash>/workspace/current.json`（Workspace current projection、#2359）、`projects/<repo-hash>/workspace/journal.jsonl`（Workspace summary journal、#2359）、`projects/<repo-hash>/coordination/`（Board / coordination、#1974）、`projects/<repo-hash>/logs/`（構造化ログ、#1924）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2021 から転記。2026-05-10 の completion reconciliation で paths::tests（24/24）、persistence::tests（18/18）、workspace_projection、coordination（41/41）、logging（18/18）、Memo removal（4件）の検証が記録されている。
- v1 r2（2026-12-08、#8149）：Issue #3524（project store の移行）を束ね、分裂 store の統合 operation `workspace.store_consolidate` の移行契約を FR-014〜FR-019・AC-006〜AC-009 として追記した（MIGRATION の再判定「統合、追記対象あり」）。要件の文面は元 Issue の着地形（コメント 5321957698）、受け入れ基準は本文の成功基準 1〜4。成功基準 5（実データの dry-run 検証）は一回限りの実測なので収録していない。NF-001（起動時に同期、ユーザー操作なし）は旧 PoC ファイルの移行を指し、FR-014〜FR-019 の明示 operation による移行には当たらない。
- v2 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 1 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：（ID なし）。文面は変えていない。
- v3 r1（2026-12-24、#8149・#8541・#8554）：`~/.gwt/` の保持と削除の規則を FR-020〜FR-028・AC-010〜AC-016 として足した。根拠は裁定14（推奨案の採用、2026-12-13、#8554）、#8554 の裁定（2026-12-12）、#8541 の裁定3・4（2026-12-11）、設計者議論の結論を採用した裁定31。現行の実装との差と、未決事項 2 件を記した。既存の要件の文面は変えていない。
- v4 r1（2026-12-25、#8541）：FR-016 に、統合した store の作業イベントを canonical の記録へ足すことを書いた。
- v5 r1（2026-12-25、#8541）：FR-016 に、統合の rebuild は canonical の今の一覧を土台にすることを書いた。空から作り直すと、作業場所の側だけに記録がある作業が落ち、統合が必ず巻き戻るためである。現行の実装との差から、直したセッションの保持を外した。要件の期間は変えていない。
- v6 r1（2026-12-25、#8554）：FR-023 の使われていない日数の数え方を決め、未決事項から外した。
- v6 r2（2026-12-25、#8554）：現行の実装との差から、ログの日数と上限を外した。実装と案内を FR-025 の 30 日と 2 GB に揃えたためである。
- v7 r1（2026-12-26、#8149）：意味変更。FR-026・AC-015 に、空きが足りない時の例外を明記した。文面は変えていない。
- v8 r1（2026-12-27、#8541）：FR-027 に、今の実装の範囲を書いた。窓の並びの旧ファイルを、移した直後に消していたのを、残すように直したためである。
- v9 r1（2026-12-28）：意味変更。gwt の外で変わった記録を、失わずに直す決まり（FR-029〜FR-031、AC-017〜AC-019）を足した。Windows の実機で、フォルダーを移した後に記録の場所だけを書き換えたところ、PM が始まらなくなったためである。
- v10 r1（2026-12-28）：意味変更。画面と入力でのフォルダーの書き方（FR-032、AC-020）を足した。オーナー決定（2026-12-28）で、どの計算機でも作業場所を `~/Workspace` と書くためである。記録の書き方までは変えない。
- v11 r1（2026-12-31）：意味変更。プロジェクトの一覧の記録に、`~/…` の書き方も覚え、リンクの先が変わったプロジェクトを自分で見つけるようにした（FR-033、AC-021）。オーナー決定（2026-12-28）の「ホームからのパスにしたい」の、記録の分である。
- v12 r1（2026-12-31、#7007）：意味変更。このパソコンの中だけのプロジェクトを後から GitHub に置いても、記録の置き場が変わらないようにした（FR-034、AC-022）。
