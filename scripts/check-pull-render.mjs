// AC-12: receiver roots may update models, but must not acquire new DOM paths.
// This is a scoped syntax guard, not a whole-program/type analysis. Only local
// named helpers and up to two hops of named imports/factory return aliases are resolved.
// Other external/dynamic calls produce findings instead
// of being silently trusted; their internals are outside this guard's scope.
// Known data API spellings are trusted. Event/subscription handlers are not
// executed here; synchronous and scheduled callbacks are followed explicitly.
// A "message" listener is a receiver root whatever its name. Only its DOM
// writes are reported: the dispatcher it delegates to has its own named root.
import { parse, Parser } from "acorn";
import jsx from "acorn-jsx";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, realpathSync, writeFileSync } from "node:fs";
import { dirname, join, posix } from "node:path";
import { fileURLToPath } from "node:url";

export const rootPattern = /^(receive|apply.*ReceiveEvent|applySchedulerStatus|applySchedulerInbox|applyProviderUsageUi)$/;
const functionPattern = /^(FunctionDeclaration|FunctionExpression|ArrowFunctionExpression)$/;
const domWrites = new Set(["innerHTML", "outerHTML", "textContent", "innerText", "className", "value", "checked", "disabled", "hidden", "scrollTop", "scrollLeft"]);
const domCalls = new Set(["append", "appendChild", "prepend", "replaceChildren", "replaceChild", "remove", "removeChild", "insertBefore", "insertAdjacentHTML", "setAttribute", "removeAttribute", "createElement", "createTextNode", "focus", "blur"]);
const dataMethods = new Set(("get set has delete clear push pop shift unshift splice slice map filter find findIndex some every reduce sort concat join includes indexOf trim toLowerCase toUpperCase toString replace split match test startsWith endsWith substring at flat flatMap getAttribute querySelector querySelectorAll").split(" "));
const callbacks = new Set(("forEach map filter find findIndex some every reduce sort flatMap then catch finally").split(" "));
const schedules = new Set(["setTimeout", "setInterval", "queueMicrotask", "requestAnimationFrame"]);
// `said` and `say` only look a sentence up (web/say.js).
const builtins = new Set(["said", "say", "String", "Number", "BigInt", "Boolean", "parseInt", "parseFloat", "isNaN", "isFinite", "Set", "Map", "WeakSet", "WeakMap", "Error", "TypeError", "AggregateError", "Date", "URL", "RegExp"]);
const pureNamespaces = /^(Math|Number|String|Array|JSON|Date|Intl|console|performance)\./;
const pureObject = /^Object\.(keys|values|entries|fromEntries|freeze|is|hasOwn|create|getPrototypeOf)$/;
const repoRoot = dirname(dirname(realpathSync(fileURLToPath(import.meta.url))));
const baselineFile = "scripts/pull-render-baseline.json";
const childNodes = node => Object.values(node).flatMap(value => Array.isArray(value) ? value : [value]).filter(value => value && typeof value.type === "string");
const property = node => node?.type === "MemberExpression" ? (node.computed ? node.property.value : node.property.name) : null;
const memberPath = node => node?.type === "Identifier" ? node.name : node?.type === "MemberExpression" ? memberPath(node.object) + "." + property(node) : "";
const fingerprint = node => createHash("sha256").update(JSON.stringify(node, (key, value) => ["start", "end", "loc", "raw"].includes(key) ? undefined : value)).digest("hex");

function bindingTargets(node) {
  if (!node) return [];
  if (["Identifier", "MemberExpression"].includes(node.type)) return [node];
  if (node.type === "ObjectPattern") return node.properties.flatMap(property => bindingTargets(property.value || property.argument));
  if (node.type === "ArrayPattern") return node.elements.flatMap(bindingTargets);
  return bindingTargets(node.type === "AssignmentPattern" ? node.left : node.type === "RestElement" ? node.argument : null);
}

function factoryHandlers(source, name) {
  if (!source) return new Map();
  const ast = parse(source, { ecmaVersion: "latest", sourceType: "module" });
  const factory = ast.body.map(node => node.declaration || node).find(node => node.type === "FunctionDeclaration" && node.id.name === name);
  const returned = factory?.body.body.find(node => node.type === "ReturnStatement" && node.argument?.type === "ObjectExpression");
  const names = new Set(factory?.body.body.filter(node => node.type === "FunctionDeclaration").map(node => node.id.name));
  return new Map((returned?.argument.properties || []).filter(node => !node.computed && node.value?.type === "Identifier" && names.has(node.value.name))
    .map(node => [node.key.name || node.key.value, node.value.name]));
}

