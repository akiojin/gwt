---
id: agent-color-coding
title: エージェント色分け — AgentId 既定色による 4 サーフェスの色分け表示
area: gui
version: 4
revision: 2
status: current
depends_on:
  - workspace-persistence
issues:
  - 2133
supersedes_issues:
  - 2133
---

# エージェント色分け — AgentId 既定色による 4 サーフェスの色分け表示

> 転記注記：出典は Issue #2133 の本文に格納された SPEC 本体（`artifact:spec`）。原典に ID 付きの受け入れ基準・成功基準 ID はなく、シナリオ 1〜5 を AC-001〜AC-005 へ、成功基準の 6 項目を AC-006〜AC-011 へ対応づけた。FR-001〜FR-012 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の tasks 節（Phase 0〜7）は転記対象外。
>
> 差異注記：FR-010 とシナリオ 5 が前提とする Custom agent（`CustomCodingAgent`）は、後に Issue #7026 で除去された（custom-agents-removal として転記済み）。本ファイルは原典どおり転記し、当該部分は現行製品には適用されないことをここに記録する。

## 目的と対象範囲

複数のエージェントを並列運用するとき、どの window がどのエージェントかを色で即座に識別できるようにする。色パレットの正本は `AgentId` / `AgentColor`（`crates/gwt-agent/src/types.rs`）とし、Workspace window titlebar、Window List Panel、Launch Wizard、Board の 4 サーフェスに一貫した色分けを表示する。

## 対象外

原典のスコープ外をそのまま保持する：

- Custom agent の色をユーザーが個別設定する UI（`CustomCodingAgent.color` フィールド含む）
- Board サーフェスの本格的 UI（フィルタ、検索、スレッド表示、詳細閲覧等）。本 SPEC ではリスト表示 + ドットのみ
- CLI / ANSI エスケープ経由での色表示（`gwt board show` など）
- 色テーマのユーザー設定（ライトモード / ダークモードでの色切替など）
- 既存 AgentId / AgentColor enum の拡張（新しいエージェント種別の追加や新色の追加）

## 用語

- **AgentId**：エージェント種別の識別子（Claude / Codex / Gemini / OpenCode / Copilot / Custom）。
- **AgentColor**：AgentId ごとの既定色の wire 表現。`AgentId::default_color()` が正本。
- **origin_agent_id**：Board エントリの投稿元エージェントを表す文字列。FR-012 の helper で AgentId へ正規化する。

## 振る舞い

### シナリオ 1: 複数エージェントの window 並列運用

**前提**: ユーザーが同じプロジェクトで Claude Code 2 窓 / Codex 1 窓を開いている。

**操作**: WebView で workspace を眺める。

**期待結果**:

- Claude Code の 2 窓はいずれも titlebar 左端に黄色のアクセントバーが表示される
- Codex の 1 窓は titlebar 左端にシアンのアクセントバーが表示される
- Window List Panel を開くと、各行の左端にも対応色のアクセントバーが表示される

### シナリオ 2: Launch Wizard の候補選択

**前提**: ユーザーが Launch Wizard を開き、Claude / Codex / Gemini / OpenCode / Copilot の builtin 候補行と、必要に応じて config-backed custom agent の候補行が並んでいる。

**操作**: 候補一覧を眺める。

**期待結果**:

- Claude 行の先頭に黄ドット、Codex 行の先頭にシアンドット、以下同様に 5 エージェントそれぞれの既定色ドットが表示される
- custom agent 行がある場合、その行は builtin rows の後ろに並び、先頭にグレーのドットが表示される

### シナリオ 3: Board への post 色分け

**前提**: Board に Claude / Codex / Gemini それぞれから status post が投稿されている。

**操作**: Board サーフェスを開く。

**期待結果**:

- 各エントリ行の先頭に、post した AgentId に対応する色のドットが表示される
- AgentId が不明 (`origin_agent_id` が空、または未知) なエントリはドットを表示しない

