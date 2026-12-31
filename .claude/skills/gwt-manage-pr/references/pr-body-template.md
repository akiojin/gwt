<!-- ============================================================
PR Body Template — gwt-manage-pr skill

Rules:
- REQUIRED sections: Summary, Changes, Testing, PR Readiness, Closing Issues, Related Issues, Checklist
- CONDITIONAL sections: Decided without asking, Design, Context, Risk/Impact, Screenshots, Deployment
- OPTIONAL sections: Notes
- Remove CONDITIONAL sections entirely if not applicable
- Remove all <!-- GUIDE: ... --> comments before creating the PR
- No "TODO" may remain in REQUIRED sections
============================================================ -->

## Summary

<!-- GUIDE: 1-3 bullet points. Each bullet = one sentence. Include both WHAT changed and WHY. -->

- {what changed and why}

## Changes

<!-- GUIDE: List changes grouped by file or module. Each bullet must reference a specific file/module name. -->

- `{file or module}`: {what changed}

## Testing

<!-- GUIDE: Provide reproducible steps. Include exact commands, expected output, or manual verification steps. "Tested" alone is NOT acceptable. -->

- [ ] `{command}` — {expected result}

## PR Readiness

<!-- GUIDE: Ready for review requires a releaseable slice, no known blockers, completed acceptance for this PR scope, and pre-PR verification evidence. Repair unmet gates before creating the PR. -->

- State: Ready for review
- Slice: {SPEC PRs only: the `T-…` id of the slice this PR delivers; the independent review judges that slice instead of the parent SPEC's AC. Remove this line for non-SPEC PRs.}
- Releaseable slice: {yes/no + reason}
- Known blockers: {None or list}
- Remaining acceptance: {None or list}

## Specifications

<!-- GUIDE: CONDITIONAL. Required when the project keeps spec files (`specs/<area>/<id>.json`, or `.md`) and the PR changes product code without changing a spec file. Keep one of the two forms, each on a line of its own. `spec.decision` returns the lines of this branch. Remove the section otherwise. -->

Spec: specs/{area}/{id}.md {FR-001: the code is brought in line with what the spec already says}
Spec unchanged: {the reason, in a sentence, when nothing a spec says changes}

## Design

<!-- GUIDE: CONDITIONAL. Required when the project has a design catalog (`docs/design-catalog.md`). Name each item the change applies and the test that shows it. Remove the section otherwise. -->

- {item id}: {how the change follows it, or the recorded reason for a departure} — {test}

## Decided without asking

<!-- GUIDE: CONDITIONAL. Required when `execution.status` reports `launch_route: autonomous`. One bullet for each choice you made without asking a person, in words for somebody who has not read the code: every `PM default ruling` you posted to the Board belongs here. Write `None` when there was none; a missing section reads as "did not say". A pull request can be public: leave out security details, names and secrets, and say only that one more is recorded in gwt. -->

- {what you chose}. Reason: {why}

## Closing Issues

<!-- GUIDE: Issues to auto-close when this change is released to main.
     Use "Closes #N" syntax (one per line). Write "None" if no issues to close.
     Note: develop PRs do NOT auto-close issues directly;
     the release workflow re-collects these into the Release PR.
     If an issue should close on release, it must appear here even if it is also listed below. -->

- Closes #{issue number}

## Related Issues / Links

<!-- GUIDE: Reference-only links (NOT auto-closed). Use #number or URL. Write "None" if none.
     Any #number listed only here is treated as reference-only and will not auto-close. -->

- {#issue or URL or "None"}

## Checklist

- [ ] Tests added/updated
- [ ] Lint/format passed (`cargo clippy`, `cargo fmt`, `svelte-check`)
- [ ] Documentation updated (if user-facing change)
- [ ] Migration/backfill plan included (if schema/data change)
- [ ] CHANGELOG impact considered (breaking change flagged in commit)

<!-- ============================================================
CONDITIONAL SECTIONS — Delete entire section if not applicable
============================================================ -->

## Context

<!-- GUIDE: Required if 3+ files changed or non-obvious motivation. Explain background, link tickets/incidents. -->

- {why this PR is needed — background, ticket, or incident}

## Risk / Impact

<!-- GUIDE: Required if breaking change, performance impact, or rollback needed. -->

- **Affected areas**: {components/services impacted}
- **Rollback plan**: {steps to revert or "No rollback needed"}

## Screenshots

<!-- GUIDE: Required if UI changed. Attach before/after screenshots. -->

| Before | After |
|--------|-------|
| {img}  | {img} |

## Deployment

<!-- GUIDE: Include only if special deployment steps, feature flags, or env changes needed. -->

- {deployment steps or "Standard deploy — no special steps"}

<!-- ============================================================
OPTIONAL SECTIONS — Delete if nothing to add
============================================================ -->

## Notes

<!-- GUIDE: Reviewer hints, known limitations, follow-up items. -->

- {optional notes for reviewers}
