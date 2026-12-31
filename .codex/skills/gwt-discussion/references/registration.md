# Registration Reference

Detailed logic for the SPEC creation/update phase of gwt-discussion.

For a new SPEC owner, include `Register Spec` in the Action Bundle and
pass the title and body to the design-required mode of `gwt-register-issue`.
Use this reference for recovery or updates to an existing SPEC.

When the repository keeps its specs as files (`specs/<area>/<id>.json`, or `.md`), the
bundle is registered as a spec file through a pull request and the
`issue.spec.*` commands below do not apply. See `SPEC store` and
`references/spec-file.md` in `gwt-register-issue`.

## Prerequisites

Phase 3 runs only when Phase 1 routing produced `NEW-SPEC` and Phase 2 domain
discovery confirmed the scope is right for a SPEC.

## SPEC creation (manual / recovery path)

SPEC の作成・更新は JSON operation `issue.spec.*` で行う。
すべての要約・タイトル・更新説明は current user's language で記述する。

**重要:** `issue.spec.create` には、仕様の本文を全部渡す。題が `SPEC: ` で
始まらない時、見出しが欠けている時、`FR-` の行が無い時、番号が飛んでいる時、
`[NEEDS CLARIFICATION]` が残っている時は、Issue を作らずに、足りない所を全部
並べて断る。直してから、本文全体で作り直す。

1. JSON operation `issue.spec.create` に本文を渡して作成
2. JSON operation `issue.spec.section` で非空を必ず確認
3. 後から直す時は JSON operation `issue.spec.edit`
   (section マーカーは自動付与する。空でない section を書き換える時は、
   `issue.spec.section` の `data.sha256` を `expected_sha256` で渡す)

### コマンド

```bash
# SPEC 一覧
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"issue.spec.list","params":{}}
JSON

# SPEC 作成（構造化 JSON 推奨）
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"issue.spec.create","params":{"title":"SPEC: <説明> — <サブタイトル>","structured":true,"body":{"spec":"<structured spec body>"}}}
JSON

# SPEC 作成（既存 Markdown 断片から直接作る互換パス）
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"issue.spec.create","params":{"title":"SPEC: <説明> — <サブタイトル>","body":"<spec markdown>"}}
JSON

# SPEC セクション読み取り
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"issue.spec.read","params":{"number":123}}
JSON

"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"issue.spec.section","params":{"number":123,"section":"spec"}}
JSON

# SPEC セクション更新
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"issue.spec.edit","params":{"number":123,"section":"spec","expected_sha256":"<data.sha256 of issue.spec.section>","body":"<full body>"}}
JSON
```

注意:

- JSON envelope schema in `json_envelope.rs` をフォーマット、JSON スキーマ、入力例の正とする。
- マーカーの無い本文は、全体が `spec` section になる。

### Title convention

```text
SPEC-<Issue#>: <現在のユーザー言語での簡潔な説明> — <サブタイトル>
```

`SPEC-<Issue#>:` プレフィックスは Issue 作成後に確定する。

### Seeding rules

- Populate from the intake memo and domain model. Do not invent requirements.
- Use `[NEEDS CLARIFICATION: <question>]` for unknowns instead of guessing.
- Include ユビキタス言語 from Phase 2.
- Map user stories to the entities and BCs identified in Phase 2.
- Do not create plan or tasks at this phase.

## Post-registration

After creating the SPEC, proceed directly to Phase 4 (Clarification). Do not
stop unless the user explicitly requested register-only.

## SPEC storage

SPEC は GitHub Issue の body 内に `<!-- artifact:NAME BEGIN/END -->` マーカーで
格納される。大きなセクションは Issue comment に分割される。

ローカルキャッシュ: `~/.gwt/cache/issues/<Issue番号>/`