### シナリオ 4: 既存セッションの復元互換

**前提**: ユーザーが旧バージョン (agent_id 未導入の persistence) で作成した window 群を持ち、新バージョンを起動する。

**操作**: WebView を起動する。

**期待結果**:

- 永続化ファイルに `agent_id` が欠落していても panic せず起動する
- `preset.Claude` の window は黄色で復元される
- `preset.Codex` の window はシアンで復元される
- `preset.Agent` の window はアクセントバー無し (色無し) で復元される (次回エージェント起動時に `agent_id` が書き込まれる)

### シナリオ 5: Custom agent の色（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

**前提**: ユーザーが `~/.gwt/config.toml` に `CustomCodingAgent` を 2 つ定義している (例: `my-claude-wrapper`, `my-openai-shim`)。

**操作**: 両方の custom agent で window を立てる。

**期待結果**:

- 両 window とも titlebar 左端にグレーのアクセントバーが表示される (custom agent 同士の色区別はスコープ外、AGENTS.md の範囲は agent 名での識別で担保)

※ Custom agent は #7026 で除去済み（転記注記の差異注記を参照）。

## 機能要件

- **FR-001**: 色パレットの正本は `crates/gwt-agent/src/types.rs` の `AgentId` / `AgentColor` / `AgentId::default_color()` を再利用する。フロント側で別名パレットや色値マップを宣言しない
- **FR-002**: `crates/gwt/web/index.html` の `:root` に CSS 変数 `--agent-claude` / `--agent-codex` / `--agent-gemini` / `--agent-opencode` / `--agent-copilot` / `--agent-custom` を定義し、すべての色適用箇所はこの変数を参照する (色値のハードコード禁止)
- **FR-003**: Workspace window titlebar は `::before` 疑似要素または等価の手段で、左端に縦長 3–4px のアクセントバーを表示する。色は当該 window の `AgentId` の既定色（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。色を付ける窓の titlebar が無い。削除せず明記して残す）
- **FR-004**: Window List Panel の各行も同様にアクセントバーを行左端に表示する（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。Window List が無い。削除せず明記して残す）
- **FR-005**: Launch Wizard の候補行は、ラベル左に丸形ドット (約 8px) で候補 AgentId の色を表示する
- **FR-006**: Board サーフェスは本 SPEC の範囲で最小レンダリング (`BoardEntry` のリスト表示) を配線し、各エントリ行の先頭に丸形ドットで `origin_agent_id` の色を表示する
- **FR-007**: `PersistedWindowState` (`crates/gwt/src/persistence.rs`) に `agent_id: Option<String>` を追加し、serde `#[serde(default, skip_serializing_if = "Option::is_none")]` によって後方互換を保つ
- **FR-008**: window 系 `BackendEvent` DTO (`crates/gwt/src/protocol.rs`) に `agent_color: Option<AgentColor>` を追加し、フロントはその値から CSS 変数名を決定する
- **FR-009**: `LaunchWizardOptionView` (`crates/gwt/src/launch_wizard.rs:81-100`) に `color: Option<AgentColor>` を追加する
- **FR-010**: `CustomCodingAgent` にカラー設定フィールドを追加しない (custom agent は一律 Gray)。※ Custom agent は #7026 で除去済み。（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-011**: `preset.Claude` → `AgentId::ClaudeCode`、`preset.Codex` → `AgentId::Codex` の固定マッピング helper を提供する (`preset.rs`)。`preset.Agent` の具体 AgentId は永続化された `agent_id` に依存し、未指定時は色なし
- **FR-012**: `BoardEntry::origin_agent_id` (String) から `AgentId` への正規化 helper を `crates/gwt-core/src/coordination.rs` または近傍に提供し、Board レンダリングで使用する

## 受け入れ基準

