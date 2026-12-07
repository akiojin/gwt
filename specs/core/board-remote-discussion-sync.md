---
id: board-remote-discussion-sync
title: Board をリモート間で共有する（GitHub Discussions 同期）
area: core
version: 2
revision: 1
status: current
depends_on:
  - coordination-domain
issues:
  - 4833
supersedes_issues:
  - 4833
---

# Board をリモート間で共有する（GitHub Discussions 同期）

> 転記注記: 原典は Issue #4833 の本文格納型 SPEC（spec=本文、plan=コメント ID 5910118233）。原典は FR を持たず、PM 既定裁定と AC-1〜AC-8、2026-10-16 改訂の AC-R1〜AC-R5 で構成されるため、転記時に FR-001〜FR-010 を付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。原典 AC-1〜AC-8 を AC-001〜AC-008、AC-R1〜AC-R5 を AC-009〜AC-013 へ対応づけた（原典のチェック欄は持ち越さない。原典では全件チェック済み）。状態注記: Issue は完了クローズ（基底は PR #5276、改訂分は PR #5659 で配送）。本仕様は未判定 #2963（Board remote provider）の束ね先候補であり、#2963 の引き継ぎ範囲の切り分けは本転記とは別に #2963 側で再判定する。
>
> 変更注記（v2、2026-12-07、変更要求ドラフト）：前提を「Local を正本に保ち Discussions へ同期する」から次へ変える。掲示板（Board）の正本は GitHub Discussions とする（2026-12-04 決定）。ローカルは送信待ち（outbox）と読み取りキャッシュとして扱い、外部の障害時はローカルに貯めて復旧後に流す。根拠：再構築計画 §9.2（#8149 の作業指示に転記された文面）の 6 番。計画の本文と DECISIONS.md はこの起草の席から読めておらず、決定の文面は `docs/design/issue-7007/spec-coverage.md` の記述に依った。確定前に DECISIONS.md と突き合わせること。
> 本ドラフトで変えた箇所：目的の冒頭と、対象外の「remote-sole の正本にする設計」の項。
> 未整理の点（本ドラフトでは文面を変えていない）：
> (1) FR-001（共有するのは decision／blocked／handoff に限り、status と claim はローカルに留める）。正本が Discussions になったとき、status・claim を Discussions に置くのか、正本の対象外としてローカルだけに置くのかは決定の文面から読み取れていない。FR-010（GraphQL の予算、話題数 50）の前提にも関わる。
> (2) FR-003・AC-004（同期の失敗をローカルの成否へ伝播させない）。送信待ちとして貯める形で引き続き成り立つと読めるが、正本に届いていない投稿を画面と agent にどう見せるかは coordination-domain（FR-066 の Recovery Center）側の契約による。
> (3) 受信側の trusted author の境界（OWNER／MEMBER／COLLABORATOR）は、正本が Discussions になると「取り込みの条件」から「正本の読み取りの条件」に意味が変わる。

## 目的と対象範囲

（v2）掲示板の正本は GitHub Discussions であり、ローカルは送信待ちと読み取りキャッシュである。以下は v1 の記述で、「ローカルの Board」は v2 ではこのローカル側の保持を指す。Board はリポジトリ／マシンローカルのイベントログであり、同じ端末の窓同士は読み書きできるが、別マシンのエージェントには届かない。本仕様は、Board の投稿のうちリモートへ届ける価値のある種別だけを GitHub Discussions 経由で端末間に共有し、ローカルの Board を外部依存にしないことを定める。設計の中心は「何を共有するか」であり、対象を絞ることで GraphQL のレートリミット（Discussions は GraphQL 専用で REST が無い）の懸念そのものを消す。

## 対象外

- Board の 500 件上限そのものの設計変更
- `status` 投稿の削減（ローカルの verbosity は別問題）
- リモートエージェントの起動・認証（本仕様は Board の可視性に限る）
- 同一端末内の Board 動作の変更（既存のローカル経路を壊さないこと）
- （v2 で取り下げ）v1 は「Board を remote-sole の正本にする設計」を対象外とし、Local を正本に保って Discussions へ同期する方針だった。2026-12-04 の決定で正本は Discussions になったため、この項は対象外から外す。#2963（Slack／Teams の provider）の扱いは別の判断事項である。

