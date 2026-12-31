// Reads gwt's own screens for their words (SPEC screen-languages FR-008): the
// sentences that go through `say`, and those that should and do not.
import { Parser } from "acorn";
import jsx from "acorn-jsx";

const JsxParser = Parser.extend(jsx());
export const parseScreen = source => JsxParser.parse(source, { ecmaVersion: "latest", sourceType: "module", locations: true, ranges: true });

// Names that are the same in every language, alone or with a mark around them.
const NAMES = new Set(("gwt|PM|Claude Code|Claude|Codex|Codex CLI|Grok Build|Grok|Gemini|Google|Antigravity|Antigravity CLI|GitHub Copilot|Copilot|Qwen Code|ZCode|Muse Code|"
  + "Hermes Agent|OpenCode|OpenClaw|OpenAI|Anthropic|xAI|Meta|Z.ai|GitHub|GitHub CLI|Git|Docker|Dockerfile|Docker Compose|Node.js|Node|npm|Python|Windows|macOS|Linux|Safari|Chrome|"
  + "Slack|Microsoft Teams|Teams|GraphQL|REST|CPU|GPU|API|URL|ID|PR|QR|JSON|YAML|TOML|OK|VS Code|Ollama|LM Studio|Homebrew|WebKit|WebGL|Tailscale|Cloudflare|"
  + "Shift|Ctrl|Alt|Cmd|Option|Enter|Escape|Esc|Tab|Backspace|Delete##key|Space##key|Home##key|End##key|PageUp|PageDown|ArrowUp|ArrowDown|ArrowLeft|ArrowRight|KEY|VALUE|MB|GB|KB").split("|"));
