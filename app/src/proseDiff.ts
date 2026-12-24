import { diffArrays, diffWordsWithSpace } from "diff";

type Edit = { value: string; added?: boolean; removed?: boolean; rewrite?: boolean; math?: boolean };
const sentences = new Intl.Segmenter(undefined, { granularity: "sentence" });
const words = (text: string) => text.match(/[\p{L}\p{N}]+/gu)?.length ?? 0;

function replace(before: string, after: string, rewrite = false): Edit[] {
  return [{ value: before, removed: true, rewrite }, { value: after, added: true, rewrite }];
}

// Keep list items and sentences independent so a rewrite doesn't swallow nearby edits.
export function proseDiff(before: string, after: string): Edit[] {
  if (before === after) return [{ value: before }];
  const split = (text: string) => Array.from(sentences.segment(text), part => part.segment);
  const deadline = performance.now() + 25;
  const blocks = diffArrays(split(before), split(after), { maxEditLength: 400, timeout: 25 });
  if (!blocks) return replace(before, after, true);

  const result: Edit[] = [];
  for (let i = 0; i < blocks.length; i++) {
    const block = blocks[i];
    const next = blocks[i + 1];
    if (!block.removed || !next?.added) {
      result.push({ value: block.value.join(""), added: block.added, removed: block.removed });
      continue;
    }
    i++;
    if (block.value.length !== next.value.length) {
      result.push(...compare(block.value.join(""), next.value.join(""), deadline));
    } else {
      block.value.forEach((value, j) => result.push(...compare(value, next.value[j], deadline)));
    }
  }
  return result;
}

function compare(before: string, after: string, deadline: number): Edit[] {
  const timeout = deadline - performance.now();
  const edits = timeout > 0 && diffWordsWithSpace(before, after, { maxEditLength: 400, timeout });
  if (!edits) return replace(before, after, true);

  const shared = edits.filter(e => !e.added && !e.removed).map(e => e.value).join(" ");
  const shorter = Math.min(words(before), words(after));
  if (shorter >= 4 && words(shared) * 3 <= shorter) return replace(before, after, true);

  // Group a rewritten phrase instead of alternating red and green on every word.
  const start = Number(!edits[0]?.added && !edits[0]?.removed);
  const last = edits.at(-1);
  const end = edits.length - Number(!last?.added && !last?.removed);
  const middle = edits.slice(start, end);
  const common = middle.filter(e => !e.added && !e.removed).map(e => e.value).join("");
  if (middle.length >= 5 && /^[ \t]*(?:\p{L}{1,3}[ \t]*)?$/u.test(common)) {
    const oldText = middle.filter(e => !e.added).map(e => e.value).join("");
    const newText = middle.filter(e => !e.removed).map(e => e.value).join("");
    return [...edits.slice(0, start), ...replace(oldText, newText), ...edits.slice(end)];
  }
  return edits;
}

// Split added text at Math Mode answer ranges (UTF-16 [start, end) offsets into the final text).
export function markMath(parts: Edit[], ranges: [number, number][]): Edit[] {
  if (!ranges.length) return parts;
  const result: Edit[] = [];
  let offset = 0;
  let range = 0;
  for (const part of parts) {
    if (part.removed) { result.push(part); continue; }
    const start = offset;
    offset += part.value.length;
    if (!part.added) { result.push(part); continue; }
    let cursor = start;
    while (cursor < offset) {
      while (range < ranges.length && ranges[range][1] <= cursor) range++;
      const next = ranges[range];
      const math = !!next && next[0] <= cursor;
      const end = next ? Math.min(offset, math ? next[1] : next[0]) : offset;
      result.push({ ...part, value: part.value.slice(cursor - start, end - start), math });
      cursor = end;
    }
  }
  return result;
}
