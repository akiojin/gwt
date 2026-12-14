const { randomUUID } = require("node:crypto");
const { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } = require("node:fs");
const { dirname, join } = require("node:path");

function publishJson(path, value) {
  const temp = `${path}.${randomUUID()}.tmp`;
  try {
    writeFileSync(temp, JSON.stringify(value), { flag: "wx" });
    renameSync(temp, path);
  } finally {
    rmSync(temp, { force: true });
  }
}

// Only for disposable projects. A fixture may already have enrolled Agents
// through issue.monitor.status, so never replace its assignment generations.
function seedFixturePm(projectState, { registration, paused, launch_profile, loop_interval_secs } = {}) {
  const machine = join(projectState, "../../../machine-state/pm-settings.json");
  const policy = existsSync(machine) ? JSON.parse(readFileSync(machine, "utf8")) : {
    settings: { loop_interval_secs: 60, launch_profile: null },
    adopted_from: null, alternatives: [], notified: false,
  };
  if (policy.settings.auto_start !== false || launch_profile || loop_interval_secs) {
    policy.settings.auto_start = false;
    if (launch_profile) policy.settings.launch_profile = launch_profile;
    if (loop_interval_secs) policy.settings.loop_interval_secs = loop_interval_secs;
    mkdirSync(dirname(machine), { recursive: true });
    publishJson(machine, policy);
  }
  const path = join(projectState, "agents.json");
  const agents = existsSync(path) ? JSON.parse(readFileSync(path, "utf8")) : {};
  agents.settings ??= {};
  agents.settings.paused = paused ?? agents.settings.paused ?? false;
  if (registration) agents.registration = registration;
  publishJson(path, agents);
}

module.exports = { seedFixturePm };
