#!/usr/bin/env node
// The parts a release ships, as one CycloneDX JSON file (Issue #9159): the Rust
// crates linked into gwt and gwtd on the released platforms, the npm packages
// bundled into the GUI, and the scripts vendored under crates/gwt/web/vendor.
// Development, test and build-script dependencies are not shipped, so they are
// not listed.
//
// Usage: node scripts/release_sbom.mjs --version <release version> --out <file>
import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { parseArgs } from "node:util";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("..", import.meta.url));
// The build-gwt matrix of .github/workflows/release.yml.
export const TARGETS = [
  "x86_64-unknown-linux-gnu",
  "aarch64-unknown-linux-gnu",
  "x86_64-apple-darwin",
  "aarch64-apple-darwin",
  "x86_64-pc-windows-msvc",
];

const component = (type, name, version, license) => ({
  type: "library",
  name,
  version,
  purl: `pkg:${type}/${name.replace("@", "%40")}@${version.replaceAll("+", "%2B")}`,
  licenses: [{ expression: license.replaceAll("/", " OR ") }],
});

/** Crates reachable from `gwt` through normal dependencies, without our own. */
export function shippedCrates(metadata) {
  const packages = new Map(metadata.packages.map((entry) => [entry.id, entry]));
  const nodes = new Map(metadata.resolve.nodes.map((entry) => [entry.id, entry]));
  const members = new Set(metadata.workspace_members);
  const queue = [...members].filter((id) => packages.get(id).name === "gwt");
  if (!queue.length) throw new Error("cargo metadata has no gwt package");
  const seen = new Set(queue);
  while (queue.length) {
    for (const dep of nodes.get(queue.pop()).deps) {
      if (seen.has(dep.pkg) || !dep.dep_kinds.some((entry) => entry.kind === null)) continue;
      seen.add(dep.pkg);
      queue.push(dep.pkg);
    }
  }
  return [...seen].filter((id) => !members.has(id)).map((id) => {
    const { name, version, license } = packages.get(id);
    if (!license) throw new Error(`${name}@${version}: no license in its manifest`);
    return component("cargo", name, version, license);
  });
}

/** Locked npm packages that are not development-only. */
export function bundledPackages(lock) {
  return Object.entries(lock.packages)
    .filter(([path, entry]) => path && !entry.dev && !entry.devOptional)
    .map(([path, entry]) => component("npm", path.split("node_modules/").at(-1), entry.version, entry.license));
}

/** A vendored script names its package and version in its header. */
export function vendoredScript(path, text) {
  const header = text.slice(0, 600);
  const npm = /\/npm\/((?:@[\w.-]+\/)?[\w.-]+)@(\d[\w.-]*)\//.exec(header);
  const license = /@license ([\w.-]+)/.exec(text)?.[1];
  if (npm && license) return component("npm", npm[1], npm[2], license);
  const highlight = /Highlight\.js v(\d[\w.-]*)[\s\S]*?License: ([\w.-]+)/.exec(header);
  if (highlight) return component("npm", "highlight.js", highlight[1], highlight[2]);
  throw new Error(`${path}: its header names no package, version and license`);
}

function vendoredScripts(root) {
  const dir = join(root, "crates/gwt/web/vendor");
  return readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile() && /\.m?js$/.test(entry.name))
    .map((entry) => join(entry.parentPath, entry.name))
    .map((path) => vendoredScript(relative(root, path), readFileSync(path, "utf8")));
}

export function sbom(version, components) {
  const unique = new Map(components.map((entry) => [entry.purl, entry]));
  return {
    bomFormat: "CycloneDX",
    specVersion: "1.6",
    version: 1,
    metadata: { component: { type: "application", name: "gwt", version } },
    components: [...unique.values()].sort((a, b) => (a.purl < b.purl ? -1 : 1)),
  };
}

function main() {
  const { values } = parseArgs({ options: { version: { type: "string" }, out: { type: "string" } } });
  if (!values.version || !values.out) throw new Error("--version and --out are required");
  // Not --locked: a candidate stamps its own version into Cargo.toml, so the
  // workspace's own entries in Cargo.lock differ from it.
  const metadata = JSON.parse(execFileSync("cargo", [
    "metadata", "--format-version", "1", ...TARGETS.flatMap((target) => ["--filter-platform", target]),
  ], { cwd: repo, encoding: "utf8", maxBuffer: 1 << 30, stdio: ["ignore", "pipe", "inherit"] }));
  const lock = JSON.parse(readFileSync(join(repo, "crates/gwt/web-react/package-lock.json"), "utf8"));
  const crates = shippedCrates(metadata);
  const frontend = [...bundledPackages(lock), ...vendoredScripts(repo)];
  if (!crates.length || !frontend.length) throw new Error("no shipped parts found");
  writeFileSync(values.out, `${JSON.stringify(sbom(values.version, [...crates, ...frontend]), null, 2)}\n`);
  console.log(`${values.out}: ${crates.length} crates, ${frontend.length} frontend parts`);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  try {
    main();
  } catch (error) {
    console.error(`release SBOM: ${error.message}`);
    process.exitCode = 1;
  }
}
