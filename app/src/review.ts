import type { HistoryItem, Rating, UiEvent } from "./api";

export type Result = { id: string; label: string };
export type Stack = { results: Result[]; open?: string; hover?: string };
export type Change =
  | { type: "result"; result: Result }
  | { type: "open" | "close" | "hover"; id: string }
  | { type: "back" | "leave" | "expire" };

export function isListening(event: UiEvent) {
  return event.type === "listening" || event.type === "hands_free";
}

export function completed(event: UiEvent): Result | undefined {
  if (event.type === "done" && event.run_id) {
    const delivery = event.paste_outcome === "Confirmed" ? "Pasted" : "Paste sent";
    return { id: event.run_id, label: `${event.action} · Final · ${delivery}` };
  }
  if (event.type === "secondary" && event.run_id)
    return { id: event.run_id, label: event.label + " · Final" };
}

export function canExpire(stack: Stack, formatting: boolean) {
  return stack.results.length > 0 && !stack.open && !stack.hover && !formatting;
}

// Keep a hovered target under the pointer. A note or diff owns its row until
// closed. History retains everything beyond the two most recent results.
export function changeStack(stack: Stack, change: Change): Stack {
  switch (change.type) {
    case "result": {
      if (stack.results.some(r => r.id === change.result.id)) return stack;
      // The native window grows upward. Insert above a hovered bottom row.
      const results = stack.hover === stack.results.at(-1)?.id && stack.hover
        ? [change.result, stack.results.at(-1)!]
        : [...stack.results, change.result];
      const pinned = stack.open ?? stack.hover;
      if (results.length > 2) results.splice(results[0].id === pinned ? 1 : 0, 1);
      return { ...stack, results };
    }
    case "open": return { ...stack, open: change.id, hover: undefined };
    case "back": return { results: stack.results };
    case "close": return { results: stack.results.filter(r => r.id !== change.id) };
    case "hover": return { ...stack, hover: change.id };
    case "leave": return { ...stack, hover: undefined };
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

// Only an explicit thumb click is a vote. The label that opened a note can
// be stale by the time the other window's latest submission is read.
export function feedbackEdit(rated: Rating | null, draft: Rating | null | undefined, version?: number, vote?: boolean) {
  const saveVote = vote !== undefined && vote !== rated?.helpful;
  const helpful = vote ?? rated?.helpful ?? draft?.helpful;
  const next = helpful !== undefined && (saveVote || draft)
    ? { note: "", ...(draft ?? rated), version, helpful }
    : rated;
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
