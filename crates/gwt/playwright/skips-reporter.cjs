// A browser test that skips itself looks like one that passed. Every test the
// suite skips is written in elsewhere.json, with the check that runs it or why
// none does. A run whose skips differ from it fails.
const { readFileSync } = require("node:fs");
const { basename, join } = require("node:path");

const nameOf = test => `${basename(test.location.file)} › ${test.titlePath().slice(3).join(" › ")}`;

// All that elsewhere.json names, as [file, title].
function named({ live, otherChecks, none }) {
  const of = tests => Object.entries(tests).flatMap(([file, titles]) => titles.map(title => [file, title]));
  return [...of(live), ...otherChecks.map(({ file, test }) => [file, test]), ...none.flatMap(({ tests }) => of(tests))];
}

module.exports = class SkipsReporter {
  onBegin(_config, suite) {
    this.tests = suite.allTests();
  }

  onEnd(result) {
    // A run that was cut short skipped tests for that reason alone.
    if (result.status === "interrupted" || result.status === "timedout") return undefined;
    const known = new Set(named(JSON.parse(readFileSync(join(__dirname, "elsewhere.json"), "utf8"))).map(row => row.join(" › ")));
    const ran = new Set(), skipped = new Set();
    for (const test of this.tests) (test.outcome() === "skipped" ? skipped : ran).add(nameOf(test));
    const wrong = [
      ...[...skipped].filter(name => !known.has(name)).map(name => `skipped, and not in the list: ${name}`),
      ...[...ran].filter(name => known.has(name) && !skipped.has(name)).map(name => `ran here, so take it out of the list: ${name}`),
    ];
    if (!wrong.length) return undefined;
    console.error(`\nThe skipped browser tests differ from crates/gwt/playwright/elsewhere.json:\n  ${wrong.join("\n  ")}`);
    return { status: "failed" };
  }
};
module.exports.named = named;
