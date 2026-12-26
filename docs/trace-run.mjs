// Read only explicitly supplied local logs. Never print writing or raw errors.
import { createReadStream } from "node:fs";
import { createInterface } from "node:readline";

const [report, ...files] = process.argv.slice(2);
// Compare the wall clock recorded on the source machine, regardless of this host's zone.
const wall = (stamp) => typeof stamp === "string" ? Date.parse(stamp.slice(0, 19) + "Z") : NaN;
const at = wall(report);
if (!Number.isFinite(at) || !files.length) {
  throw new Error("Expected YYYY-MM-DDTHH:mm:ss and one or more local JSONL files");
}
const timeline = [];
for (const path of files) {
  for await (const line of createInterface({ input: createReadStream(path) })) {
    let row;
    try {
      row = JSON.parse(line);
    } catch {
      console.error("Skipped incomplete log line");
      continue;
    }
    if (row?.event !== "run_completed") continue;
    const start = wall(row.started_at);
    if (!(start <= at + 5000 && wall(row.ts) >= at - 5000)) continue;
    const { capture, solver, input_equals, target_check } = row.evidence ?? {};
    const { action, outcome } = row.run ?? {};
    if (typeof action !== "string" || typeof row.run_id !== "string") continue;
    if (outcome !== "unchanged" && typeof outcome?.status !== "string") continue;
    const delivery = outcome?.delivery;
    timeline.push({
      start: row.started_at, end: row.ts, id: row.run_id, action,
      stage: outcome.stage, status: outcome.status ?? "unchanged",
      capture: capture?.status, method: capture?.method, copy: capture?.copy,
      settings: row.settings, input_equals, solver, eligibility: row.solver, target_check,
      lookup: row.evidence?.target?.lookup, retries: row.evidence?.target?.retries,
      range: row.evidence?.target?.selection_utf16, elapsed_ms: row.total_ms,
      app_version: row.app_version, os_build: row.os_build,
      delivery: delivery?.paste_outcome, observation: delivery?.observation,
      restored: delivery?.restored_clipboard, newer_copy: delivery?.clipboard_changed_by_other,
      next: row.next_action,
    });
  }
}
for (const run of timeline.sort((a, b) => wall(a.start) - wall(b.start))) {
  console.log(JSON.stringify(run));
}