## 用語

- **共有対象種別**: リモートへ送る Board 投稿の種別。`decision`（PM の裁定）／`blocked`（escalation）／`handoff`（引き継ぎ）の 3 種に限る
- **ローカル留置種別**: `status`（verify lease の待ち通知、起動・base 確認の記録）と `claim`（着手宣言）。件数のほぼ全部を占めるが、リモートに届ける価値が無いため送らない
- **話題（スレッド）**: 同期対象の Board スレッド。root 投稿ごとに 1 つの Discussion に対応する

## 振る舞い

- 別マシンのエージェントが投稿した `decision`／`blocked`／`handoff` を、こちらのエージェントが読める。逆方向も成立する。
- `status` と `claim` はリモートへ送られない。送信対象の種別は設定ではなくコードで固定されている。
- リモート同期が失敗しても、ローカルの Board 読み書きは止まらない。同期はローカルの前提にしない。
- 同期対象の Board スレッドについて、root 投稿ごとに GitHub Discussion を 1 つ自動作成する。返信はその Discussion のコメントとして同期する。
- Discussion 側で付いたコメントは、trusted author（GitHub の authorAssociation が OWNER／MEMBER／COLLABORATOR）に限って Board に取り込む。それ以外・欠落・未知の association は無視し、ページの cursor は保持する。

## 機能要件

- **FR-001**: リモート共有の対象は `decision`／`blocked`／`handoff` に限る。`status` と `claim` はローカルに留める。対象種別は設定ではなくコードで固定する（元は ID なし、転記時に付番。原典の PM 既定裁定）。
- **FR-002**: 共有経路は GitHub Discussions とする（元は ID なし、転記時に付番。2026-10-02 ユーザー裁定で確定。候補 B（Issue コメント）／C（専用同期経路）との再比較は行わない）。
- **FR-003**: リモート同期をローカルの Board 読み書きの前提にしない。同期の失敗・同期プロセスの起動失敗はローカルの成否へ伝播しない（元は ID なし、転記時に付番。原典 AC-4 の規範内容）。
- **FR-004**: 同期に使う API 呼び出しは gwt の既存 budget 追跡（`issue.monitor.status` の `github_budget`）に載せ、消費を観測可能にする（元は ID なし、転記時に付番。原典 AC-5 の規範内容）。
- **FR-005**: レートリミットに達したときの振る舞いを定義し、ローカルの作業を止めない（元は ID なし、転記時に付番。原典 AC-6 の規範内容）。
- **FR-006**: 同期対象の Board スレッドについて、root 投稿（裁定・blocked・handoff）ごとに GitHub Discussion を 1 つ自動作成する。返信はその Discussion のコメントとして同期する（元は ID なし、転記時に付番。原典 AC-R1 の規範内容、2026-10-16 改訂）。
- **FR-007**: Discussion の title は話題を表す短い名前（owner Issue 番号と要約）とし、本文には Board の entry id と owner Issue へのリンクを置く（元は ID なし、転記時に付番。原典 AC-R2 の規範内容）。
- **FR-008**: 同じ話題を 2 回作らない（entry id で冪等にする）。Discussion 側で付いたコメントは、従来どおり trusted author に限って Board に取り込む（元は ID なし、転記時に付番。原典 AC-R3 の規範内容）。
- **FR-009**: プロジェクト単位の事前 binding（`board.config.set github_discussion`）を必須にしない。カテゴリーは設定値とし、既定は General とする。ユーザーが手で Discussion を作る作業を無くす（元は ID なし、転記時に付番。原典 AC-R4 の規範内容）。
- **FR-010**: GraphQL の予算の範囲で動くこと。話題数の上限（配送時の実装では 50 話題）と、超えたときの挙動（超過分はローカルで継続する）を定める（元は ID なし、転記時に付番。原典 AC-R5 の規範内容）。

## 受け入れ基準

