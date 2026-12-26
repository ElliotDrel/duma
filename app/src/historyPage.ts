import type { HistoryItem } from "./api";

const valid = (item: HistoryItem) => Number.isFinite(Date.parse(item.started_at));

// A sync can displace the entire page. Keep just the open reviews after it,
// using fresh data when available. A complete response replaces the list.
export function historyPage(rows: HistoryItem[], limit: number, previous: HistoryItem[] | null, pinned: ReadonlySet<string>) {
  const visible = rows.slice(0, limit).filter(valid);
  if (rows.length <= limit || !previous || !pinned.size) return visible;

  const missing = new Set(pinned);
  for (const item of visible) missing.delete(item.id);
  const extra = rows.slice(limit).filter(valid);
  for (const item of previous) {
    if (missing.delete(item.id)) visible.push(extra.find(row => row.id === item.id) ?? item);
  }
  return visible;
}