- **AC-001**: シナリオ 1（複数エージェントの window 並列運用）の期待結果を満たす。（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。「window」は、エージェントのセッションの表示と読む）
- **AC-002**: シナリオ 2（Launch Wizard の候補選択）の期待結果を満たす。
- **AC-003**: シナリオ 3（Board への post 色分け）の期待結果を満たす。（廃止、2026-12-27 に明記：掲示板の画面は無くした。担当どうしの連絡は、プロジェクトのログで読む。specs/gui/board-window.md の変更注記（v9）、specs/gui/logs-window.md FR-025）
- **AC-004**: シナリオ 4（既存セッションの復元互換）の期待結果を満たす。
- **AC-005**: シナリオ 5（Custom agent の色）の期待結果を満たす。（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-006**: Claude / Codex / Gemini / OpenCode / Copilot / Custom の 6 AgentId × 4 サーフェスの組み合わせで、各色が正しく表示される（原典 成功基準）。（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓の titlebar と Window List は確かめる面に数えない）
- **AC-007**: 既存 `PersistedWindowState` (agent_id 欠落形式) の永続化ファイルから起動しても panic せず、シナリオ 4 の期待結果を満たす（原典 成功基準）。
- **AC-008**: `cargo test -p gwt-agent -p gwt` 全パス（原典 成功基準）。
- **AC-009**: `cargo clippy --all-targets --all-features -- -D warnings` 全パス（原典 成功基準）。
- **AC-010**: テストカバレッジは 90% 以上を維持 (AGENTS.md 開発品質)（原典 成功基準）。
- **AC-011**: 色覚多様性への配慮：Yellow / Cyan / Magenta / Green / Blue / Gray の組み合わせで、近接色 (Blue と Cyan) が隣接行で同時出現しても区別できることを目視確認する（原典 成功基準）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- ワークスペース永続化（`workspace-persistence`、#2020）：FR-007 が拡張する `PersistedWindowState` の owner。
- カスタムエージェント除去（`custom-agents-removal`、#7026）：FR-010 / シナリオ 5 の前提を除去した後継仕様。

## 設計

原典の関連情報：Prior art は PR #1021（2026-02-13、旧 Svelte gwt-gui で実装、#928 で撤去済み）。色の適用は CSS 変数経由に統一し（FR-002）、フロント側に色値マップを持たない。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2133 から転記。シナリオと成功基準へ AC 番号を付番し、Custom agent 除去（#7026）との差異を注記した。
- v1 r2（2026-12-08、#8149）：AC-001〜AC-004 が参照するシナリオ 1〜4 の本文を、原典（Issue #2133 の本文）どおりに戻した。v1 r1 ではシナリオ 1〜4 が 1 文に縮約され、前提・操作と期待結果の大半が欠けていた。意味の変更はない。
- v2 r1（2026-12-09、#8149）：FR-009 の参照位置を、原典（Issue #2133 の本文）どおり `crates/gwt/src/launch_wizard.rs:81-100` へ戻した（行範囲 `:81-100` が落ちていた。1 件）。ほかの FR（FR-001〜FR-008、FR-011、FR-012 は原典と同文。FR-010 は原典の文に除去済みの注記が付くだけ）は変えていない。
- v2 r2（2026-12-09、#8149）：AC-005 が参照するシナリオ 5 の本文を、原典（Issue #2133 の本文）どおりに戻した（1 文に縮約され、期待結果の「AGENTS.md の範囲は agent 名での識別で担保」が「識別は agent 名で担保」に言い換えられていた。1 件）。意味の変更はない。FR-001〜FR-012、AC-001〜AC-011 は変えていない。
- v3 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 3 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：シナリオ 5、FR-010、AC-005。文面は変えていない。
- v4 r1（2026-12-25、#7007）：意味変更。窓の titlebar と Window List の色（FR-003・FR-004）が窓とともに廃止されたことを明記し、AC-001・AC-006 に読み替えを足した。元の文面は変えていない。
- v4 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 1 件に、廃止または一部置き換えの印を付けた（AC-003）。元の文面は変えていない。
