// What scripts/run-live-visual-tests.mjs is asked to run, and the browser
// evidence of its runs added up. Apart from the runner so that both can be
// tested without a gwt.

const single = name => new RegExp(`^--${name}(?:=(.*))?$`);

// `verify.run` puts its own options after the command it was given, with or
// without a `--` before them. A theme is a Playwright project, and each one
// runs apart with a gwt of its own; without one it is the dark theme. The
// runner reads its verdict from the JSON report, so a reporter that is asked
// for is added to it and does not take its place.
export function plan(argv) {
  const split = argv.indexOf("--"), own = split < 0 ? argv : argv.slice(0, split);
  // Before the separator a word without dashes is a spec file, so an option
  // there carries its value in the same word.
  own.forEach((arg, index) => {
    const alone = arg.startsWith("--") && !arg.includes("="), next = own[index + 1];
    if (alone && ((next !== undefined && !next.startsWith("--")) || single("(?:project|reporter)").test(arg))) {
      throw new Error(`${arg}: write ${arg}=value, or put it after --`);
    }
  });
  const passed = [...own.filter(arg => arg.startsWith("--") && !arg.startsWith("--shard=")), ...(split < 0 ? [] : argv.slice(split + 1))];
  const [part, parts] = (own.find(arg => arg.startsWith("--shard="))?.slice(8) ?? "1/1").split("/").map(Number);
  const projects = [], reporters = ["json"], options = [];
  for (let index = 0; index < passed.length; index++) {
    const project = single("project").exec(passed[index]), reporter = single("reporter").exec(passed[index]);
    const value = (project ?? reporter)?.[1] ?? ((project ?? reporter) ? passed[++index] : undefined);
    if ((project ?? reporter) && !value) throw new Error(`${(project ?? reporter)[0]} needs a value`);
    if (project) projects.push(value);
    else if (reporter) reporters.push(...value.split(",").filter(name => name !== "json"));
    else options.push(passed[index]);
  }
  return { wanted: own.filter(arg => !arg.startsWith("--")), part, parts, options,
    projects: projects.length ? [...new Set(projects)] : ["chromium-dark"], reporter: `--reporter=${[...new Set(reporters)].join(",")}` };
}

// The report that `verify.run` reads is one file, and each Playwright run
// writes one. A run that left none leaves the sum without a pass.
export function sum(reports) {
  const total = { chromium_dark_passed: 0, chromium_light_passed: 0, failed: 0, status: reports.length ? "passed" : "missing" };
  for (const report of reports) {
    if (!report) { total.status = "missing"; continue; }
    for (const key of ["chromium_dark_passed", "chromium_light_passed", "failed"]) total[key] += report[key];
    if (report.headed_launches) total.headed_launches = (total.headed_launches ?? 0) + report.headed_launches;
    if (report.status !== "passed" && total.status === "passed") total.status = report.status;
    for (const key of ["artifacts", "diagnostics"]) if (report[key]) (total[key] ??= []).push(...report[key]);
  }
  return total;
}
