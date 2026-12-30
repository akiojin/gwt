---
id: frontend-tools-alignment
title: フロントエンド型ツールの整合 — Hermes Agent・OpenCode・OpenClaw の共通要件と差分
area: core
version: 4
revision: 1
status: retired
depends_on:
  - runtime-environment-model
  - agent-distribution-routes-and-setup
issues:
  - 8149
supersedes_issues: []
---

# フロントエンド型ツールの整合 — Hermes Agent・OpenCode・OpenClaw の共通要件と差分

> 廃止の記録（2026-12-29）：オーナー決定（2026-12-25）により、Hermes Agent、OpenClaw、OpenCode は gwt の対応ツールではなくなった。本仕様は経緯の記録として残す。今も有効な契約は specs/core/tools-and-accounts.md の FR-055（前の作業が開けること、保存済みの設定と履歴を消さないこと）だけである。

## 目的と対象範囲

Hermes Agent、OpenCode、OpenClaw は、機能がほぼ同じで、主な違いは準備の方法である。3 つを 1 つのまとまりとして扱い、起動、フック、モデル、再開、使用量などの共通の要件をここに置く。ツールごとの違いは、差分の表だけに書く（オーナー指摘 2026-12-08）。

OpenClaw には専用の仕様が無かった。3 本目の単独の仕様は作らず、本仕様で埋める。

## 対象外

- Hermes Agent と OpenCode の経緯と、それぞれの受け入れ基準の記録。`specs/core/hermes-agent-alignment.md`、`specs/core/hermes-llm-endpoint-selection.md`、`specs/core/opencode-agent-alignment.md` に残す。食い違うときは、本仕様の共通の要件を先に見て、差分の表を直す。
- 本物の OpenClaw での確認。差分の表は develop `b831dddb72` のコードを読んで書いた。

## 用語

- **フロントエンド型**：接続先を差し替えられるツール。定義は `specs/core/runtime-environment-model.md` の FR-001。
- **橋渡し**：ツール独自のフックを、gwt の共通のイベントに置き換えて `gwtd hook provider-event` に渡す、生成されたファイル。

## 振る舞い

1. 利用者は、3 つのどれを選んでも、同じ手順で起動し、再開し、設定を確かめられる。
2. gwt は、作業場所の `.gwt/` の中にだけ、起動に要る設定を書く。利用者の設定ファイルは書き換えない。
3. ツールが対応していない機能は、対応しているように見せず、画面と判定の両方で「対応しない」と扱う。

## 機能要件

### 共通の要件

