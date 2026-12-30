# Spec file registration

Use this reference when the project keeps its specs as files
(`specs/<area>/<id>.md`). The project's own spec-management spec (for example
`specs/core/spec-management.md`) is the authority for the format. Read it
first; where it differs from this reference, the project spec wins.

## What changes from Issue registration

- The owner is a file, not a SPEC Issue. There is no
  `issue.spec.create` / `issue.spec.edit` / roundtrip step.
- The identity is a spec ID chosen at registration, not a GitHub Issue
  number.
- Registration is a pull request. It is confirmed when the pull request is
  merged, not when it is created.
- Acceptance criteria carry no checkboxes. Progress is tracked on the
  implementation Issues created after the merge.

## Workflow

1. Run the duplicate search over the existing spec files as well as Issues
   (`gwt-search` with `scopes:["specs"]`, plus a search of `specs/` for the
   same behavior). Then run `spec.similar` with the title and the purpose of
   the draft: it names the nearest spec files. When a spec file already owns
   the behavior, change that file instead of adding a new one. When none does,
   name each similar one in the new file, by its ID, and say where the line
   between the two is.
2. Choose the area (the folder under `specs/`) and the spec ID.
   - The ID is unique across the whole repository, equals the file name
     without `.md`, and never changes or gets reused, even after the spec is
     retired. Confirm that no file under `specs/` already declares it.
   - Prefer an existing area. Ask the user before creating a new area.
3. Write the file from the template below. A new spec starts at `version: 1`,
   `revision: 1`, `status: current`.
4. Number the criteria. `FR-001`, `AC-001`, `NF-001` start at one within the
   file. Never renumber: a new criterion takes the next unused number.
5. Run the registration checks below. Fix every failure before going on. Do
   not open a pull request for a file that fails them.
6. Commit the file on the branch this session was launched on (do not create
   or switch branches) and create the pull request through `gwt-manage-pr`.
   - In `akiojin/gwt`, passing all required CI checks is the sole merge
     condition for spec pull requests. No separate reviewer approval is
     required. Covered PRs merge automatically when those checks pass.
   - The `akiojin/gwt` Auto Merge PR workflow only enables auto-merge for
     PRs by `akiojin` and `dependabot[bot]`. Leave enablement to repository
     automation. Use `gwt-manage-pr` to confirm
     that automation covers the pull request. If no automation covers it,
     report the PR and its CI status to a maintainer and stop.
   - In other repositories, follow the project's own approval and
     auto-merge rules for spec pull requests.
   - Keep the pull request to spec files. Do not mix implementation changes
     into it.
   - Explain the choice of spec ID and area in the pull request body.
     Neither can change after the merge.
7. Return the spec ID, the file path, the pull request number, and the next
   step in the current user's language. The next step after the merge is the
   breakdown of the changed criteria into implementation Issues, each pinned
   to the spec ID, version, and commit SHA.
   - Each implementation Issue takes its criteria on with one body line:
     `Spec: specs/<area>/<spec-id>.md FR-001, FR-004〜FR-006`. This line is the
     record of the responsible Issue: gwt shows progress from it, and a SPEC
     Issue closes as completed only when every new or changed criterion has
     exactly one such Issue.

## Changing an existing spec file

Use the same pull request path. Keep the ID and the criteria numbers. Raise
`version` for a change in meaning and `revision` for an editorial fix, as the
project's spec-management spec defines them, and add one line to the change
history that names the reason.

Never delete a numbered line. Mark a retired rule 廃止済み and keep its text.
For a number that was given by mistake, or that moved to another spec, leave
`- **FR-012**: 欠番（<reason>）` in its place. In `akiojin/gwt` the required
spec check compares a pull request with its target branch and refuses a lost,
repeated or misplaced number, a version that did not go up and a deleted file.
Take in the target branch, then run it before the push: `node scripts/validate-specs.mjs --base origin/develop`.

## Template

The front matter keys and the headings below are the fixed set used by gwt's
own `specs/`. Keep the order. Write the content in the language the project's
specs use.

```markdown
---
id: <spec-id>
title: <one-line title>
area: <area>
version: 1
revision: 1
status: current
depends_on: []
issues:
  - <related Issue number>
supersedes_issues: []
---

## 目的と対象範囲

<Why this spec exists and what it covers.>

## 対象外

- <What this spec deliberately does not cover.>

## 用語

- **<term>**：<definition>

## 振る舞い

<The behavior, as numbered steps or scenarios.>

## 機能要件

- **FR-001**: <one verifiable requirement>

## 受け入れ基準

- **AC-001**: <one verifiable outcome>（検証方法：<how it is verified>）

## 非機能要件

<Numeric targets with their measurement conditions, or the single word なし.>

## 依存仕様

- <spec-id>：<what this spec relies on>

## 変更履歴

- v1 r1（<YYYY-MM-DD>）：初版。根拠：<decision or Issue>
```

An optional `## 設計` section may sit between `## 依存仕様` and `## 変更履歴`
for the current plan, data model, and contracts. Research notes, quickstarts,
and task lists do not belong in the file.

## Registration checks

Run these before the pull request. They are the registration-time half of the
verification; the project's CI spec validation, when it exists, is the merge
gate and is not replaced by this list.

- The file path is `specs/<area>/<id>.md`, and `id` and `area` in the front
  matter match the path.
- No other file under `specs/` declares the same `id`.
- The front matter has all nine keys: `id`, `title`, `area`, `version`,
  `revision`, `status`, `depends_on`, `issues`, `supersedes_issues`.
  `version` is on its own line. `supersedes_issues` is a list.
- Every entry in `depends_on` is the `id` of an existing spec file.
- All nine fixed headings are present, in order.
- `## 機能要件` has at least one `FR-` line. Criteria IDs are unique within
  the file.
- `## 受け入れ基準` has no `- [ ]` checkboxes, and every criterion says how
  it is verified.
- `## 非機能要件` has numeric targets with measurement conditions, or says
  なし.
- `## 変更履歴` has an entry for the version and revision in the front
  matter.
- No `[NEEDS CLARIFICATION]` marker remains.
- The file passes the project's Markdown lint.

## Common mistakes

- Creating a SPEC Issue as well as the file. One design has one owner.
- Reusing the Issue-store body (`## 背景`, `## 成功基準`, checkbox criteria).
  Move the verification command of a success criterion into the
  `検証方法` of the matching acceptance criterion.
- Renumbering criteria to close a gap.
- Treating the created pull request as a confirmed spec. Implementation
  starts from the merged file.
