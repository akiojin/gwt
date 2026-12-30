// One specification file, for every script that reads one
// (specs/core/spec-management.md FR-055..FR-059).
//
// A specification is `specs/<area>/<id>.json`; one of a project that began
// before is `<id>.md`. JSON is written out as the same Markdown, so a reader
// has one form to know. `crates/gwt-spec-links/src/spec_file.rs` and
// `crates/gwt-core/runtime/chroma_index_runner.py` do the same, and
// `scripts/fixtures/spec-file/` holds what the three must agree on.

export const SPEC_PATH = /^specs\/([^/]+)\/([^/]+)\.(json|md)$/;

/** The path without its ending: `x.md` and `x.json` are one specification. */
export const specName = (path) => path.replace(/\.(json|md)$/, "");

const HEADER = ["id", "title", "area", "version", "revision", "status", "depends_on", "issues", "supersedes_issues"];
const STRINGS = "a string or a list of strings";
// Half of a character pair stops every reader but this one.
const isWhole = (value) => (Array.isArray(value) ? value.every(isWhole) : value.isWellFormed());
const TEXT = [(value) => (typeof value === "string" || isStrings(value)) && isWhole(value), STRINGS];
const LINE = [(value) => typeof value === "string" && !value.includes("\n") && isWhole(value), "a string of one line"];
const LIST = [(value) => isStrings(value) && isWhole(value), "a list of strings"];
const COUNT = [(value) => Number.isInteger(value) && value >= 0, "a whole number"];
const COUNTS = [(value) => Array.isArray(value) && value.every(COUNT[0]), "a list of whole numbers"];
const RULE_ID = /^[A-Z][A-Za-z]*-[A-Za-z0-9.-]*[A-Za-z0-9]$/;
// The keys of each kind of entry, in the order they are written. The first
// says which kind it is.
const ENTRIES = {
  id: {
    id: [(value) => typeof value === "string" && RULE_ID.test(value), "a number such as FR-001"],
    title: LINE,
    source: LINE,
    status: [(value) => value === "retired" || value === "unused", '"retired" or "unused"'],
    replaced_by: LIST,
    text: TEXT,
    impl: LIST,
    verify: LIST,
    excluded: LINE,
    from: LIST,
    to: LIST,
  },
  version: { version: COUNT, revision: COUNT, text: TEXT },
  group: { group: LINE },
  item: { item: TEXT },
  text: { text: TEXT },
};
const NEEDED = { id: ["text"], version: ["text"] };
const BINDINGS = ["impl", "verify", "excluded", "from", "to"];

function isStrings(value) {
  return Array.isArray(value) && value.every((item) => typeof item === "string");
}

const isMap = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const joined = (text) => (Array.isArray(text) ? text.join("") : text);
const kindOf = (entry) => Object.keys(ENTRIES).find((kind) => kind in entry);

/**
 * A text a sentence at a time: after a 。 that no quotation or code goes on
 * from, with the brackets that close it, and after a line end. Joining the
 * parts adds nothing and loses nothing.
 */
