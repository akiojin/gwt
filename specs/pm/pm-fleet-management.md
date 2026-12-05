---
id: pm-fleet-management
title: PM の実装エージェント艦隊管理 — プロセス / pane / Monitor 行の棚卸しと安全な一括整理
area: pm
version: 1
revision: 1
status: current
depends_on:
  - pm-agent
issues:
  - 4179
supersedes_issues:
  - 4179
---

# PM の実装エージェント艦隊管理 — プロセス / pane / Monitor 行の棚卸しと安全な一括整理

> 転記注記: 原典は Issue #4179 の本文格納型 SPEC（spec=本文、plan=コメント ID 5599946791）。FR-001〜FR-009 は原典 ID を保持し（FR-009 は 2026-09-12 の承認済み追加）、原典 AC-1〜AC-10 を AC-001〜AC-010 へ対応づけた（原典のチェック欄は持ち越さない）。原典の成功基準は設計節へ要約転記した。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は完了クローズし、PR #6092／#6104 で develop へ配信済み。2026-10-16 の PM Backlog 整理で #4809（孤児掃除の文面）が本 SPEC の残作業として統合された記録がある。

## 目的と対象範囲

PM は pm-agent（#3431）で「稼働 agent の観測と停止」を担うと定義されているが、艦隊（fleet）を棚卸しして整理する能力が存在しない。2026-09-09 の実運用で、PM は艦隊整理をその場で書いた shell / Python スクリプトで処理した。恒久機能が無いため、次の PM セッションは同じものをゼロから組み直す。本仕様は、agent プロセス・pane・Monitor 行の 3 母集団の対応表を 1 操作で返し、分類に基づく安全な一括 disposition とプロセス終端を提供する。

## 対象外

- 復元されるセッション数を減らすこと（#4143 の主題）。本仕様は「復元された結果を整理できる」ことに閉じる。
- GUI の入力不能そのものの解消（#4172）。本仕様は FR-007 でその状況下でも観測できることのみ要求する。
- Monitor の launch identity / slot leak / 滞留世代の正確さ（#3712 の主題）。本仕様は「艦隊の棚卸しと整理」であり、#3712 は「起動・停止・監視の正確さ」。役割が異なる。

## 用語

- **agent プロセス**: OS 上で実際に走っている `claude` / `codex` プロセス。
- **pane（window）**: gwt が描画するターミナル面。`pane.list` が返す。
- **Monitor 行**: `issue.monitor.status` の inbox 行。`launched_window_id` を持つ。
- **艦隊 (fleet)**: 上記 3 つの母集団の総体。この 3 つは一致しない（2026-09-09 の実測: agent プロセス 46〜48、pane 58〜190、Monitor が launched と認識する行は 2〜3）。

## 振る舞い

- シナリオ 1: PM が周回で「いま何が動いているか」を知りたい。1 操作で agent プロセス・pane・Monitor 行の対応表が返り、どこが不一致かが明示される。現状は 3 つの操作と自前の突き合わせが要る。
- シナリオ 2: 同一 worktree に実装セッションが複数立った。重複が検出され、claim 保持者と非保持者が区別でき、非保持者を安全に終了できる。現状は `lsof` で cwd を引いて手で数えている。
- シナリオ 3: 再起動で多数のセッションが復元され、PM は「どれが実作業中でどれが残骸か」を判断したい。CPU・最終活動・Board 投稿・owner Issue の状態から分類され、残骸だけを一括処理できる。
- シナリオ 4: PM が窓を閉じたのに agent プロセスが生き残り、worktree を編集し verification lease を奪う（#4168 の実測: 4 プロセスが窓 close 後も 1 時間以上稼働）。閉じる操作がプロセスまで終端する、または残存が検出されて PM が終端できる。
- シナリオ 5: PM が多数の窓を整理する。配信状態（owner Issue が closed / PR がマージ済み / recovery に接続済み / 不明）ごとに分類され、不明なものは保持したまま、確定したものだけが処理される。receipt が返る。

## 機能要件

