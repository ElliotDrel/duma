import type { HistoryItem } from "./api";

// A refresh can replace one legacy check with another at the same page depth.
export function missingSelections(items: HistoryItem[] | null) {
  return items?.filter(item => item.action === "spell_check" && item.original == null)
    .map(item => item.id).join(",");
}

export const hasTimestamp = (item: HistoryItem) => Number.isFinite(Date.parse(item.started_at));

// A sync can displace the entire page. Keep just the open reviews after it,
// using fresh data when available. A complete response replaces the list.
export function historyPage(rows: HistoryItem[], limit: number, previous: HistoryItem[] | null, pinned: ReadonlySet<string>, updated?: HistoryItem) {
  const dated = rows.filter(hasTimestamp);
  const visible = dated.slice(0, limit);
  if (rows.length <= limit || !previous || !pinned.size) return visible;

  const missing = new Set(pinned);
  for (const item of visible) missing.delete(item.id);
  const extra = dated.slice(limit);
  if (updated && hasTimestamp(updated)) extra.push(updated);
  for (const item of previous) {
    if (missing.delete(item.id)) visible.push(extra.find(row => row.id === item.id) ?? item);
  }
  return visible;
}
