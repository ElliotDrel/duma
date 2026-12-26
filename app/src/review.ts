import type { HistoryItem, Rating, UiEvent } from "./api";

export type Result = { id: string; label: string };
export type Stack = { results: Result[]; open?: string; hover?: string; grace?: boolean };
export type Change =
  | { type: "result"; result: Result }
  | { type: "open" | "close"; id: string }
  | { type: "hover"; id: string; expected?: Stack }
  | { type: "expire"; expected: Stack }
  | { type: "back" | "leave" };

export function isListening(event: UiEvent) {
  return event.type === "listening" || event.type === "hands_free";
}

export function reviewStatus(event: UiEvent, secondary: Extract<UiEvent, { type: "secondary" }> | null) {
  if (isListening(event) || event.type === "message") return event;
  return secondary ?? (event.type === "idle" ? null : event);
}

export function noticeDelay(event: UiEvent | null) {
  if (event?.type === "message") return 4000;
  if (event?.type === "done" && !event.run_id) return 900;
  if (event?.type === "secondary" && !event.working && !event.run_id) return 2500;
  return null;
}

export function completed(event: UiEvent): Result | undefined {
  if (event.type === "done" && event.run_id) {
    const delivery = event.paste_outcome === "Confirmed" ? "Pasted" : "Paste sent";
    return { id: event.run_id, label: `${event.action} · Final · ${delivery}` };
  }
  if (event.type === "secondary" && event.run_id)
    return { id: event.run_id, label: event.label + " · Final" };
}

export function expiryDelay(stack: Stack, formatting: boolean) {
  if (!stack.results.length || stack.open || stack.hover || formatting) return null;
  return stack.grace ? 2000 : 4000;
}

// Keep a hovered target under the pointer. A note or diff owns its row until
// closed. History retains everything beyond the two most recent results.
export function changeStack(stack: Stack, change: Change): Stack {
  // Ignore a timeout or native hit test that predates a newer result or pointer event.
  if ("expected" in change && change.expected !== stack) return stack;
  switch (change.type) {
    case "result": {
      if (stack.results.some(r => r.id === change.result.id)) return stack;
      // The native window grows upward. Insert above a hovered bottom row.
      const results = stack.hover === stack.results.at(-1)?.id && stack.hover
        ? [change.result, stack.results.at(-1)!]
        : [...stack.results, change.result];
      const pinned = stack.open ?? stack.hover;
      if (results.length > 2) results.splice(results[0].id === pinned ? 1 : 0, 1);
      return { ...stack, results, grace: false };
    }
    case "open": return { ...stack, open: change.id, hover: undefined };
    case "back": return { results: stack.results };
    case "close": return { results: stack.results.filter(r => r.id !== change.id) };
    case "hover": return stack.open || stack.hover === change.id ? stack : { ...stack, hover: change.id };
    case "leave": return stack.hover ? { ...stack, hover: undefined, grace: true } : stack;
    case "expire": return stack.open || stack.hover ? stack : { results: [] };
  }
}

// Copy-only retries still expose their original and prepared text, but
// opening feedback must not reveal the "Use this version" preference control.
export function reviewTarget(item: Pick<HistoryItem, "outcome" | "can_choose_retry">, version: number) {
  if (item.outcome === "retried" && !item.can_choose_retry)
    return { preview: undefined, view: version === 0 ? "original" : "final" };
  return { preview: version, view: "final" };
}

export function viewedVersion(item: Pick<HistoryItem, "variants">, chosen: number, original: boolean) {
  if (!item.variants.length) return undefined;
  return original ? 0 : chosen;
}

export type QueuedFeedback = { next: Rating; localOnly: boolean };

// An editor must see a vote or submission's reply before a local write can
// take its place. After unmount the latest correction still needs a backup.
export function draftAction(next: Rating, saved: Rating | null, queued: QueuedFeedback | null, needsDecision: boolean, mounted: boolean) {
  if (mounted && needsDecision) return "skip";
  if (mounted && queued && !queued.localOnly) return "wait";
  return next === saved || next === queued?.next ? "skip" : "write";
}

// Only an explicit thumb click is a vote. The label that opened a note can
// be stale by the time the other window's latest submission is read.
export function feedbackEdit(rated: Rating | null, draft: Rating | null | undefined, version?: number, vote?: boolean) {
  const saveVote = vote !== undefined && vote !== rated?.helpful;
  const current = draft ?? rated;
  const helpful = vote ?? current?.helpful;
  const next = helpful !== undefined && (helpful !== current?.helpful || (draft && draft.version !== version))
    ? { note: "", ...current, version, helpful }
    : current;
  return { next, saveVote };
}

// The pill and legacy notes have no explicit mask. Both refer to delivery,
// even after another preview becomes preferred in History.
export function reviewFeedback(item: Pick<HistoryItem, "variants" | "feedback" | "draft">, preview?: number) {
  const prepared = item.variants.length ? item.variants.length - 1 : undefined;
  const version = preview ?? prepared;
  const matches = (value?: Rating | null) => value && (value.version ?? prepared) === version ? value : null;
  const draft = matches(item.draft);
  const conflict = item.draft && !draft ? item.draft.version ?? prepared : undefined;
  return { version, rated: matches(item.feedback), draft, conflict };
}