export function scanModule(source, file, { modules, rootName, importDepth = 0 } = {}) {
  const ast = parse(source, { ecmaVersion: "latest", sourceType: "module", locations: true });
  const scopes = new WeakMap(), names = new WeakMap(), mutatedFunctions = new WeakSet(), roots = [], findings = new Map();
  const messageListeners = [], listenerRoots = new Set();
  const scope = parent => ({ parent, bindings: new Map(), models: new Set() });
  const factoryCache = new Map(), importCache = new Map(), handlerCache = new Map();
  function importedHandler(binding) {
    const source = modules?.get(binding.module);
    if (!binding.imported || !source) return null;
    const key = binding.module + ":" + binding.imported;
    if (!importCache.has(key)) {
      const ast = parse(source, { ecmaVersion: "latest", sourceType: "module" });
      const exported = ast.body.find(node => node.type === "ExportNamedDeclaration"
        && node.declaration?.type === "FunctionDeclaration" && node.declaration.id.name === binding.imported);
      // A reassigned export no longer identifies this function body. Reject
      // writes conservatively, even when a nested binding shares its name.
      const reassigned = node => (["AssignmentExpression", "UpdateExpression", "ForOfStatement", "ForInStatement"].includes(node.type)
        && bindingTargets(node.left || node.argument).some(target => target.type === "Identifier" && target.name === binding.imported))
        || childNodes(node).some(reassigned);
      importCache.set(key, exported && !reassigned(ast)
        ? { name: binding.imported, source, file: binding.module } : null);
    }
    return importCache.get(key);
  }
  function factoryBindings(factory) {
    const source = modules?.get(factory.module), key = factory.module + ":" + factory.imported;
    if (!factoryCache.has(key)) factoryCache.set(key, new Map([...factoryHandlers(source, factory.imported)]
      .map(([method, name]) => [method, { handler: { name, source, file: factory.module } }])));
    return factoryCache.get(key);
  }
  function index(node, current, parent) {
    if (node.type === "FunctionDeclaration") current.bindings.set(node.id.name, node);
    if (node.type === "ClassDeclaration" && node.id) current.bindings.set(node.id.name, null);
    if (functionPattern.test(node.type)) {
      names.set(node, node.id?.name || names.get(node) || "<callback>");
      current = scope(current);
      if (node.id) current.bindings.set(node.id.name, node);
      for (const param of node.params) for (const target of bindingTargets(param)) current.bindings.set(target.name, null);
      if (rootName ? names.get(node) === rootName : rootPattern.test(names.get(node))) roots.push(node);
    } else if (["ClassDeclaration", "ClassExpression"].includes(node.type)) {
      current = scope(current);
      if (node.id) current.bindings.set(node.id.name, null);
    } else if (node.type === "BlockStatement" || node.type === "CatchClause"
      || (["ForStatement", "ForOfStatement", "ForInStatement"].includes(node.type)
        && (node.init || node.left)?.type === "VariableDeclaration"
        && (node.init || node.left).kind !== "var")) current = scope(current);
    scopes.set(node, current);
    if (node.type === "CatchClause") for (const target of bindingTargets(node.param)) current.bindings.set(target.name, null);
    if (node.type === "CallExpression" && property(node.callee) === "addEventListener" && node.arguments[0]?.value === "message") messageListeners.push(node);
    if (node.type === "ImportDeclaration") {
      for (const specifier of node.specifiers) if (specifier.type === "ImportSpecifier") current.bindings.set(specifier.local.name,
        { imported: specifier.imported.name, module: posix.join(posix.dirname(file), node.source.value.replace(/^\//, "")) });
    }
    if (node.type === "VariableDeclarator" && node.id.type === "Identifier") {
      const fn = functionPattern.test(node.init?.type || "") ? node.init : null;
      current.bindings.set(node.id.name, fn);
      if (fn) names.set(fn, node.id.name);
      const factory = node.init?.type === "CallExpression" && resolve(node, node.init.callee.name);
      if (factory.imported === "createUiStateStore" && /(^|\/)ui-state-store\.js$/.test(factory.module)) current.models.add(node.id.name);
      else if (parent?.kind === "const" && factory.imported && factoryBindings(factory).size)
        current.bindings.set(node.id.name, { members: new Map(factoryBindings(factory)) });
    }
    if (node.type === "VariableDeclarator" && node.id.type !== "Identifier")
      for (const target of bindingTargets(node.id)) current.bindings.set(target.name, null);
    if (node.type === "VariableDeclarator" && node.id.type === "ObjectPattern" && node.init?.type === "CallExpression") {
      const factory = resolve(node, node.init.callee.name);
      for (const property of node.id.properties) if (!property.computed && property.value?.type === "Identifier") {
        current.bindings.set(property.value.name, factoryBindings(factory).get(property.key.name || property.key.value) || null);
      }
    }
    for (const child of childNodes(node)) index(child, current, node);
  }
  index(ast, scope(null));
  function resolve(node, name) {
    for (let current = scopes.get(node); current; current = current.parent) {
      if (current.bindings.has(name)) {
        const binding = current.bindings.get(name);
        return { scope: current, fn: binding?.type && !mutatedFunctions.has(binding) ? binding : null, handler: binding?.handler, members: binding?.members, imported: binding?.imported,
          module: binding?.module, model: current.models.has(name) };
      }
    }
    return {};
  }
  function invalidateMutatedControllers(node) {
    if (["AssignmentExpression", "UpdateExpression", "ForOfStatement", "ForInStatement"].includes(node.type) || (node.type === "UnaryExpression" && node.operator === "delete")) {
      for (let target of bindingTargets(node.left || node.argument)) {
        const binding = target.type === "Identifier" && resolve(node, target.name);
        if (binding.fn) mutatedFunctions.add(binding.fn);
        // Factory aliases share cached handlers; invalidate only this binding.
        if (binding.handler) binding.scope.bindings.set(target.name, null);
        while (target.type === "MemberExpression") target = target.object;
        if (target.type === "Identifier") {
          const binding = resolve(node, target.name);
          binding.members?.clear();
          binding.scope?.models.delete(target.name);
        }
      }
    }
    for (const child of childNodes(node)) invalidateMutatedControllers(child);
  }
  invalidateMutatedControllers(ast);
  if (!rootName) for (const call of messageListeners) {
    const listener = call.arguments[1];
    const fn = functionPattern.test(listener?.type || "") ? listener : listener?.type === "Identifier" ? resolve(call, listener.name).fn : null;
    if (!fn || roots.includes(fn)) continue;
    if (names.get(fn) === "<callback>") names.set(fn, "<message listener>");
    listenerRoots.add(fn);
    roots.push(fn);
  }
  for (const root of roots) {
    // One reachable helper per root/case prevents recursion/path explosion.
    const visited = new Set(), active = new Set();
    function add(kind, node, path, context) {
      if (kind === "unresolved-call" && listenerRoots.has(root)) return;
      const hash = fingerprint(node), key = JSON.stringify([file, names.get(root), context, kind, hash]);
      findings.set(key, { key, file, root: names.get(root), path, context, hash, kind, line: node.loc.start.line });
    }
    function follow(fn, path, context) {
      const key = fn.start + ":" + context;
      if (visited.has(key) || active.has(fn)) return;
      visited.add(key);
      active.add(fn);
      try {
        for (const param of fn.params) visit(param, path, context);
        visit(fn.body, path, context);
      } finally { active.delete(fn); }
    }
    function visit(node, path, context) {
      if (functionPattern.test(node.type)) return;
      if (node.type === "SwitchStatement") {
        visit(node.discriminant, path, context);
        let labels = [];
        for (const arm of node.cases) {
          labels.push(arm.test?.value ?? "default");
          if (!arm.consequent.length) continue;
          for (const statement of arm.consequent) visit(statement, path, context + "/" + labels.join("|"));
          labels = [];
        }
        return;
      }
      if (["AssignmentExpression", "UpdateExpression"].includes(node.type)) {
        const target = node.left || node.argument;
        if (domWrites.has(property(target)) || /\.(style|dataset)(\.|$)/.test(memberPath(target))) add("dom-write", node, path, context);
      }
      if (node.type === "CallExpression" || node.type === "NewExpression") {
        const callee = node.callee.type === "ChainExpression" ? node.callee.expression : node.callee;
        const method = property(callee), spelling = memberPath(callee);
        const binding = callee.type === "Identifier" ? resolve(node, callee.name)
          : callee.type === "MemberExpression" && !callee.computed && callee.object.type === "Identifier"
            ? resolve(node, callee.object.name).members?.get(method) || {} : {};
        const local = binding.fn;
        const handler = binding.handler || importedHandler(binding);
        const model = callee.object?.type === "Identifier" && resolve(node, callee.object.name).model;
        // A synchronous React mount reached from a receiver also writes the DOM.
        const mountsReact = binding.imported === "mountIsland" && /(^|\/)react\/islands\.js$/.test(binding.module);
        if (mountsReact || domCalls.has(method) || /\.(style|classList)\./.test(spelling)) add("dom-call", node, path, context);
        else if (local) follow(local, path + ">" + names.get(local), context);
        else if (handler && importDepth < 2) {
          const key = handler.file + ":" + handler.name;
          // Two hops cover app -> surface -> controller. Further delegation,
          // including import cycles, remains unresolved instead of recursing.
          if (!handlerCache.has(key)) handlerCache.set(key, scanModule(handler.source, handler.file,
            { modules, rootName: handler.name, importDepth: importDepth + 1 }));
          for (const finding of handlerCache.get(key)) {
            if (finding.kind === "unresolved-call" && listenerRoots.has(root)) continue;
            const key = JSON.stringify([finding.file, names.get(root), context + finding.context, finding.kind, finding.hash]);
            findings.set(key, { ...finding, key, root: names.get(root), context: context + finding.context,
              path: path + ">" + handler.name + ">" + finding.path });
          }
        }
        else if (!(model && ["read", "update", "subscribe", "dispose"].includes(method))
          && !dataMethods.has(method) && !callbacks.has(method) && method !== "addEventListener"
          && !pureNamespaces.test(spelling) && !pureObject.test(spelling)
          && !builtins.has(callee.name) && !schedules.has(callee.name)
          && !["clearTimeout", "clearInterval", "cancelAnimationFrame"].includes(callee.name)) add("unresolved-call", node, path, context);
        const executeCallbacks = callbacks.has(method) || schedules.has(callee.name) || (model && ["update", "subscribe"].includes(method));
        for (const argument of node.arguments) {
          if (executeCallbacks) {
            const fn = functionPattern.test(argument.type) ? argument : argument.type === "Identifier" ? resolve(node, argument.name).fn : null;
            if (fn) follow(fn, path + ">" + (method || callee.name) + ":callback", context);
          }
        }
      }
      for (const child of childNodes(node)) visit(child, path, context);
    }
    follow(root, names.get(root), "");
  }
  return [...findings.values()].sort((a, b) => a.key.localeCompare(b.key));
}

const receiverKey = finding => JSON.stringify([finding.file, finding.root, finding.context]);
const receiverKeys = findings => [...new Set(findings.map(receiverKey))].sort();

export function assertBaseline(findings, baseline, base, baseFindings) {
  const live = new Set(receiverKeys(findings));
  const allowed = new Set(baseline), ceiling = new Set(base);
  const existing = new Set(baseFindings.map(finding => finding.key));
  const fresh = findings.filter(finding => !allowed.has(receiverKey(finding)) || !existing.has(finding.key));
  const stale = [...allowed].filter(key => !live.has(key));
  const growth = [...allowed].filter(key => !ceiling.has(key));
  const errors = [];
  if (fresh.length) errors.push("new finding:\n" + fresh.map(finding => finding.key + " via " + finding.path).join("\n"));
  if (stale.length) errors.push("stale baseline; remove these rows:\n" + stale.join("\n"));
  if (growth.length) errors.push("baseline cannot grow beyond Git base:\n" + growth.join("\n"));
  if (errors.length) throw new Error(errors.join("\n"));
}

const git = (...args) => execFileSync("git", args, { cwd: repoRoot, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 32 * 1024 * 1024 }).trim();
function repositoryFindings(base) {
  const directory = "crates/gwt/web/";
  const files = base ? git("ls-tree", "-r", "--name-only", base, "--", directory).split("\n").filter(file => /^crates\/gwt\/web\/[^/]+\.js$/.test(file))
    : readdirSync(join(repoRoot, directory)).filter(file => file.endsWith(".js")).map(file => directory + file);
  const modules = new Map(files.map(file => [file, base ? git("show", base + ":" + file) : readFileSync(join(repoRoot, file), "utf8")]));
  return files.flatMap(file => scanModule(modules.get(file), file, { modules }));
}

export function checkRepository({ writeBaseline = false, base = process.env.GWT_PULL_RENDER_BASE_SHA } = {}) {
  // Local checks compare against integrated history, so unrelated remote
  // advances cannot change the verdict for the same HEAD. CI's explicit base
  // remains authoritative. Resolve either choice once before reading any tree.
  const comparison = base || git("merge-base", "HEAD", "origin/develop");
  base = git("rev-parse", "--verify", comparison + "^{commit}");
  // Detailed fingerprints are computed from Git source, never persisted. Only
  // the shrinking receiver/case list is committed; first introduction is
  // bounded by actual base findings. Missing refs/read failures fail closed.
  const baseFindings = repositoryFindings(base);
  const hasBaseline = git("ls-tree", "--name-only", base, "--", baselineFile) === baselineFile;
  const ceiling = hasBaseline ? JSON.parse(git("show", base + ":" + baselineFile)) : receiverKeys(baseFindings);
  const findings = repositoryFindings();
  const baseline = writeBaseline ? receiverKeys(findings)
    : JSON.parse(readFileSync(join(repoRoot, baselineFile), "utf8"));
  assertBaseline(findings, baseline, ceiling, baseFindings);
  assertMigrationContract(checkMigrationContract({ base }));
  if (writeBaseline) writeFileSync(join(repoRoot, baselineFile), JSON.stringify(baseline, null, 2) + "\n");
  return { findings: findings.length, base };
}

// SPEC #6943 AC-7 / AC-8: inspect original JS/JSX syntax, never comments or
// string contents. Only hosts/ owns imperative DOM. This is a syntax guard,
// not DOM type inference or whole-program analysis.
const reactSourceDirectory = "crates/gwt/web-react/src/";
const jsxParser = Parser.extend(jsx());
const renderingCalls = new Set([...domCalls, "createElementNS", "createDocumentFragment",
  "insertAdjacentElement", "insertAdjacentText", "toggleAttribute", "write", "writeln"]);
const allowlistFile = "scripts/react-migration-allowlist.json";
export const isReactBoundary = file => /^crates\/gwt\/web-react\/src\/hosts\//.test(file);

export function scanReactSource(source, file) {
  const findings = [];
  let ast;
  try {
    ast = jsxParser.parse(source, { ecmaVersion: "latest", sourceType: "module", locations: true });
  } catch (error) {
    throw new Error(`${file}:${error.loc?.line || 1}: ${error.message}\nRecovery: correct the source syntax before checking DOM ownership.`);
  }
  (function walk(node) {
    let kind;
    if (node.type === "CallExpression") {
      const callee = node.callee.type === "ChainExpression" ? node.callee.expression : node.callee;
      const path = memberPath(callee);
      if ((renderingCalls.has(property(callee)) && path !== "React.createElement")
        || /\.(style|classList)\./.test(path)) kind = "DOM call";
    }
    if (["AssignmentExpression", "UpdateExpression", "ForOfStatement", "ForInStatement"].includes(node.type)) {
      if (bindingTargets(node.left || node.argument).some(target =>
        domWrites.has(property(target)) || /\.(style|dataset)(\.|$)/.test(memberPath(target)))) kind = "DOM property write";
    }
    if (kind) {
      const line = node.loc.start.line;
      findings.push({ file, line, kind, message: `${file}:${line}: ${kind} outside src/hosts/`
        + "\nRecovery: render through JSX from useStoreSelector state, or move imperative DOM ownership into src/hosts/." });
    }
    childNodes(node).forEach(walk);
  })(ast);
  return findings;
}

// The committed list names every remaining imperative web module. A migrated
// adapter that only builds a model and mounts an island has no direct writes.
export function isRenderingModule(source, file) {
  return scanReactSource(source, file).length > 0;
}

export function assertMigrationAllowlist(renderingModules, allowlist, ceiling, { renderingLines = {}, allowlistLines = {} } = {}) {
  const allowed = new Set(allowlist), live = new Set(renderingModules), base = new Set(ceiling);
  const fresh = renderingModules.filter(file => !allowed.has(file));
  const stale = allowlist.filter(file => !live.has(file));
  const growth = allowlist.filter(file => !base.has(file));
  const errors = [];
  if (fresh.length) errors.push("new imperative rendering module(s) in crates/gwt/web/:\n" + fresh.map(file => `${file}:${renderingLines[file] || 1}`).join("\n")
    + "\nRecovery: implement the surface as a React component in crates/gwt/web-react/src/surfaces/ and mount it"
    + " with mountIsland(); the allowlist cannot accept new rows.");
  const rows = files => files.map(file => `${allowlistFile}:${allowlistLines[file] || 1}: ${file}`).join("\n");
  if (stale.length) errors.push("stale allowlist:\n" + rows(stale) + "\nRecovery: remove these migrated/deleted module rows from the allowlist.");
  if (growth.length) errors.push(`${allowlistFile} cannot grow beyond the Git base:\n` + rows(growth)
    + "\nRecovery: remove added rows and implement the new surface in React.");
  if (errors.length) throw new Error(errors.join("\n"));
}

function treeFiles(base, directory, pattern) {
  const files = base ? git("ls-tree", "-r", "--name-only", base, "--", directory).split("\n")
    : git("ls-files", "--cached", "--others", "--exclude-standard", "--", directory).split("\n");
  return [...new Set(files)].filter(file => pattern.test(file) && (base || existsSync(join(repoRoot, file)))).sort();
}
const webModule = /^crates\/gwt\/web\/(?!vendor\/|react\/islands\.js$|__tests__\/).+\.m?js$/;
const read = (base, file) => base ? git("show", base + ":" + file) : readFileSync(join(repoRoot, file), "utf8");
const renderingLinesAt = base => Object.fromEntries(treeFiles(base, "crates/gwt/web/", webModule).flatMap(file => {
  const first = scanReactSource(read(base, file), file)[0];
  return first ? [[file, first.line]] : [];
}));

export function checkMigrationContract({ base = process.env.GWT_PULL_RENDER_BASE_SHA } = {}) {
  base = git("rev-parse", "--verify", (base || git("merge-base", "HEAD", "origin/develop")) + "^{commit}");
  const reactFindings = treeFiles(null, reactSourceDirectory, /\.(m?js|jsx|tsx?)$/).filter(file => !isReactBoundary(file))
    .flatMap(file => scanReactSource(read(null, file), file));
  const renderingLines = renderingLinesAt(null);
  const renderingModules = Object.keys(renderingLines);
  const allowlistSource = readFileSync(join(repoRoot, allowlistFile), "utf8");
  const allowlist = JSON.parse(allowlistSource);
  const allowlistLines = Object.fromEntries(allowlist.map(file =>
    [file, allowlistSource.slice(0, allowlistSource.indexOf(JSON.stringify(file))).split("\n").length]));
  const hasBase = git("ls-tree", "--name-only", base, "--", allowlistFile) === allowlistFile;
  const ceiling = hasBase ? JSON.parse(git("show", base + ":" + allowlistFile)) : Object.keys(renderingLinesAt(base));
  return { base, reactFindings, renderingModules, renderingLines, allowlist, allowlistLines, ceiling };
}

export function assertMigrationContract(state = checkMigrationContract()) {
  if (state.reactFindings.length) throw new Error("React DOM write(s):\n" + state.reactFindings.map(finding => finding.message).join("\n"));
  assertMigrationAllowlist(state.renderingModules, state.allowlist, state.ceiling, state);
  return state;
}

if (process.argv[1] && realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))) {
  // The default command enforces both contracts; `--json` prints the migration
  // state (React findings, rendering modules, allowlist, ceiling).
  if (process.argv.includes("--json")) console.log(JSON.stringify(checkMigrationContract(), null, 2));
  else if (process.argv.includes("--migration")) {
    const { reactFindings, renderingModules } = assertMigrationContract();
    console.log(JSON.stringify({ reactFindings: reactFindings.length, renderingModules: renderingModules.length }));
  } else console.log(JSON.stringify(checkRepository({ writeBaseline: process.argv.includes("--write-baseline") })));
}