export function sentences(text) {
  const parts = text.match(/(?:[^。\n]|。(?=[」』`]))*(?:。[）)】\]*]*\n?|\n|$)/g).filter(Boolean);
  return parts.length > 1 ? parts : text;
}

/** The one way a specification is written: this order of keys, a sentence a line. */
export function formatSpec(spec) {
  const pick = (from, keys) => Object.fromEntries(keys.filter((key) => key in from).map((key) => [key, from[key]]));
  const entry = (from) => {
    const written = pick(from, Object.keys(ENTRIES[kindOf(from)]));
    for (const key of ["item", "text"]) if (key in written) written[key] = sentences(joined(written[key]));
    return written;
  };
  const written = {
    ...pick(spec, HEADER),
    intro: spec.intro.map(entry),
    sections: spec.sections.map(({ heading, entries }) => ({ heading, entries: entries.map(entry) })),
  };
  return `${JSON.stringify(written, null, 2)}\n`;
}

const lineOf = (text, at) => {
  const before = text.slice(0, at).split("\n");
  return `line ${before.length}, column ${before.at(-1).length + 1}`;
};

/**
 * Where the text stops being JSON. `JSON.parse` names the place of some errors
 * only, so it is where the start of the text goes from cut off to wrong.
 */
function brokenAt(text) {
  const wrong = (end) => {
    try {
      JSON.parse(text.slice(0, end));
    } catch ({ message }) {
      const at = /position (\d+)/.exec(message)?.[1];
      return at === undefined ? !message.startsWith("Unexpected end") : Number(at) < end;
    }
    return false;
  };
  let [low, high] = [0, text.length];
  while (low < high) {
    const middle = (low + high) >> 1;
    if (wrong(middle)) high = middle;
    else low = middle + 1;
  }
  return wrong(low) ? low - 1 : text.length;
}

/** A key given twice in one map. Most readers silently use the second. */
function repeatedKey(text) {
  const open = [];
  for (const token of text.matchAll(/"(?:[^"\\]|\\.)*"(\s*:)?|[{}[\]]/g)) {
    if (token[0] === "{" || token[0] === "[") open.push(new Set());
    else if (token[0] === "}" || token[0] === "]") open.pop();
    else if (token[1] !== undefined) {
      const key = JSON.parse(token[0].slice(0, -token[1].length));
      if (open.at(-1).has(key)) return `${lineOf(text, token.index)}: the key "${key}" is given twice`;
      open.at(-1).add(key);
    }
  }
  return null;
}

/** What is wrong with the shape of a parsed specification, first the outermost. */
function shapeProblems(spec) {
  if (!isMap(spec)) return ["the file is not a map"];
  const problems = [];
  const check = (value, [fits, wanted], at) => {
    if (!fits(value)) problems.push(`${at} is not ${wanted}`);
  };
  const header = { version: COUNT, revision: COUNT, depends_on: LIST, issues: COUNTS, supersedes_issues: COUNTS };
  for (const key of HEADER) {
    if (!(key in spec)) problems.push(`"${key}" is missing`);
    else check(spec[key], header[key] ?? LINE, `"${key}"`);
  }
  for (const key of Object.keys(spec)) {
    if (![...HEADER, "intro", "sections"].includes(key)) problems.push(`"${key}" is not a key of a specification`);
  }
  const entries = (list, at) => {
    if (!Array.isArray(list)) return problems.push(`${at} is not a list`);
    list.forEach((entry, index) => {
      const kind = isMap(entry) ? kindOf(entry) : undefined;
      const place = `${at}[${index}]${kind === "id" ? ` (${entry.id})` : ""}`;
      if (!kind) return problems.push(`${place} is none of ${Object.keys(ENTRIES).join(", ")}`);
      for (const key of Object.keys(entry)) {
        if (ENTRIES[kind][key]) check(entry[key], ENTRIES[kind][key], `${place}.${key}`);
        else problems.push(`${place}.${key} does not belong to an entry with "${kind}"`);
      }
      for (const key of NEEDED[kind] ?? []) if (!(key in entry)) problems.push(`${place}.${key} is missing`);
    });
  };
  entries(spec.intro, "intro");
  if (!Array.isArray(spec.sections)) problems.push('"sections" is not a list');
  else {
    spec.sections.forEach((section, index) => {
      const at = `sections[${index}]`;
      if (!isMap(section) || typeof section.heading !== "string") return problems.push(`${at} has no heading`);
      for (const key of Object.keys(section)) if (key !== "heading" && key !== "entries") problems.push(`${at}.${key} is not a key of a section`);
      entries(section.entries, `${at} (${section.heading})`);
    });
  }
  return problems;
}

/** `{ spec }`, or `{ problem }` with the place when the text cannot be read. */
export function parseSpecJson(text) {
  let spec;
  try {
    spec = JSON.parse(text);
  } catch (error) {
    const place = lineOf(text, Number(/position (\d+)/.exec(error.message)?.[1] ?? brokenAt(text)));
    return { problem: `${place}: ${error.message.replace(/ in JSON at position.*$/s, "")}` };
  }
  const shape = shapeProblems(spec);
  return shape.length ? { problem: shape.slice(0, 5).join("; ") } : { spec };
}

/** What keeps a JSON specification out of the shared branch, beyond reading it. */
export function jsonProblems(text) {
  const { spec, problem } = parseSpecJson(text);
  if (problem) return [["json", problem]];
  const problems = [];
  const repeated = repeatedKey(text);
  if (repeated) problems.push(["json", repeated]);
  const wanted = formatSpec(spec);
  if (!repeated && wanted !== text) {
    const [lines, right] = [text.split("\n"), wanted.split("\n")];
    const at = right.findIndex((line, index) => line !== lines[index]);
    problems.push(["json-format", `line ${(at < 0 ? right.length : at) + 1} is not as it is written; run node scripts/format-specs.mjs`]);
  }
  for (const { heading, entries } of [{ heading: "intro", entries: spec.intro }, ...spec.sections]) {
    for (const entry of entries) {
      const kind = kindOf(entry);
      const lines = joined(entry[kind === "item" ? "item" : "text"] ?? "").split("\n");
      const short = `${heading}: "${lines[0].slice(0, 40)}"`;
      if (kind === "item" && definedCriterion(`- ${lines[0]}`)) problems.push(["criterion-form", `${short} is a numbered rule; write its number as "id"`]);
      if (kind === "text" && lines.some((line) => /^## /.test(line))) problems.push(["json-form", `${short} holds a heading; write it as a section`]);
    }
  }
  return problems;
}

/** What a rule says of itself in its keys, for a text that does not. */
function mark(entry, text) {
  // `other-spec FR-010` is named where its number is.
  const successors = (entry.replaced_by ?? []).filter((id) => !text.includes(id.split(" ").at(-1)));
  const said = /廃止|欠番|取り下げ|撤回/.test(`${entry.title ?? ""}${text}`);
  if (!entry.status || (said && !successors.length)) return "";
  const name = entry.status === "unused" ? "欠番" : "廃止済み";
  return `（${name}${successors.length ? `：後継は ${successors.join("、")}` : ""}）`;
}

/** The body of a specification as Markdown. */
export function markdownBody({ intro, sections }) {
  const out = [];
  const write = (entries) => {
    let list = false;
    for (const entry of entries) {
      const kind = kindOf(entry);
      const text = joined(entry[kind === "id" || kind === "version" ? "text" : kind]);
      const label = (key) => (key in entry ? `（${entry[key]}）` : "");
      const start = {
        id: () => `- **${entry.id}${label("title")}**${label("source")}: `,
        version: () => `- v${entry.version}${"revision" in entry ? ` r${entry.revision}` : ""}`,
        item: () => "- ",
        group: () => "### ",
        text: () => "",
      }[kind]();
      const item = start.startsWith("- ");
      if (!(item && list)) out.push("");
      const [first, ...rest] = `${text}${mark(entry, text)}`.split("\n");
      out.push(start + first, ...rest.map((line) => (item && line ? `  ${line}` : line)));
      list = item;
    }
  };
  write(intro);
  for (const { heading, entries } of sections) {
    out.push("", `## ${heading}`);
    write(entries);
  }
  return `${out.join("\n")}\n`;
}

/** The bindings a JSON specification holds, as a `.bind.yaml` would (FR-021). */
export function bindingsOf(spec) {
  const found = { spec: spec.id, criteria: {}, invariants: {} };
  for (const entry of spec.sections.flatMap(({ entries }) => entries)) {
    const keys = "id" in entry ? BINDINGS.filter((key) => key in entry) : [];
    if (keys.length) found[entry.id.startsWith("INV-") ? "invariants" : "criteria"][entry.id] = Object.fromEntries(keys.map((key) => [key, entry[key]]));
  }
  return found;
}

/**
 * A specification of either form: its header fields, its Markdown body and,
 * for JSON, `spec` as it was read. `null` when it cannot be read.
 */
export function readSpecFile(path, text) {
  if (!path.endsWith(".json")) return parseFrontMatter(text);
  const { spec } = parseSpecJson(text);
  if (!spec) return null;
  return { fields: Object.fromEntries(HEADER.map((key) => [key, spec[key]])), body: markdownBody(spec), spec };
}

// ---------------------------------------------------- the Markdown form

function unquote(value) {
  return value.trim().replace(/^(["'])(.*)\1$/, "$2");
}

/** Reads the fixed front matter keys; lists are block (`- x`) or flow (`[x]`). */
export function parseFrontMatter(text) {
  const match = /^---\r?\n([\s\S]*?)\r?\n---\r?\n/.exec(text);
  if (!match) return null;
  const fields = {};
  let key = null;
  for (const line of match[1].split(/\r?\n/)) {
    const pair = /^([A-Za-z_]+):\s*(.*)$/.exec(line);
    if (pair) {
      key = pair[1];
      const value = pair[2].trim();
      if (value.startsWith("[")) {
        fields[key] = value.replace(/^\[|\]$/g, "").split(",").map(unquote).filter(Boolean);
      } else {
        fields[key] = value === "" ? [] : unquote(value);
      }
      continue;
    }
    const item = /^\s*-\s+(.+)$/.exec(line);
    if (item && key && Array.isArray(fields[key])) fields[key].push(unquote(item[1]));
  }
  return { fields, body: text.slice(match[0].length) };
}

/** Drops fenced code blocks so examples inside them are not read as content. */
export function withoutFences(body) {
  const kept = [];
  let fence = null;
  for (const line of body.split(/\r?\n/)) {
    const mark = /^\s*(```+|~~~+)/.exec(line);
    if (mark && (fence === null || mark[1].startsWith(fence))) {
      fence = fence === null ? mark[1].slice(0, 3) : null;
      continue;
    }
    if (fence === null) kept.push(line);
  }
  return kept;
}

// A title may stand with the ID: `**FR-074（execution lifecycle）**`. The files
// moved from Issues also have `- FR-065:` without the bold.
export const CRITERION = "((?:FR|AC|NF|NFR|INV)-[A-Za-z0-9][A-Za-z0-9-]*)";
const DEFINITION = new RegExp(
  `^\\s*[-*]\\s+(?:\\*\\*${CRITERION}(?:\\s*(?:（[^*]*）|\\([^*]*\\))|\\s*[:：])?\\*\\*|${CRITERION}\\s*[:：])`,
);

/** The ID a line of a spec defines (spec-management FR-025), if it does. */
export function definedCriterion(line) {
  const match = DEFINITION.exec(line);
  return match?.[1] ?? match?.[2];
}
