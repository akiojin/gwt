---
id: resident-pm-session-restore
title: 常駐 PM の Session 復元が agent_session_id を持たず、毎回新規会話として起動する
area: pm
version: 2
revision: 2
status: current
depends_on:
  - pm-agent
issues:
  - 3966
supersedes_issues:
  - 3966
---

# 常駐 PM の Session 復元が agent_session_id を持たず、毎回新規会話として起動する

> 転記注記: 原典は Issue #3966 の本文格納型 SPEC（spec=本文、plan=コメント ID 5548772751）。FR-001〜FR-004 は原典 ID を保持し、原典 AC-1〜AC-5 を AC-001〜AC-005 へ対応づけた（原典のチェック欄は持ち越さない）。原典の成功基準は AC-001〜AC-005 に包含される要約として扱った。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は completed でクローズ。根本原因は原典内で確定済み（下記）。後継 PR #4128 はマージ済み。2026-09-09 PM 裁定で T-11（実機再起動後の PM 会話継続の手動確認）は close 条件に含めないことが確定している。

## 目的と対象範囲

常駐 PM（SPEC #3431）の FR-003 は「PM の死亡・クラッシュは既存 resume 機構で自動復旧し、会話履歴と判断文脈を引き継ぐ」と規定している。実機ではこの FR が満たされていない。gwt を再起動すると PM ペインは復元されるが、PM はまっさらな新規会話として起動しており、進行中の調査・決定済みの優先順位・未解決のエスカレーションの文脈が一切引き継がれない。自動更新によるプロセス再起動でも PM の判断履歴が毎回失われ、同じ調査をやり直すことになる。本仕様は、PM Session の復元で resume ハンドル（`agent_session_id`）を正しく永続化・復元する契約を定める。

根本原因（原典 AC-1 で確定、2026-09-05 実測）: PM 固有ではない。Windows 上の Claude Code ペイン全体で managed hook が一度も `gwtd` を起動していない。`managed_hook_shell()` が Windows で `HookShell::PowerShell` を返し、生成される hook command が PowerShell 形式になるが、Claude Code は Windows でも hook command を POSIX shell（Git Bash）経由で実行するため、PowerShell 変数が外側 shell で空文字へ展開され `CommandNotFoundException` になる。例外はスクリプトブロック内で起きるだけなのでプロセスの exit code は 0 のままで、Claude Code は `hook_success` として記録し何も表示されない。連鎖は「hook 不発火 → `sync_agent_session_id` 未実行 → `persist_agent_session_id` 未実行 → Session TOML に `agent_session_id` 無し → `exact_resume_session_id()` が None → `SessionMode::Normal` へ無言フォールバック」である。shell 選択はプラットフォームではなくターゲット（Claude / Codex）で決めなければならない（#3810 とは鏡像の関係）。#3527（provenance 未解決の legacy Session が PTY 起動前に失敗する経路）とは同根ではない。

## 対象外

- 復元経路で bootstrap prompt（`$gwt-pm`）が再付与されない問題は別 Issue #3965 が扱う。本仕様は resume ハンドルのみを対象とする（両者は同じ `launch_config_from_persisted_session` に起因するが、独立して配信可能）。
- PM の二重常駐（#3607、closed）および PM worktree 作成失敗（#3497、closed）は対象外。

## 用語

- **常駐 PM (resident PM)**: プロジェクトを開くと自動起動し、ユーザーの唯一の対話窓口として Issue 分解・優先順位付け・launch 指示・NeedsHuman ルーティングを担うエージェント（pm-agent）。
- **Session 復元 (session restore)**: gwt 起動時に、永続化された Session レコードからエージェントペインを再構築する経路。
- **resume ハンドル (agent_session_id)**: エージェント CLI 側の会話 ID。これがある場合にのみ `--resume` が付与され、前回の会話履歴と判断文脈が引き継がれる。

## 振る舞い

- シナリオ 1: ユーザーが gwt を再起動する。PM ペインが復元され、ユーザーは前回の会話の続きを PM が覚えている前提で話しかけることができる。
- シナリオ 2: gwt の自動更新でプロセスが再起動しても、PM の判断履歴が保持される。

## 機能要件

- **FR-001**: PM Session の復元時、エージェント CLI の resume ハンドル（`agent_session_id`）が存在する場合は `SessionMode::Resume` として `--resume` 付きで起動し、前回の会話を継続する。
- **FR-002**: PM Session の起動後、エージェント CLI が発行した会話 ID が Session レコードに永続化される。永続化の契機が managed hook のみに依存する場合、その hook が PM ペインで確実に発火することを保証する。
- **FR-003**: resume ハンドルを取得できなかった場合、それが観測可能である（ログまたは status に「resume 不可・新規会話として起動した」旨と理由が出る）。無言で新規会話にフォールバックしない。利用者には、PM との会話の中のその時刻の所に、始まったことと理由を残す（specs/gui/pm-conversation-home の FR-047）。
- **FR-004**: 復元のたびに `agent_session_id` を持たない Session レコードが増殖しない。

## 受け入れ基準

- **AC-001**: runtime-state managed hook が PM ペインで発火しない根本原因を特定し、Issue 本文に file:line 付きで記録する（検証方法：原典 AC-1。原典内で確定済み）。
- **AC-002**: PM Session の起動後に `agent_session_id` が Session レコードへ永続化され、TOML を読み直して当該フィールドが存在することを検証する統合テストがある（検証方法：原典 AC-2）。
- **AC-003**: `agent_session_id` を持つ PM Session の復元が `SessionMode::Resume` の launch config を生成し `--resume` を付与することを検証するテストがある（`ensure_pm_agent_events` の復元分岐を対象とする）（検証方法：原典 AC-3）。
- **AC-004**: resume ハンドルを取得できない場合に、無言で新規会話へフォールバックせず理由がログまたは status に出る（検証方法：原典 AC-4）。
- **AC-005**: 復元を繰り返しても `agent_session_id` を持たない Session レコードが増殖しないことをテストで固定する（検証方法：原典 AC-5）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- pm-agent（#3431）: 常駐 PM 本体。その FR-003 が本仕様の期待挙動のオーナー。
- 関連: #3965（復元時に bootstrap prompt が再付与されない。本仕様と同じ復元関数に起因する姉妹 Issue）、#3527（provenance 未解決の legacy Session 復元が PTY 起動前に全滅する。復元失敗の既知の主要経路）、#3846 / #3572（PM pane への hook / skill 配布が届かない経路）。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #3966 から転記（#8148 第10弾）。
- v2 r1（2026-12-08、#8149）：原典（Issue #3966 の本文）と箇条単位で照合し、切り詰められていた受け入れ基準 1 件（AC-003）の文面を原典の全文へ差し替えた（末尾の括弧書き「`ensure_pm_agent_events` の復元分岐を対象とする」が落ちていた）。追加 0 件。
- v2 r2（2026-12-26、#7007）：FR-003 に、PM との会話にも出すことを書き足した。形は specs/gui/pm-conversation-home の FR-047 が持つ。
