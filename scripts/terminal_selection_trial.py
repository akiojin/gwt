"""Trial only: print where the viewport was before the drag and after the draft."""
import sys, pathlib
p = pathlib.Path(sys.argv[1]) / "crates/gwt/playwright/tests/pm-terminal-rendering.spec.ts"
s = p.read_text()
a = '  const box = (await screen.boundingBox())!;\n  await page.mouse.move(box.x + 4, box.y + box.height / 2);\n'
assert s.count(a) == 1
s = s.replace(a, '  const trial0 = await metrics(page);\n' + a)
b = '  expect(before.selection.length).toBeGreaterThan(0);\n'
assert s.count(b) == 1
s = s.replace(b, '  console.log(`TRC drag=${trial0.viewportY} after=${before.viewportY} base=${before.baseY} rows=${trial0.rows}/${before.rows} divs=${before.selection.length}`);\n' + b)
p.write_text(s)
