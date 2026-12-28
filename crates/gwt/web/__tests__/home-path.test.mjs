// project-data-directory FR-032: a folder is written the way a person writes it.
import { test } from "node:test";
import assert from "node:assert/strict";
import { setPlaceNames, shownPath } from "../home-path.js";

test("a folder that is linked in the home folder is written through its link", () => {
  assert.equal(shownPath("E:\\Workspace\\gwt"), "E:\\Workspace\\gwt", "as it is until gwt told the names");
  setPlaceNames([{ path: "C:\\Users\\dev", shown: "~" }, { path: "E:\\Workspace", shown: "~/Workspace" }]);
  assert.deepEqual(["E:\\Workspace\\gwt\\work\\issue-9", "E:/Workspace/", "C:\\Users\\dev\\notes", "C:\\Users\\dev", "E:\\Workspace-2\\gwt", "", undefined].map(shownPath),
    ["~/Workspace/gwt/work/issue-9", "~/Workspace", "~/notes", "~", "E:\\Workspace-2\\gwt", "", ""]);

  setPlaceNames([{ path: "/Users/dev", shown: "~" }, { path: "/Users/dev/deep/link", shown: "~/link" }]);
  assert.equal(shownPath("/Users/dev/deep/link/gwt"), "~/link/gwt", "the nearest name says the most");
  assert.equal(shownPath("/Users/developer"), "/Users/developer");
  setPlaceNames(undefined);
  assert.equal(shownPath("/Users/dev"), "/Users/dev");
});
