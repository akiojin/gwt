---
name: gwt-search
description: Use when searching gwt evidence or selecting a SPEC or Issue owner. Scopes are `specs` (specification files, or SPEC Issues without one), `issues` (plain Issues), `files` (project source), `files_docs` (project docs), `memory` (work-notes lessons).
---

## When to use

Search the relevant gwt corpora to establish context and avoid duplicate owners. Select only the collections needed for the question.

## Completion

Return evidence-backed candidates and their implications. Verify owner conclusions against artifacts; distinguish strict matches, semantic fallback, empty corpora, and tooling failures.

## References

- For corpus selection, gwtd/bootstrap resolution, filters, and match modes: [operations](references/operations.md).
- When interpreting output, index readiness, or empty-corpus failures: [results](references/results.md).
- For ownership preflight and useful query patterns: [query workflow](references/query-workflow.md).
- Only when an older binary lacks the canonical search operation: [legacy runner](references/legacy-runner.md).
- For the constraint review: [router audit](references/router-audit.md).
