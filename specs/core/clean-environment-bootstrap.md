---
id: clean-environment-bootstrap
title: "クリーン環境でブートストラップできない — 対応エージェント未導入だとPM自体が起動できず、回復入口のINSTALLも塞がれる"
area: core
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 7020
supersedes_issues:
  - 7020
---

## 目的と対象範囲

### 概要

クリーンな環境（対応エージェントが1つもインストールされていない状態）では、gwt はブートストラップできない。PM 自身がエージェント（Claude Code 等）を実行基盤とするため、エージェント未導入だと PM の起動がプリフライトのヘルスチェックで失敗し続け、プロジェクトは BLOCK のまま前に進めない。唯一の回復入口である GUI の「INSTALL」も、失敗中の PM 起動が残した pending 状態によってガードされ得る。初回セットアップの導線（ブートストラップ）が仕様として存在しないことが問題。

### 再現（実機・2026-11-10、新規 MacBook Pro / gwt v9.158.0）

1. 新規 Mac に gwt v9.158.0 をインストールし、プロジェクト（gwt リポジトリ）を開く。
2. Settings → Supported Agents は全エージェント「Not installed」（Claude Code / Codex / Grok Build / Antigravity CLI / OpenCode / OpenClaw / Hermes Agent / GitHub Copilot）。
3. PM 起動が失敗し、「Agent error」通知が表示される：

   > Claude Code hit an error: Claude Code installed runner failed its health check. Probe detail: installed executable not resolved. Install the agent manually and relaunch.; exact owner cleanup remains pending: cancelled launch cleanup requires exact reconciliation

4. タブタイトルは「RUN 0 · BLOCK 1」→ gwt 再起動と INSTALL 試行の後「BLOCK 2」へ増加。再起動しても PM は起動できない。
5. GUI の INSTALL ボタン（Settings → Supported Agents）は押下しても何も起きない（状態が変わらない）。各行には「Close all live agent panes and wait for pending agent launches before maintenance.」の注記があり、失敗中の PM 起動（pending）がメンテナンス（install/update）のガードに引っかかっている可能性がある。
6. 結局、端末側でターミナルから手動インストール（例：`npm install -g @anthropic-ai/claude-code @openai/codex`）しない限り前に進めない。これは gwt のエラー文面自身が「Install the agent manually and relaunch」と案内している経路であり、GUI 内で完結する回復手段が無い。

### コード上の事実（origin/develop 289ef8815 時点で確認）

- **PM 起動の失敗経路**：`crates/gwt-agent/src/prepare.rs:845` が未解決の実行ファイルを `HostRunnerProbeOutcome::unresolved("installed executable not resolved")` として返し、起動前ヘルスチェックで失敗する。PM も通常エージェントと同じ起動経路を通るため、エージェント未導入＝PM も起動不可、という鶏卵構造になっている。
- **メンテナンスのガード**：`crates/gwt/src/app_runtime/agent_maintenance.rs` の `agent_maintenance_rejection()`（:125〜）は、`pending_pm_launches` / `pending_pm_worktree_preparations` / `pending_launch_wizard_materializations` 等の pending が残っている間、install/update を "Close all live agent panes and wait for pending agent launches before maintenance." で拒否する。PM 起動が失敗し続け pending が残る状態では、INSTALL 側も塞がれる構造になり得る。
- **キャンセル済み起動の後片付け**：`crates/gwt/src/project_runtime/owner.rs:3812` は、キャンセルされた起動の cleanup が incarnation の完全一致を要求し、不一致なら "cancelled launch cleanup requires exact reconciliation" で Err を返す。失敗→再試行のたびにこの pending が残り続け、通知文面に露出している（BLOCK カウントの増加と符合）。
- **案内の偏り**：起動失敗時の人向けインストール案内への変換（`crates/gwt/src/app_runtime/launch_errors.rs` の `MISSING_BINARY_INSTALL_HINTS`、:40〜）は `agy` と `opencode` の2件のみ。PM の既定である Claude Code と、主要エージェントの Codex には案内が無く、生のエラー文がそのまま表示される。
- **ブートストラップの不在**：「bootstrap」という語はコード内に在るが、project index の再構築と agent 起動用プロセス種別（`ProcessKind::AgentBootstrap`）を指すもので、初回セットアップ／エージェント導入の導線を指す概念は存在しない。プロジェクトを開く前の「対応エージェントが1つも無い」状態を検出してセットアップへ誘導する仕様が無い。

### 担当レーンについて

新規の仕様・導線に触れるため Mac レーン側の領分に近い。レーン間での二重着手を避けるため、着手前に Mac 側 PM と調整すること。この Issue の起票者は VM 側 PM ループ（アビサル）で、実機の再現証拠は 2026-11-10 夜の新規 Mac セットアップ時に得たもの。

## 対象外

対象外として明記された事項はない。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

（元の Issue 本文にシナリオ・振る舞いにあたる記述はない）

## 機能要件

### 期待する仕様（対処案）

