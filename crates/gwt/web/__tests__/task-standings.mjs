// `standingFor` and `withStandings` for the unit tests (task-standings-core.mjs).
import { readFileSync } from "node:fs";
import { standIn } from "./task-standings-core.mjs";

export const { standingFor, withStandings } = standIn(JSON.parse(readFileSync(new URL("./fixtures/task-states.json", import.meta.url), "utf8")));
