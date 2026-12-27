// What gwt's own commands printed, as records of the Logs list: one for each
// command, with its output as the detail (logs-window FR-028).

const KINDS = { gh: "GitHub", git: "Git", docker: "Docker", agent: "Tasks and PM", runner: "Search index" };
const MAX_COMMANDS = 1000;
const MAX_LINES = 20000;

export function createCommandOutput() {
  // Oldest first. A command stays in `running` until its end arrives.
  let commands = [], lines = 0, made = 0;
  const running = new Map();
  let last = 0;

  function begin(line, message, partial) {
    const command = { id: `command-${++made}`, kind: line.kind, at: line.at, message, partial, place: "", lines: [], end: null, shown: null, note: false };
    commands.push(command);
    return command;
  }

  function add(line) {
    const key = `${line.kind}:${line.command}`;
    if (line.part === "note") {
      Object.assign(begin(line, line.text, false), { end: {}, note: true });
      return;
    }
    if (line.part === "start") {
      const [, message, place = ""] = line.text.match(/^\$ (.*?)(?: \(cwd=(.*)\))?$/s) ?? [null, line.text];
      const command = begin(line, message, false);
      command.place = place;
      running.set(key, command);
      return;
    }
    let command = running.get(key);
    if (!command) {
      command = begin(line, "The start of this command is gone", true);
      running.set(key, command);
    }
    command.shown = null;
    if (line.part === "end") {
      command.end = { code: line.exit_code, ms: line.duration_ms };
      running.delete(key);
      return;
    }
    command.lines.push(line.text);
    lines += 1;
  }

  function apply({ after, last: next, lines: news, cut }) {
    // An answer to an earlier question than the last one adds nothing.
    if (after !== 0 && after !== last) return;
    if (after === 0) {
      commands = [];
      lines = 0;
      running.clear();
    }
    last = next;
    for (const command of running.values()) {
      if (!cut.includes(command.kind)) continue;
      command.partial = true;
      command.shown = null;
    }
    news.forEach(add);
    let gone = 0;
    while (commands.length - gone > MAX_COMMANDS || (lines > MAX_LINES && commands.length - gone > 1)) lines -= commands[gone++].lines.length;
    commands = commands.slice(gone);
  }

  // The same object until the command changes, so its row is not drawn again.
  function record(command) {
    const { end } = command;
    command.shown ??= {
      id: command.id, severity: end?.code ? "warn" : "info", source: KINDS[command.kind] ?? command.kind,
      timestamp: command.at, message: command.message, detail: command.lines.join("\n"),
      place: command.place, partial: command.partial, running: !end && !command.partial, command: true, note: command.note,
      fields: { kind: command.kind, ...(end?.ms != null && { duration_ms: end.ms }), ...(end?.code != null && { exit_code: end.code }) },
    };
    return command.shown;
  }

  return { apply, last: () => last, records: () => commands.map(record) };
}
