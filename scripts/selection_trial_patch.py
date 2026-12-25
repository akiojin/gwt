import sys

path = sys.argv[1] + "/crates/gwt/playwright/tests/kanban.spec.ts"
text = open(path).read()
head, body = text.split("reversed detail completion keeps the last clicked row", 1)


def swap(source, old, new):
    assert source.count(old) >= 1, old
    return source.replace(old, new, 1)


if "detailDelayPlan: [400, 50]" in body:
    body = swap(body, "detailDelayPlan: [400, 50]", "detailDelayPlan: [0, 400, 50]")
    body = swap(
        body,
        "      const first = SELECTION_FIRST_NUMBER + 3;",
        "      await clickKnowledgeRow(page, SELECTION_FIRST_NUMBER + 12);\n"
        "      await page.waitForFunction(() => window.__kbFixture.deliveredDetails === 1);\n"
        "      const first = SELECTION_FIRST_NUMBER + 3;",
    )
    body = swap(body, "expect(result.deliveredDetails).toBe(2)", "expect(result.deliveredDetails).toBe(3)")
body = swap(
    body,
    "expect(result.secondSettleMs).toBeLessThan(SELECTION_P95_BUDGET_MS);",
    'console.log("SEL " + JSON.stringify([surface.label, Math.round(result.secondSettleMs * 10) / 10, Math.round(result.clickMs * 10) / 10]));',
)
body = swap(
    body,
    "rowB.click();",
    "const clickStarted = performance.now(); rowB.click(); window.__clickMs = performance.now() - clickStarted;",
)
body = swap(body, "        secondSettleMs,\n        frames", "        secondSettleMs,\n        clickMs: window.__clickMs,\n        frames")
body = swap(
    body,
    "      const result = await runReversedKnowledgeSelection(",
    "      const tracer = page.context().browser(); await tracer.startTracing(page, { categories: ['devtools.timeline', 'disabled-by-default-devtools.timeline'] });\n"
    "      const result = await runReversedKnowledgeSelection(",
)
body = swap(
    body,
    'console.log("SEL "',
    """const trace = JSON.parse((await tracer.stopTracing()).toString()).traceEvents; const sums = {};
      for (const event of trace) { if (event.ph !== "X" || !event.dur) continue; const row = (sums[event.name] ??= [0, 0, 0, 0]); row[0] += 1; row[1] += event.dur / 1000; row[2] = Math.max(row[2], event.dur / 1000); row[3] = Math.max(row[3], event.args?.elementCount ?? event.args?.beginData?.dirtyObjects ?? 0); }
      console.log("TRC " + JSON.stringify(Object.fromEntries(Object.entries(sums).filter(([, row]) => row[1] > 3).map(([name, row]) => [name, row.map((v) => Math.round(v * 10) / 10)]))));
      console.log("SEL \"""",
)
open(path, "w").write(head + "reversed detail completion keeps the last clicked row" + body)
