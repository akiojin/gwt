---
name: gwt-register-issue
description: Use when registering new work without an existing GitHub Issue owner.
---

## When to use

Normalize a new request, search for an existing owner, and choose plain or design-required registration. Existing Issues proceed through [gwt-execute](../gwt-execute/SKILL.md).

## Completion

Return one owner and its next action. Preserve duplicate checks, Spec Status routing, canonical issue mutations, autonomous eligibility rules, and create → edit → roundtrip verification for design-required artifacts. In a project that keeps specs as files, a design-required registration is complete when the spec file passes the registration checks and its pull request exists.

## References

- Before owner selection, registration, labels, or body persistence: [workflow](references/workflow.md).
- Before registering a design in a project that keeps specs as files: [spec file registration](references/spec-file.md).
- For the constraint review: [router audit](references/router-audit.md).
