/** One streamed delta: where it starts in the reply and its text. `key` stays stable so its fade runs once. */
export interface LiveChunk {
  key: number;
  start: number;
  text: string;
}

/**
 * Splits a streaming reply at its last newline: `done` (whole lines, safe to render as Markdown) and `tail` (the
 * line being written, as the parts of the deltas that fall in it). A delta that spans the cut keeps only its part
 * after it, under the same key.
 */
export function splitLiveText(text: string, chunks: readonly LiveChunk[]): { done: string; tail: LiveChunk[] } {
  const cut = text.lastIndexOf("\n") + 1;
  const tail: LiveChunk[] = [];
  for (const c of chunks) {
    const end = c.start + c.text.length;
    if (end <= cut) continue;
    const from = Math.max(0, cut - c.start);
    tail.push(from === 0 ? c : { key: c.key, start: c.start + from, text: c.text.slice(from) });
  }
  return { done: text.slice(0, cut), tail };
}
