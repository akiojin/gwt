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
  ('  await installPmBackend(page);\n  await page.setViewportSize({ width: 1920, height: 1080 });\n  await page.goto(appUrl);\n  await openPmTerminal(page);\n  const pm = page.locator(`.workspace-window[data-id="${PM}"]`);\n  const screen = pm.locator(".xterm-screen");\n  await emit(page, "terminal_snapshot", "\\x1b[H\\x1b[2J" + Array.from({ length: 200 }',
   """  await page.addInitScript(() => {
    const log = (globalThis as any).__ev = [] as string[];
    const at = () => (new Error().stack ?? "").split("\\n").slice(3, 8).map(l => l.trim().replace(/https?:[^ )]*\\//, "")).join(" < ");
    const note = (what: string, stack = false) => log.push(`${performance.now().toFixed(1)} ${what}${stack ? " @ " + at() : ""}`);
    for (const type of ["compositionstart", "compositionupdate", "compositionend", "focusin", "focusout", "mousedown", "mouseup", "beforeinput", "input", "keydown"])
      window.addEventListener(type, e => note(`${type} ${(e.target as any)?.className ?? ""} ${(e as any).data ?? ""} ${(e as any).inputType ?? ""}`, true), true);
    window.addEventListener("blur", e => { if (e.target === window) note("window blur"); });
    window.addEventListener("focus", e => { if (e.target === window) note("window focus"); });
    const proto = HTMLTextAreaElement.prototype;
    const value = Object.getOwnPropertyDescriptor(proto, "value")!;
    Object.defineProperty(proto, "value", { ...value, set(v) { note(`set value ${JSON.stringify(v).slice(0, 20)}`, true); value.set!.call(this, v); } });
    for (const name of ["focus", "blur", "select", "setSelectionRange"] as const) {
      const original = (proto as any)[name] ?? (HTMLElement.prototype as any)[name];
      (proto as any)[name] = function (...args: any[]) { note(`${name}()`, true); return original.apply(this, args); };
    }
  });
""" + '  await installPmBackend(page);\n  await page.setViewportSize({ width: 1920, height: 1080 });\n  await page.goto(appUrl);\n  await openPmTerminal(page);\n  const pm = page.locator(`.workspace-window[data-id="${PM}"]`);\n  const screen = pm.locator(".xterm-screen");\n  await emit(page, "terminal_snapshot", "\\x1b[H\\x1b[2J" + Array.from({ length: 200 }'),
  ('  const before = await state();\n',
   '  const before = await state();\n  const cleared = await page.evaluate(() => ((globalThis as any).__cl ?? []).slice((window as any).__cl0));\n  console.log(`TRC ${before.selection.length ? "ok" : "LOST"} drag=${trial0.viewportY}/${trial0.rows} after=${before.viewportY}/${before.rows} base=${before.baseY} focused=${before.focused}` + (cleared.length ? ` t1=${t1} cleared: ${cleared.join(" ;; ")}` : ""));\n  if (!before.selection.length || process.env.TRIAL_SHOW === String(info.repeatEachIndex)) console.log((await page.evaluate(() => (globalThis as any).__ev.slice(-40))).map((l: string) => `EVT ${before.selection.length ? "ok" : "LOST"} ${info.repeatEachIndex} ${l}`).join("\\n"));\n')])
