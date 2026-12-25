"""Trial only: print every sample of the gated routes."""
import pathlib, sys
p = pathlib.Path(sys.argv[1]) / "crates/gwt/playwright/tests/route-inventory-live.spec.ts"
s = p.read_text()
a = "      const evidence = JSON.stringify([...gated, observed], null, 2);\n"
assert s.count(a) == 1
s = s.replace(a, a + """      const closes = await routeSamples(fixture.home, "route:pane.close", switchesFrom, GATE_SAMPLES);
      console.log(`TRC ${theme} pane.close p50 ${closes.p50_ms} p95 ${closes.p95_ms} samples ${(closes.samples_ms as number[]).map(v => Math.round(v)).join(",")}`);
      console.log(`TRC ${theme} all ${gated.map((route: any) => `${route.path}:${Math.round(route.p95)}/${route.budget}`).join(" ")}`);
""")
p.write_text(s)