export const isName = text => {
  const bare = text.replace(/\{\d+\}/g, " ").replace(/[^\p{L}\p{N}.## ]+/gu, " ").trim();
  return !/\p{L}{2}/u.test(bare) || bare.split(/\s{2,}/).every(part => NAMES.has(part.trim()));
};

// Where a string is never something a person reads.
const SHOWN_ATTRIBUTES = /^(?:aria-(?:label|description|roledescription|valuetext|placeholder)|title|placeholder|alt|label|help|heading|note|action|text|hint|empty|summary|caption|details|name|message|confirm|question)$/;
const HIDDEN_PROPERTIES = /^(?:class(?:Name)?|id|kind|type|key|role|htmlFor|name|event|method|href|src|path|mode|credentials|cache|code|locale|timeZone|method|align|unit|style|encoding|selector|tagName|tag|target|rel|inputMode|autoComplete|spellCheck|d|viewBox|fill|stroke|transform)$/;
const HIDDEN_CALLS = /(?:^|\.)(?:console\.\w+|querySelector(?:All)?|closest|matches|addEventListener|removeEventListener|getItem|setItem|removeItem|getAttribute|setAttribute|removeAttribute|hasAttribute|createElement(?:NS)?|getElementById|startsWith|endsWith|includes|indexOf|lastIndexOf|split|has|get|delete|CustomEvent|Event|KeyboardEvent|RegExp|DateTimeFormat|NumberFormat|classList\.\w+|warn|Symbol|TypeError|RangeError|createEvent|dispatchEvent|matchMedia|getPropertyValue|setProperty|test|match|matchAll|localeCompare)$/;

const sentenceLike = text => {
  const bare = text.replace(/\{\d+\}/g, "·").trim();
  if (/[{}<>=;]|\w[-_]\w+[-_]\w|--\w|^[\w.-]+\/[\w./-]+$|^\/|^\.|^#|^\w+:\w|\.(?:js|css|md|toml|json)$|\bvar\(|\bpx\b/.test(bare)) return false;
  return /^[“"'(← ·]*[A-Z][a-z'’]+(?:[\s….,:!?·)”"'’—-]|$)/.test(bare) || /\p{L}+ [\p{L}·]+/u.test(bare) && !/^[a-z]+(?: [a-z]+)?-[a-z-]+(?: |$)/.test(bare);
};

const templateKey = quasis => quasis.map(quasi => quasi.value.cooked).reduce((text, piece, index) => `${text}{${index - 1}}${piece}`);
/** As React reads the text of an element. */
export const jsxText = raw => {
  const lines = raw.split(/\r\n|\n|\r/);
  const last = lines.findLastIndex(line => /[^ \t]/.test(line));
  return lines.map((line, index) => {
    let text = line.replace(/\t/g, " ");
    if (index) text = text.replace(/^ +/, "");
    if (index !== lines.length - 1) text = text.replace(/ +$/, "");
    return text && index !== last && index !== lines.length - 1 ? `${text} ` : text;
  }).join("");
};

/** `{ said: [{ key, line }], bare: [{ text, line, node, how }] }` */
export function wordsOf(source, tree = parseScreen(source)) {
  const said = [], bare = [];
  const add = (node, text, how) => { if (/\p{L}{2}/u.test(text) && !isName(text)) bare.push({ text, line: node.loc.start.line, node, how }); };
  const nameOf = node => source.slice(node.start, node.end);

  (function visit(node, parent, up) {
    if (!node || typeof node !== "object") return;
    if (node.type === "TaggedTemplateExpression" && /(?:^|\.)say$/.test(nameOf(node.tag))) {
      said.push({ key: templateKey(node.quasi.quasis), line: node.loc.start.line });
      node.quasi.expressions.forEach(child => visit(child, node, [node, ...up]));
      return;
    }
    if (["ImportDeclaration", "ExportAllDeclaration", "ImportExpression", "ThrowStatement", "SwitchCase", "TaggedTemplateExpression"].includes(node.type)) {
      if (node.type === "SwitchCase") node.consequent.forEach(child => visit(child, node, [node, ...up]));
      if (node.type === "TaggedTemplateExpression") node.quasi.expressions.forEach(child => visit(child, node, [node, ...up]));
      return;
    }
    if (node.type === "JSXText") {
      const text = jsxText(node.value);
      if (text.trim()) add(node, text, "child");
      return;
    }
    if (node.type === "JSXAttribute") {
      const name = nameOf(node.name);
      if (node.value?.type === "Literal") {
        if (SHOWN_ATTRIBUTES.test(name) && !/^[a-z]+(?:-[a-z]+)+$|^\w+:\/\//.test(node.value.value) && !(name === "name" && !sentenceLike(node.value.value))) add(node.value, node.value.value, "attribute");
      } else if (!/^(?:data-|on[A-Z]|class|key$|id$|href$|htmlFor$|aria-(?:labelledby|describedby|controls))/.test(name)) visit(node.value, node, [node, ...up]);
      return;
    }
    if (node.type === "CallExpression" || node.type === "NewExpression") {
      const callee = nameOf(node.callee);
      if (HIDDEN_CALLS.test(callee)) {
        visit(node.callee, node, [node, ...up]);
        node.arguments.filter(child => child.type !== "Literal" && child.type !== "TemplateLiteral").forEach(child => visit(child, node, [node, ...up]));
        return;
      }
    }
    if (node.type === "BinaryExpression" && /^[!=]==?$/.test(node.operator)) {
      [node.left, node.right].filter(side => side.type !== "Literal").forEach(side => visit(side, node, [node, ...up]));
      return;
    }
    if (node.type === "MemberExpression") {
      visit(node.object, node, [node, ...up]);
      if (node.computed && node.property.type !== "Literal") visit(node.property, node, [node, ...up]);
      return;
    }
    if (node.type === "Property" || node.type === "PropertyDefinition") {
      const name = node.key.name ?? String(node.key.value ?? "");
      if (node.computed) visit(node.key, node, [node, ...up]);
      if (HIDDEN_PROPERTIES.test(name) && ["Literal", "TemplateLiteral"].includes(node.value?.type) && !(name === "name" && node.value.type === "Literal" && sentenceLike(String(node.value.value)))) return;
      visit(node.value, node, [node, ...up]);
      return;
    }
    if (node.type === "Literal") {
      if (typeof node.value === "string" && sentenceLike(node.value)) add(node, node.value, "string");
      return;
    }
    if (node.type === "TemplateLiteral") {
      const text = templateKey(node.quasis);
      if (sentenceLike(text)) add(node, text, "template");
      node.expressions.forEach(child => visit(child, node, [node, ...up]));
      return;
    }
    for (const [key, child] of Object.entries(node)) {
      if (key === "loc" || key === "range") continue;
      if (Array.isArray(child)) child.forEach(item => visit(item, node, [node, ...up]));
      else if (child && typeof child === "object") visit(child, node, [node, ...up]);
    }
  })(tree, null, []);
  return { said, bare };
}