- **FR-001**: 艦隊インベントリを 1 つの JSON operation で返す。各行は「agent プロセス（pid / cwd / 起動プロンプト種別 / CPU / 経過時間）」「pane（id / title / state）」「Monitor 行（issue / state / claim_id / launched_window_id）」の対応と、対応が取れない側を明示する（プロセスのみ / pane のみ / Monitor 行のみ）。
- **FR-002**: 同一 worktree に複数の agent プロセスが存在する場合を検出し、claim 保持者と非保持者を区別して返す。
- **FR-003**: 各エントリに配信状態を付す: `delivered`（owner Issue closed または PR merged）/ `recovery_connected`（owner が queue に戻っている）/ `undelivered`（未着地の obligation あり）/ `unknown`。判定根拠（Issue 状態 / PR 状態 / execution record）も返す。
- **FR-004**: 分類に基づく一括 disposition を提供する。対象は明示的な集合として渡す（state での一括指定は禁止）。各対象について receipt を返し、失敗は個別に報告する。`unknown` を含む集合は既定で拒否し、明示の上書きを要求する。
- **FR-005**: pane を閉じる操作が、対応する agent プロセスツリーを終端する。終端できない場合はその旨を receipt に含める（#4168）。
- **FR-006**: 窓を持たない生存 agent プロセス（orphan）を列挙し、PM が終端できる operation を提供する。現状 PM には `kill` しか無く、ユーザー承認を毎回要する。
- **FR-007**: インベントリの取得は GUI bridge が飽和していても成功すること。現状 `pane.list` は `pane_backend_unresponsive` で落ちる（#4172）ため、最も整理が必要な状況で唯一の観測手段が失われる。daemon 経路または OS 直読みの fallback を持つ。
- **FR-008**: 上記の operation は PM の権限境界を守る。実装コードを変更せず、agent の lifecycle authority を奪わない。
- **FR-009**: （承認済み追加、PM 2026-09-12）一括整理の close は選択時の Session/runtime 世代を backend で原子的に照合する。不一致は理由付き拒否とし、silent no-op や後継の停止を禁止する。旧 backend で通常 close へ fallback しない。

## 受け入れ基準

- **AC-001**: 艦隊インベントリを返す JSON operation が存在し、agent プロセス / pane / Monitor 行の対応と、対応が取れない側（プロセスのみ / pane のみ / Monitor 行のみ）を 1 回の呼び出しで返す（検証方法：原典 AC-1）。
- **AC-002**: 同一 worktree に複数の agent プロセスが存在する場合を検出し、claim 保持者と非保持者を区別して返す（検証方法：原典 AC-2）。
- **AC-003**: 各エントリに配信状態（`delivered` / `recovery_connected` / `undelivered` / `unknown`）と判定根拠が付く（検証方法：原典 AC-3）。
- **AC-004**: 明示的な対象集合に対する一括 disposition が提供され、各対象の receipt が返る。`unknown` を含む集合は既定で拒否される。state での一括指定はできない（検証方法：原典 AC-4）。
- **AC-005**: pane を閉じる操作が対応する agent プロセスツリーを終端する。終端できない場合は receipt にその旨が含まれる（検証方法：原典 AC-5）。
- **AC-006**: 窓を持たない生存 agent プロセスを列挙し終端する operation が存在する（検証方法：原典 AC-6）。
- **AC-007**: GUI bridge が応答しない状態でも AC-001 のインベントリが返る（daemon 経路または OS 直読みの fallback）（検証方法：原典 AC-7）。
- **AC-008**: AC-001 / AC-002 / AC-005 / AC-007 を回帰テストで固定する（重複セッション / 窓 close 後の残存プロセス / bridge 無応答の 3 ケース）（検証方法：原典 AC-8）。
- **AC-009**: `cargo fmt` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo test -p gwt --all-features` が通る（検証方法：原典 AC-9）。
- **AC-010**: 後継 Session・同一 Session の新 runtime の双方を拒否し、一致する対象だけを閉じる。既存 pane テスト 52 件を維持する（検証方法：原典 AC-10、FR-009 の受け入れ）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- pm-agent（#3431。本仕様の親 SPEC）

関連する既存 Issue: #3712（起動・停止・監視の正確さ、隣接）、#4168（`pane.close` / `issue.monitor.stop` が agent プロセスを終了させない。FR-005 / FR-006 の直接の原因）、#3992（window を持たない launched / launching 行の復旧経路欠如）、#4143（用済み window の全件復元）、#4172（アプリ全体の入力不能、FR-007 の背景）、#4178（自己更新後も daemon が旧バイナリのまま）。

## 設計

原典の成功基準: `cargo test -p gwt --all-features fleet` と `cargo clippy --all-targets --all-features -- -D warnings`。手動確認: 同一 worktree に 2 セッションを立て、インベントリが重複として検出すること。窓を閉じてプロセスが残る状態を作り、orphan として列挙されること。`pane.list` が応答しない状態でインベントリが返ること。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4179 から転記（#8148 第11弾）。FR-009（2026-09-12 承認済み追加）を含む統合状態を転記。
