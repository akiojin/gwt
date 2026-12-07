---
id: hook-forward-bridge
title: Hook Forward Bridge — CLI hook relay・session mapping・runtime event 変換
area: core
version: 1
revision: 1
status: current
depends_on:
  - gwt-cli
  - runtime-daemon
issues:
  - 2022
supersedes_issues:
  - 2022
---

# Hook Forward Bridge — CLI hook relay・session mapping・runtime event 変換

> 転記注記：出典は Issue #2022 の本文に格納された SPEC 本体（`artifact:spec`、ステータス completed、実装 PR #2609）。原典の成功基準 SC-001〜SC-005 は AC-001〜AC-005 へ、NFR-001〜NFR-003 は NF-001〜NF-003 へ対応づけた。FR-001〜FR-010 は原典 ID を保持する。原典の tasks 節と、コメント側の plan / research / data-model / contracts / quickstart は転記対象外（data-model / contracts の有効な内容は設計節へ取り込んだ）。原典は 2026-04-20 update で FR-009 / FR-010 の runtime 実装責務を SPEC-2077 へ移管しており、その旨を該当 FR に注記する。親 SPEC は #1784。

## 目的と対象範囲

gwt では、Agent ウィンドウ内の Claude Code / Codex の進捗把握に使う Hook イベントの受け取り方法が複数存在していた。Claude Code の Hook は本来 gwt GUI に届く一方、Codex は Hook protocol 自体を持たず、gwt は通知ファイルや runtime 連携を補助的に使ってきた。そのため、同一のライフサイクルイベントをどの経路から受けるかが曖昧で、重複処理や欠落が起きやすい状態だった。

本仕様は、その状態を収束させるために、**CLI が共通エントリポイントとなり、runtime daemon に HTTP forward し、daemon が GUI に runtime event を配信する** 形を定義する。

- Hook の一次窓口は **CLI** とする。
- `gwt hook <agent>` は CLI の hidden subcommand とする。
- CLI は受け取った payload を **runtime daemon (gwtd)** へ HTTP forward する。
- daemon は session 解決、state 管理、event 変換を担い、GUI には runtime event として配信する。
- Hook 以外の通知ファイル監視は **主経路ではなく補完経路** とする。

## 対象外

- runtime daemon の session state 管理・event 配信そのもの（#2077 の範囲。本仕様は FR-009 / FR-010 の runtime 実装責務を #2077 へ移管する）。
- GUI 側の表示責務（#1921 の範囲）。

## 用語

- **hook forward**：CLI が受け取った hook payload を daemon へ転送すること。
- **runtime event**：daemon が GUI へ配信する正規化されたイベント（`hook_event`）。
- **direct HTTP route**：daemon の `/runtime/hook-events` エンドポイント。
- **stdin fallback route**：pane 内で動作する CLI プロセスが daemon の stdin pipe へ書き込む経路。runtime が PTY を所有していない場合の fallback。

## 振る舞い

### US-1: CLI を Hook の一次窓口として統一できる (P0) -- completed

1. Claude Code の settings に `gwt hook claude` を設定してセッションを開始すると、Hook イベントは CLI が受け取り、daemon 経由で GUI に届く。
2. Codex 側で `gwt hook codex` が利用可能な環境で Hook を有効化すると、CLI 経由で daemon に届く。

### US-2: セッションに紐付いた Hook イベントだけを GUI に届けられる (P0) -- completed

1. runtime session が active な状態で Hook イベントが届くと、daemon は session を解決して GUI へ runtime event を配信する。
2. session 解決に失敗した Hook イベントは daemon が破棄し、GUI には届かない。

### US-3: Hook 未対応でも補完経路で進捗を拾える (P1) -- completed

1. Hook が未設定でも通知ファイルの更新が検知されると、進捗が補助的に GUI に反映される。

### エッジケース

- daemon 未起動時は CLI がエラーを返し、Hook payload は破棄される。
- 不正な JSON payload が届いた場合は CLI/daemon が検証エラーとして扱う。
- session が終了した後の Hook イベントは破棄される。
- 同一イベントが Hook と補完経路の両方から届いた場合は daemon 側で重複排除する。