- **AC-001**: 別マシンのエージェントが投稿した `decision`／`blocked`／`handoff` をこちらのエージェントが読める。逆方向も成立する（検証方法：原典 AC-1）。
- **AC-002**: `status` と `claim` はリモートへ送られない。送信対象の種別が設定ではなくコードで固定されていることをテストで確認する（検証方法：原典 AC-2）。
- **AC-003**: 経路 A（GitHub Discussions）の失敗モード 4 つ（レートリミット到達／認証失効／ネットワーク不通／相手が居ない）について、それぞれの挙動が定義され、実測または API 仕様の引用で裏づけられている。経路の再選定は不要（ユーザー裁定で A に確定済み）（検証方法：原典 AC-3。失敗モードの定義は原典コメント ID 6100236204）。
- **AC-004**: リモート同期が失敗してもローカルの Board 読み書きが止まらない。同期はローカルの前提にしない（検証方法：原典 AC-4）。
- **AC-005**: 同期に使う API 呼び出しが gwt の既存 budget 追跡（`issue.monitor.status` の `github_budget`）に載り、消費が観測できる（検証方法：原典 AC-5）。
- **AC-006**: レートリミットに達したときの振る舞いが定義され、ローカルの作業を止めないことをテストで固定する（検証方法：原典 AC-6）。
- **AC-007**: 同一端末内の既存 Board 動作に回帰が無いことを既存テストで確認する（検証方法：原典 AC-7）。
- **AC-008**: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が PASS する（検証方法：原典 AC-8）。
- **AC-009**: 同期対象の Board スレッドについて、その root 投稿（裁定・blocked・handoff）ごとに GitHub Discussion を 1 つ自動作成する。返信は、その Discussion のコメントとして同期する（検証方法：原典 AC-R1、2026-10-16 改訂）。
- **AC-010**: Discussion の title は、話題を表す短い名前にする（owner Issue 番号と要約）。本文には、Board の entry id と owner Issue へのリンクを置く（検証方法：原典 AC-R2）。
- **AC-011**: 同じ話題を 2 回作らない（entry id で冪等にする）。Discussion 側で付いたコメントは、従来どおり trusted author に限って Board に取り込む（検証方法：原典 AC-R3）。
- **AC-012**: プロジェクト単位の事前 binding（`board.config.set github_discussion`）を必須にしない。カテゴリーは設定値とし、既定は General。ユーザーが手で Discussion を作る作業を無くす（検証方法：原典 AC-R4）。
- **AC-013**: GraphQL の予算の範囲で動くこと。話題数の上限と、超えたときの挙動を定める（検証方法：原典 AC-R5）。

## 非機能要件

なし（原典に独立した非機能要件の節はない。帯域の見積もりは設計節の実測値を参照）。

## 依存仕様

- coordination-domain（#1974。Board のドメイン契約の owner）

関連する既存 Issue: #4686（ローカル Board の読み出しが毎 tick 失敗している。AC-004 の動機）、#2963（Board remote provider。remote-sole 設計で not planned。本仕様への引き継ぎ範囲の切り分けは #2963 側の再判定で扱う）。

## 設計

原典の実測（2026-09-30、PM 計測）: Discussions を一切使っていない時点で GraphQL は 1120/5000 点を消費しており、現在の Board は 500 件で上限に達している。本日の Board の内訳は status が 1 日数百件、decision が十数件、blocked／handoff が各数件、claim が十数件であり、status が件数のほぼ全部を占める。対象を decision／blocked／handoff に絞れば 1 日数十件となり、5000/h に対して無視できる量になる。受信境界は GitHub の authorAssociation（OWNER／MEMBER／COLLABORATOR）に限定し、cursor は全コメントの pageInfo を保持する。配送: 基底は PR #5276（2026-10-10 マージ）、話題ごとの Discussion 化は PR #5659（2026-10-16 マージ）。

## 変更履歴

- v2 r1（2026-12-07、#8149）：掲示板の正本を GitHub Discussions とする決定（2026-12-04）を反映し、前提を変更。対象外から「remote-sole の正本にする設計」を外した。FR-001・FR-003・FR-010 の読み替えは未整理（変更注記）。
- v1 r1（2026-12-04）：初版。Issue #4833 から転記（#8148 第13弾）。転記時に FR-001〜FR-010 を付番。
