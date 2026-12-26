import type { HistoryItem } from "./api";

// New results can push the row being reviewed just beyond the loaded page.
// Extend the page only when an open review would otherwise disappear.
export function historyPage(rows: HistoryItem[], limit: number, previous: HistoryItem[] | null, pinned: ReadonlySet<string>) {
  const visible = rows.slice(0, limit).filter(item => Number.isFinite(Date.parse(item.started_at)));
  const next = rows[limit];
  if (next && previous && pinned.size && Number.isFinite(Date.parse(next.started_at))) {
    const overlap = previous.findIndex(item => item.id === next.id);
    if (overlap >= 0 && previous.slice(overlap).some(item => pinned.has(item.id))) {
      return [...visible, next, ...previous.slice(overlap + 1)];
    }
  }
  return visible;
}
