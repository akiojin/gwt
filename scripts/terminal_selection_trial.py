"""Trial only: record what clears the terminal selection."""
import sys, pathlib
root = pathlib.Path(sys.argv[1])
def patch(path, pairs):
    p = root / path
    s = p.read_text()
    for a, b in pairs:
        assert s.count(a) == 1, (path, a, s.count(a))
        s = s.replace(a, b)
    p.write_text(s)
patch("crates/gwt/web/vendor/xterm/xterm.mjs", [(
    "clearSelection(){this._model.clearSelection(),",
    "clearSelection(){(globalThis.__cl||=[]).push(Math.round(performance.now())+' '+new Error().stack.split('\\n').slice(2,9).map(l=>l.trim().replace(/https?:[^ )]*\\//,'')).join(' < ')),this._model.clearSelection(),")])
patch("crates/gwt/playwright/tests/pm-terminal-rendering.spec.ts", [(
    '  const box = (await screen.boundingBox())!;\n  await page.mouse.move(box.x + 4, box.y + box.height / 2);\n',
    '  const trial0 = await metrics(page);\n  const box = (await screen.boundingBox())!;\n  await page.mouse.move(box.x + 4, box.y + box.height / 2);\n'),
  ('  const cdp = await page.context().newCDPSession(page);\n  for (const draft of ["に", "にほ", "にほん"]) {',
   '  const t1 = await page.evaluate(() => { (window as any).__cl0 = (globalThis as any).__cl?.length ?? 0; return Math.round(performance.now()); });\n  const cdp = await page.context().newCDPSession(page);\n  for (const draft of ["に", "にほ", "にほん"]) {'),
  ('  const before = await state();\n',
   '  const before = await state();\n  const cleared = await page.evaluate(() => ((globalThis as any).__cl ?? []).slice((window as any).__cl0));\n  console.log(`TRC ${before.selection.length ? "ok" : "LOST"} drag=${trial0.viewportY}/${trial0.rows} after=${before.viewportY}/${before.rows} base=${before.baseY} focused=${before.focused}` + (cleared.length ? ` t1=${t1} cleared: ${cleared.join(" ;; ")}` : ""));\n')])
