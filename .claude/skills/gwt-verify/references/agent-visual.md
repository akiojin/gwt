## Agent Visual Check

In every project, gwt's own browser verification runs headless:
`gwt-verify` has no `--headed` flag, gwtd never adds `--headed`, and the
`GWT_HEADED_E2E` opt-in is retired and has no effect. The names
`headed_e2e_commands`, `GWT_HEADED_E2E_REPORT`, `Headed Evidence: CI`,
`Agent Visual Check: pending (CI headed)` and
`webview-headed-<run-id>-<attempt>` stay as they are, because installed gwt
versions and stored records use them.

In the gwt repository every Playwright run is headless only, in CI and on a
workstation, including live-backend suites and measurements. Headless means
the real browser launch mode; a virtual display (Xvfb) or a window moved off
screen does not count. There, a request for a window is
refused before a browser starts, by name: the switches `--headed`, `--debug`,
`--ui`, `--ui-host`, `--ui-port` and the variables `PWDEBUG`,
`GWT_HEADED_E2E`, `P01_HEADED`. The repository's Playwright boundary refuses
them, and `verify.run` refuses a command nominated in `headed_e2e_commands`
that carries one.
In another project its own Playwright configuration decides the browser mode:
gwtd does not refuse its command, and the reporter counts passing Chromium
tests per theme in either mode.

For a new gwt PR targeting protected `develop`, use the protected WebView CI
path after the WebView evidence workflow has landed on the base. Pass the
complete local matrix through `verify.run`, leaving `headed_e2e_commands`
unset. Create the Ready PR with these two lines in its body.

- `Headed Evidence: CI`
- `Agent Visual Check: pending (CI headed)`

The required WebView check runs headless Chromium in containers that have no
display and uploads
`webview-headed-<run-id>-<attempt>` before it waits for review. Download that
artifact from the PR's Test workflow. Confirm the run belongs to the exact PR
head. Check `report.json` for passing Chromium in both themes and zero failures,
open relevant screenshots in dark and light, and confirm the relevant test
results in the CI logs. Use retained traces to inspect action and console
events. Publish the
result through `pr.comment`. Include the reviewed artifact and image paths,
and put the following acknowledgement on its own line.

`Agent Visual Check: pass (headless CI <run-id>/<attempt>, <PR-head-SHA>)`

A CI run that started before this change accepts only the earlier `headed CI`
form, so record exactly the line that the step's log prints.

`<attempt>` is the one that produced the artifact. The WebView check waits up to
an hour for that exact acknowledgement from the PR author. If the review comes
later, record it for the same artifact and use `actions.rerun` for the failed
job: only the review job runs again, and the browsers do not. Repair any defect
before acknowledging a new head. After the check passes, update the PR body to `Agent Visual Check: pass`
and keep `Headed Evidence: CI` for subsequent pushes.

Check that the relevant tests run in the `Measure headless WebView E2E` step
in `.github/workflows/test.yml`. Live-only tests skip unless their setup is
available. Use explicit local measured evidence if CI skips the changed behavior,
the workflow is unavailable or changed by the PR, or the target is an existing
Draft or another repository.

### Explicit local measured verification

The agent's own measured browser run is evidence the **agent** produced. It is
recorded on its own line and is **never a User Verification Result** — a self-reported
"looks right" must not be readable as a human having confirmed anything.

Run it whenever a UI surface is in scope (by diff or by acceptance-aware
escalation) and the project ships a browser runner, in every launch mode:

- a real browser / WebView instance, not a DOM shim (headless in the gwt repository)
- both `dark` and `light` themes
- zero console errors and zero page errors
- the concrete changed behavior actually exercised, not just page load

Record the result as `Agent Visual Check: pass | fail(<reason>) | n/a (no UI
surface)`, and list the executed browser command under `Executed` so the claim
is backed by a `PASS` entry. In every launch mode this is the GUI quality bar,
so `Agent Visual Check: fail(<reason>)` — or a
UI surface in scope with no Agent Visual Check at all — makes `Overall: FAIL`.

For a UI Ready handoff, a prose `Agent Visual Check: pass` alone
is insufficient. Pass `params.headed_e2e_commands` to `verify.run`, selecting
exact strings already present in `params.commands`. Use Playwright commands
or project scripts that forward extra Playwright arguments. gwtd adds
`--trace=on` and its embedded reporter, which counts passing Chromium tests
for dark and light themes. gwtd never adds `--headed`. In the gwt repository
the reporter asks the running browser which mode it is in and counts only a
Chromium that was measured headless: a test whose browser opened a window is
counted in `headed_launches` and fails the run, and a test whose mode could
not be measured is not counted. In another project the reporter counts passing
Chromium tests per theme in either mode. Both themes must have passing executed
tests in the same fresh verification record; skipped tests, metadata claims, a
missing report, a failure or an interruption
cannot satisfy this evidence requirement. The E2E
suite remains responsible for console/page-error checks and behavior assertions.

In the gwt repository, tests that need a page in the background (native
hide/return) run headless in the full Chromium build; they are not skipped.

Its live-backend specs run through `scripts/run-live-visual-tests.mjs`. Options
that `verify.run` appends reach Playwright with or without `--`. A requested
reporter is added to the runner's own JSON report. Each requested theme
(`--project=chromium-dark`, `--project=chromium-light`) is a separate run with
its own gwt, and the evidence is summed; a run without a report fails. For
example, nominate
`node scripts/run-live-visual-tests.mjs <file>.spec.ts -- --project=chromium-dark --project=chromium-light`.

On Windows, canonical `verify.run` normalizes `pwsh` / `powershell -File`
commands to a quoted script invocation through `-EncodedCommand` and sets
PowerShell input/output encodings to UTF-8. This preserves drive colons,
spaces, `=`, and non-ASCII paths, including Japanese user profiles. Keep the
reporter argument in its canonical `--reporter=list,<path>` format. A project
PowerShell script only needs to forward remaining arguments with `@args` (or
its declared remaining-arguments array) to Playwright; do not add per-Issue
reporter token re-joining or encoding workarounds.

If a reporter argument is split and Playwright fails before tests start, such
as `Cannot find module 'C'`, treat the verification record as a wrapper defect,
not a failing application test. Preserve the failed record, repair the
canonical wrapper, and rerun `verify.run` for fresh measured evidence. A local
argument-repair wrapper does not establish that the canonical defect is fixed.