## 機能要件

- **FR-001**: CLI は hidden subcommand `gwt hook <agent>` を提供し、Claude Code / Codex の Hook イベントを受け取る。
- **FR-002**: CLI は受け取った Hook payload を runtime daemon へ HTTP forward する。
- **FR-003**: daemon は Hook イベントを `runtime event` に変換し、GUI へ配信する。
- **FR-004**: daemon は session 解決に失敗した Hook イベントを破棄し、GUI に届けない。
- **FR-005**: Hook の主経路は CLI → daemon とし、通知ファイル監視は補完経路に限定する。
- **FR-006**: CLI は Hook イベントの送信元 agent (`claude` / `codex`) を明示的に保持する。
- **FR-007**: daemon は Hook payload を検証し、不正な入力を GUI へ伝播させない。
- **FR-008**: GUI は Hook イベントを直接受け取らず、runtime event 経由でのみ受け取る。
- **FR-009**: daemon は Hook イベントを session state に反映し、必要に応じて状態遷移を発生させる（注記：2026-04-20 update で runtime 実装責務は SPEC-2077 へ移管。本仕様は hook relay と変換契約のみを所有する）。
- **FR-010**: daemon は Hook と補完経路の重複イベントを排除し、二重表示を防ぐ（注記：FR-009 と同じく runtime 実装責務は SPEC-2077）。

## 受け入れ基準

- **AC-001**: `gwt hook claude` / `gwt hook codex` が CLI から実行できる（原典 SC-001）。
- **AC-002**: Hook イベントが daemon 経由で GUI の runtime event として届く（原典 SC-002）。
- **AC-003**: session 未解決の Hook イベントが GUI に表示されない（原典 SC-003）。
- **AC-004**: Hook 未設定時でも補完経路で基本的な進捗が表示される（原典 SC-004）。
- **AC-005**: 重複イベントが二重に表示されない（原典 SC-005）。

## 非機能要件

- **NF-001**: Hook イベントの forward は Agent 操作をブロックしない（原典 NFR-001）。
- **NF-002**: Hook の主経路と補完経路は責務が明確に分離され、重複実装を持たない（原典 NFR-002）。
- **NF-003**: daemon 未起動時でも CLI 側が明示的なエラーを返し、無言で失敗しない（原典 NFR-003）。

## 依存仕様

- gwt CLI（`gwt-cli`、#1942）：`gwt hook` のエントリポイントと Agent session metadata の owner。
- ランタイムデーモン（`runtime-daemon`、#2077）：session state 管理と event 配信の owner（FR-009 / FR-010 の移管先）。
- エージェント管理（#1921、未転記）：GUI 表示の owner。

## 設計

原典の data-model / contracts に基づく契約（有効な内容のみ取り込み）：

### Forward request の契約

- CLI は hook payload を JSON で受け取り、daemon へそのまま転送する。CLI 側で hook payload の意味解釈は行わない。
- forward 先は次の 2 経路のいずれか：
  - **direct HTTP route**：daemon の `/runtime/hook-events` エンドポイント（`runtime-event.v1`）。
  - **stdin fallback route**：pane 内で動作する CLI プロセスが daemon の stdin pipe へ書き込む（runtime が PTY を所有していない場合の fallback）。

### Session mapping

- daemon は受信した hook event を session へ解決する。解決キーは agent 種別と session 識別子であり、解決できない event は破棄する。

### Runtime event 変換

- daemon は hook event を runtime event（`hook_event`）へ変換し、session state へ反映したうえで GUI へ配信する。GUI は hook payload の生形式を知らない。

### 補完経路

- 通知ファイル監視は hook の代替ではなく補完であり、hook と同じ進捗を重複表示しないよう daemon 側で排除する。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2022 から転記。2026-05-10 の completion reconciliation で CLI hook entry・daemon forward・session 解決と破棄・runtime event 変換・GUI 表示・重複排除・通知ファイル補完経路・契約テストが検証済み。2026-04-20 の runtime 分割（#2077）で FR-009 / FR-010 の実装責務が移管された旨を注記した。