- **FR-001**: **初回セットアップ導線**（元の対処案 A）：対応エージェントが1つも検出できない場合、プロジェクトを開く／PM を起動する前に、その事実と「最低1つのエージェントのインストールが必要」であることを専用画面（またはバナー）で提示し、そこから INSTALL へ直接進めるようにする。
- **FR-002**: **INSTALL ガードの例外**（元の対処案 B）：失敗した PM 起動に由来する pending（cancelled launch の残骸）は、メンテナンス（install/update）の拒否理由から外す。少なくとも「未インストールのエージェントの初回インストール」は pending の有無にかかわらず実行できること。
- **FR-003**: **PM の未設定状態**（元の対処案 C）：PM のツール（エージェント）が未導入の間は、PM 起動をエラーとして繰り返し試行せず、「未設定（エージェント未導入）」という安定した状態として表示し、BLOCK カウントや Critical 通知を積み上げない。
- **FR-004**: **案内の網羅**（元の対処案 D）：`MISSING_BINARY_INSTALL_HINTS` 相当の人向け案内を全ビルトインエージェント（少なくとも PM 既定の Claude Code と Codex）に用意し、正確なインストールコマンドを提示する。
- **FR-005**: （任意）（元の対処案 E）gwt 本体の初回起動時にエージェント検出を行い、未導入なら A の導線を出す。
- **FR-006**: **入れた後の開始**：PM のツールが無くて始まらなかったプロジェクトでは、そのツールが入ったことを gwt が知った時に、PM が自分で始まる。gwt から入れた時は入れ終わった時、gwt の外で入れた時は、ツールの一覧を次に読んだ時とする。どのツールで動くかは、始める時に決め直す。ほかのツールが入っただけでは始めない。「自動で始める」を切ってある時は始めない。

（注記：範囲の確定（Issue #7020 のコメント「スコープ確定」2026-11-10、<https://github.com/akiojin/gwt/issues/7020#issuecomment-6770990345>）により、FR-001（対処案 A）と FR-005（対処案 E）はオーナー裁定（初回セットアップは対応エージェントが1つインストール済みであることを前提とする）で範囲外、FR-003（対処案 C）は最小形（前提未達を一度だけ静かに示し、再試行・BLOCK 加算・Critical 通知を止める）が範囲内、FR-002・FR-004 は範囲内。前提の明記と検出表示は #7022 側で扱う。付番は元の項番との対応を保つためのもので、範囲の確定状態は変えない。）

## 受け入れ基準

- **AC-001**: クリーン環境（対応エージェント未導入）で gwt を起動しプロジェクトを開くと、PM 起動エラーや Critical 通知ではなく、エージェント導入を案内する画面／状態が表示される。
- **AC-002**: その案内から GUI 内で少なくとも1つのエージェントをインストールでき、インストール完了後に PM が正常に起動する（ターミナルでの手動インストールを必須としない）。
- **AC-003**: PM 起動に失敗した直後の状態でも、ツールの一覧（specs/core/tools-and-accounts.md の FR-028）の「入れる」が pending ガードで拒否されない（拒否される場合は、解除手順が画面上で完結する）。
- **AC-004**: エージェント未導入の間、再起動や再試行で BLOCK カウントが増え続けない。
- **AC-005**: Claude Code / Codex の起動失敗時に、正確なインストールコマンドを含む人向け案内が表示される（生の probe 文面のみにならない）。
- **AC-006**: 既存環境（エージェント導入済み）での PM 起動・INSTALL・自動アップデートに回帰がない。

- **AC-007**: PM のツールが無いプロジェクトを開くと、失敗の記録や通知は増えず、PM の場所に、足りないツールの名前と入れ方が 1 回出る。始まらなかった PM の枠は残らない。そのツールを入れると、何も押さずに PM が始まる。前の会話の登録は消えない。（検証方法：自動テスト。実機は未確認）（FR-003、FR-006）

（注記：上記のスコープ確定により、AC-001・AC-002 は範囲外、AC-003〜AC-006 が有効。元の項番との対応を保つため付番は元の並びのまま行った。）

## 非機能要件

なし

## 依存仕様

関連として本文で挙げられているもの：

- #6989（PM の起動手順がフックにブロックされる問題。本件と同じく「PM の起動経路」だが、こちらは導入済み環境での境界問題で別事象）
- #7007（GUI のタスク中心再設計。本件の A はその初回導線として整合する）
- #6992（gwtd ウェッジ。owner の回復不能という点で隣接）
- #6934（owner が draining のまま reconciliation を完了しない。pending 残骸の扱いという点で隣接）

## 変更履歴

- v1 r4（2026-12-04）：ID 付番ルールを適用（対処案 A〜E に FR-001〜FR-005、受け入れ条件1〜6に AC-001〜AC-006 を付番。元は ID なし）。対応表は specs/MIGRATION.md を参照。コメント側のスコープ確定（AC 3〜6 が有効）に基づき、範囲外の項目を機能要件節・受け入れ基準節に注記した。
- v1 r1（2026-12-03）：Issue #7020 から移行（初版）
- v1 r6（2026-12-25、#8149）：設定の「Supported Agents」が無くなり、ツールの一覧に移ったので、AC-003 の呼び名を合わせた。
- v2 r1（2026-12-26、#7020）：意味変更。ツールを入れた後に PM が自分で始まることを足した（FR-006、AC-007）。
