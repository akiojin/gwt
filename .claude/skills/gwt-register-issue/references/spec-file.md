# Spec file registration

Use this reference when the project keeps its specs as files
(`specs/<area>/<id>.json`; `<id>.md` in a project that began before JSON). The project's own spec-management spec (for example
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

## Read and write a spec file

A spec is long. Read and change it a rule at a time with these operations, and
never write the JSON by hand: they keep its form, give the next free number,
raise the version and write the change history.

| Operation | What it does |
| --- | --- |
| `spec.read` | `{"spec":"<id>"}` lists the headings and the rules, one line each. Add `"ids":["FR-012"]` or `"sections":["振る舞い"]` for the whole text. |
| `spec.find` | `{"text":"two words"}` names the rules of every spec that have all the words. `spec` limits it to one. |
| `spec.edit` | Changes a spec. `note` says what changed and why; it goes into the history. |
| `spec.new` | Makes `specs/<area>/<id>.json` with the fixed headings. |
| `spec.merge` | During a merge, rebase or cherry-pick, brings both sides of the specs together. |
| `spec.format` | Puts files that were changed by hand into the one form. |

`changes` of `spec.edit` and `spec.new` is a list. Each entry is one of:

- a rule that is there: `{"id":"FR-012","text":"<whole new text>"}`, or
  `{"id":"FR-012","find":"<part>","replace":"<new part>"}` for a part that
  stands there once. `title`, `source`, `status`, `replaced_by`, `impl` and
  `verify` can go with it or alone.
- a new rule: `{"section":"機能要件","text":"…"}`. The answer has its number.
  The heading tells the kind (`FR`, `AC`, `NF`); give `kind` for another.
- an entry without a number: `{"section":"用語","text":"…"}` adds one, and
  `{"section":"用語","find":"<part>","text":"…"}` or `"remove":true` changes or
  takes out the one that has the part. `kind` is `item`, `text` or `group`.

`header` changes `title`, `depends_on`, `issues`, `supersedes_issues` or the
`status` of the whole spec. `impl` and `verify` list the files that keep a
rule; a change of those alone raises nothing and needs no `note`. `"editorial":true` is for a change of words that
leaves the meaning: the revision goes up and not the version. A branch raises
the version once; later edits add to the same line of the history.

A file that is still Markdown can be read and searched the same way, and is
changed as text, in the form it has. Do not turn it into JSON on your own:
`spec.convert` is for the person who owns the project to ask for.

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
     without its ending, and never changes or gets reused, even after the spec is
     retired. Confirm that no file under `specs/` already declares it.
   - Prefer an existing area. Ask the user before creating a new area.
3. Make the file with `spec.new`: `spec` is `<area>/<id>`, `header` has the
   title and the related Issue numbers, `note` names the decision or the Issue
   it comes from, and `changes` has the entries. It starts at version 1.
4. Fill every heading (see "Headings" below). The operations number the
   criteria. Never renumber one that has landed.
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
     `Spec: specs/<area>/<spec-id>.json FR-001, FR-004〜FR-006`. This line is the
     record of the responsible Issue: gwt shows progress from it, and a SPEC
     Issue closes as completed only when every new or changed criterion has
     exactly one such Issue.

## Changing an existing spec file

Use the same pull request path, and `spec.edit`. Keep the ID and the criteria
numbers. A change in meaning raises `version`, an editorial fix `revision`, as
the project's spec-management spec defines them.

Never delete a rule. Retire it with `"status":"retired"`, with the number of
the rule that takes its place in `replaced_by`, and keep its text. For a number
that was given by mistake, or that moved to another spec, use
`"status":"unused"` with the reason as `text`. In Markdown the same is 廃止済み
in the text, and `- **FR-012**: 欠番（<reason>）` in the place of the line.

In `akiojin/gwt` the required spec check compares a pull request with its
target branch and refuses a lost, repeated or misplaced number, a version that
did not go up, a key that is there twice and a deleted file. Take in the target
branch, then run it before the push:
`node scripts/validate-specs.mjs --base origin/develop`.

## When two branches changed one spec

Take the shared branch in with a merge: a rebase brings the commits one by one,
and a later one is not told of a number that changed in an earlier one. Where a
spec file conflicts, run `spec.merge` instead of editing the conflict:

1. Without parameters, and before any other edit of those specs, it writes
   every spec that both sides changed. What only one side changed is taken, and
   the versions of `ours` go above those of `shared`. `sides` tells which commit
   is which: `shared` is the one that has more of what has landed, so it can be
   the branch you are on.
2. An entry that both sides changed is in `left`, with both texts, and its file
   is not written. Read both. Run it again with `spec` and `choices`:
   `{"FR-012":{"text":"<a text that keeps what both mean>"}}`, or `"ours"` or
   `"shared"` when one of them holds what the other says.
3. `renumbered` names the new rules of `ours` whose number `shared` took.
   Change the number in the code and texts under `named_in` that mean the rule
   of `ours`; the others may name a rule of another spec.
4. `refused` names the specs that were not brought together, with the reason.
   Mend the cause, or bring those together by hand; the others are written.
5. `git add -A` the spec files and go on with the merge.

## Headings

The fixed set used by gwt's own `specs/`, in this order. Write the content in
the language the project's specs use.

| Heading | What it holds |
| --- | --- |
| 目的と対象範囲 | Why this spec exists and what it covers. |
| 対象外 | What it deliberately does not cover. |
| 用語 | `**<term>**：<definition>` |
| 振る舞い | The behavior, as numbered steps or scenarios. |
| 機能要件 | `FR-001`: one verifiable requirement each. |
| 受け入れ基準 | `AC-001`: one verifiable outcome each, ending in `（検証方法：<how it is verified>）`. |
| 非機能要件 | Numeric targets with their measurement conditions, or the single word なし. |
| 依存仕様 | `<spec-id>：<what this spec relies on>` |
| 変更履歴 | Written by the operations from `note`. |

A Markdown spec has the same headings as `## `, the header as YAML front
matter, each rule as `- **FR-001**: <text>`, and each line of the history as
`- v1 r1（<YYYY-MM-DD>）：<what changed and why>`.

An optional 設計 section may sit between 依存仕様 and 変更履歴
for the current plan, data model, and contracts. Research notes, quickstarts,
and task lists do not belong in the file.

## Registration checks

Run these before the pull request. They are the registration-time half of the
verification; the project's CI spec validation, when it exists, is the merge
gate and is not replaced by this list.

- The file path is `specs/<area>/<id>.json`, and `id` and `area` in it match
  the path.
- No other file under `specs/` declares the same `id`, in either form.
- Every entry in `depends_on` is the `id` of an existing spec file.
- All nine fixed headings are present, in order, each with its content.
- 機能要件 has at least one `FR-` rule. Criteria IDs are unique within the
  file.
- 受け入れ基準 has no `- [ ]` checkboxes, and every criterion says how
  it is verified.
- 非機能要件 has numeric targets with measurement conditions, or says
  なし.
- No `[NEEDS CLARIFICATION]` marker remains.
- `spec.format` changes nothing in the file.

## Common mistakes

- Creating a SPEC Issue as well as the file. One design has one owner.
- Reusing the Issue-store body (`## 背景`, `## 成功基準`, checkbox criteria).
  Move the verification command of a success criterion into the
  `検証方法` of the matching acceptance criterion.
- Renumbering criteria to close a gap.
- Treating the created pull request as a confirmed spec. Implementation
  starts from the merged file.