- **FR-001**: 起動は、ツール自身のコマンドを使う。gwt の設定の場所は環境変数で渡し、作業場所の `.gwt/<ツール名>/` に置く。
- **FR-002**: モデルは、課題の熟練度から gwt が決めて、起動の引数で渡す（specs/core/model-capability-mapping.md）。どのつなぎ先でも同じ使い方で、人はモデルを選ばない。つなぎ先は実行環境の行で決める（specs/core/runtime-environment-model.md の FR-027）。つなぎ先をまだ gwt に保存していない間は、ツール自身の設定にあるプロバイダを読み、その契約が枠で動き、熟練度に合うモデルが分かる時だけ、そのプロバイダのモデルを渡す。分からない時は何も渡さず、ツール自身の設定で動かす。gwt は利用者の設定ファイルを書き換えない（2026-12-25 のオーナー決定で、「ツール自身の設定を正とする」を置き換えた）。
- **FR-003**: フックは、橋渡しで gwt の共通のイベント（`SessionStart`、`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`Stop`）に置き換え、Claude Code や Codex と同じ判定を通す。操作の前の判定が拒否なら、理由をつけてその操作を止める。
- **FR-004**: 橋渡しは、gwtd を呼べないときや答えを読めないときは操作を止めない。gwtd が動いて確認の一部が失敗したときの扱いは、`specs/skills/managed-hooks-v2.md` の FR-122b に従い、ツールごとに変えない。
- **FR-005**: 権限確認を省く手段が無いツールは「対応しないツール」とし、`specs/core/agent-registry.md` の FR-042 に従う。
- **FR-006**: 最初の指示を渡す方法を確かめていないツールは、Issue の自動の割り当ての候補から外す。
- **FR-007**: 使用量は、公式に読み取れる手段が無い間は「不明」と表示し、推測の値を出さない。
- **FR-008**: 未導入のときと、設定が要るときの案内は、`specs/core/agent-distribution-routes-and-setup.md` の共通の仕組みで出す。
- **FR-009**: 新しいフロントエンド型ツールは、差分の表に列を 1 つ足して加える。共通の要件に合わない点があるときは、先に本仕様を改める。

### 差分

- **FR-010**: ツールごとの違いは、次の表のとおりとする。

| 項目 | Hermes Agent | OpenCode | OpenClaw |
|---|---|---|---|
| コマンド | `hermes chat` | `opencode` | `openclaw tui --local` |
| 導入 | 公式インストーラ | npm `opencode-ai` | npm `openclaw` |
| 最初の設定 | `hermes setup` | `opencode auth login` | gwt からの案内なし |
| 設定の渡し方 | `HERMES_HOME` | `OPENCODE_CONFIG_DIR` | `OPENCLAW_CONFIG_PATH`、`OPENCLAW_INCLUDE_ROOTS` |
| 認証の置き場 | 利用者の Hermes のフォルダー。起動用の場所へつなぐ | 利用者の OpenCode のデータのフォルダー。つなぎ直しは不要 | 利用者の OpenClaw の設定。未設定かどうかは調べない |
| 橋渡しの形 | シェルスクリプトと設定 | プラグイン（JavaScript） | プラグイン（TypeScript） |
| モデルの指定 | `--model`（`--provider` と組み合わせる） | `--model <プロバイダ>/<モデル>` | gwt が書く設定の `agents.defaults.model.primary` に `<プロバイダ>/<モデル>` |
| 推論の指定 | 渡さない | 渡さない | `--thinking` |
| ID を指定した再開 | `--resume <ID>` | `--session <ID>` | `--session <ID>` |
| 直前の続き | `--continue` | `--continue` | 対応しない |
| 権限確認を省く手段 | `--yolo` | 許可の設定を重ねる（`OPENCODE_CONFIG`） | なし（FR-005） |
| 最初の指示 | `--query` で渡す | 引数で渡す。自動の割り当てには使わない | 引数で渡す。自動の割り当てには使わない |
| 使用量 | 不明 | 不明 | 不明 |

## 受け入れ基準

- **AC-001**: 3 つのツールに設定済みの値から作った起動の引数と環境変数が、差分の表と一致する（FR-001、FR-002、FR-010。検証方法：`gwt-agent` の起動の自動テスト）。
- **AC-002**: 3 つのツールのフックのイベントが、同じ共通のイベントに置き換わる（FR-003。検証方法：`provider_event` の自動テスト）。
- **AC-003**: OpenClaw では、権限確認を省く判定が「対応しない」になり、Issue の自動の割り当てが飛ばして次の候補を選ぶ（FR-005、FR-006。検証方法：自動テスト）。
- **AC-004**: 3 つの使用量が「不明」と表示される（FR-007。検証方法：自動テスト）。

## 非機能要件

なし。

## 依存仕様

- `specs/core/runtime-environment-model.md`：ツールの種類。
- `specs/core/agent-distribution-routes-and-setup.md`：配布経路と導入の案内。

## 変更履歴

- v4 r1（2026-12-29、オーナー決定 2026-12-25）：意味変更。対応をやめたため、廃止にした。要件の文は変えていない。
- v3 r1（2026-12-26、#8149）：意味変更。FR-004 の例外を、管理フックの FR-122b に置き換えた。例外の元の FR-081 のうち、作業を止める部分は 2026-12-25 に廃止済みと明記されている。
- v2 r1（2026-12-25、#9052）：意味変更。モデルを課題の熟練度から gwt が渡すオーナー決定を FR-002 と差分の表に反映した。
- v1（2026-12-24、#8149）：新設。3 つを共通の要件と差分にまとめ、OpenClaw の欠けを埋めた（オーナー指摘 2026-12-08）。
