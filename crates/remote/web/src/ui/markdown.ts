/**
 * Small Markdown parser for assistant text (session 4, D83). It builds a plain tree that
 * `MarkdownText.vue` renders with Vue `h()`: every string stays a text node, so no HTML from the transcript
 * is ever interpreted (checklist C3 / I1: no `v-html`). Raw HTML in the source shows up as literal text.
 *
 * Supported: ATX headings, paragraphs (single newlines are line breaks, like chat), fenced code, block
 * quotes, bullet / numbered lists (nested by indentation), GFM tables, thematic breaks; inline code, bold,
 * italic, strikethrough, links (shown as styled text with the URL on hover, never navigable) and `\` escapes.
 * Input is capped by the caller (last message ≤ 8000 chars); nesting is capped at {@link MAX_DEPTH}.
 */

export type Inline =
  | { t: "text"; v: string }
  | { t: "code"; v: string }
  | { t: "br" }
  | { t: "b" | "i" | "s"; c: Inline[] }
  | { t: "a"; c: Inline[]; href: string };

export type Align = "left" | "center" | "right" | null;

export type Block =
  | { t: "p"; c: Inline[] }
  | { t: "h"; level: number; c: Inline[] }
  | { t: "code"; lang: string; v: string }
  | { t: "quote"; c: Block[] }
  | { t: "list"; ordered: boolean; start: number; items: Block[][] }
  | { t: "table"; align: Align[]; head: Inline[][]; rows: Inline[][][] }
  | { t: "hr" };

const MAX_DEPTH = 8;

const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([^`\s]*)/;
const HEADING = /^ {0,3}(#{1,6})(?:\s+(.*?))?(?:\s+#+)?\s*$/;
const HR = /^ {0,3}(?:(?:-\s*){3,}|(?:\*\s*){3,}|(?:_\s*){3,})$/;
const QUOTE = /^ {0,3}> ?/;
const LIST_ITEM = /^( *)([-*+]|\d{1,9}[.)])( +|$)/;

export function parseMarkdown(source: string): Block[] {
  const lines = source.replace(/\r\n?/g, "\n").replace(/\t/g, "    ").split("\n");
  return parseBlocks(lines, 0);
}

function isBlank(line: string): boolean {
  return line.trim() === "";
}

function indentOf(line: string): number {
  return line.length - line.trimStart().length;
}

/** Splits a table row into trimmed cells; `\|` stays a literal pipe. */
function splitRow(line: string): string[] {
  let s = line.trim();
  if (s.startsWith("|")) s = s.slice(1);
  if (s.endsWith("|") && !s.endsWith("\\|")) s = s.slice(0, -1);
  const cells: string[] = [];
  let cur = "";
  for (let i = 0; i < s.length; i++) {
    if (s[i] === "\\" && s[i + 1] === "|") {
      cur += "|";
      i++;
    } else if (s[i] === "|") {
      cells.push(cur.trim());
      cur = "";
    } else cur += s[i];
  }
  cells.push(cur.trim());
  return cells;
}

function tableAlign(line: string): Align[] | null {
  if (!line.includes("-")) return null;
  const cells = splitRow(line);
  if (!cells.every((c) => /^:?-+:?$/.test(c))) return null;
  return cells.map((c) =>
    c.startsWith(":") && c.endsWith(":")
      ? "center"
      : c.endsWith(":")
        ? "right"
        : c.startsWith(":")
          ? "left"
          : null,
  );
}

function startsBlock(line: string): boolean {
  return FENCE.test(line) || HEADING.test(line) || HR.test(line) || QUOTE.test(line) || LIST_ITEM.test(line);
}

function parseBlocks(lines: string[], depth: number): Block[] {
  const out: Block[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i]!;
    if (isBlank(line)) {
      i++;
      continue;
    }

    const fence = FENCE.exec(line);
    if (fence) {
      const mark = fence[1]!;
      const close = new RegExp(`^ {0,3}${mark[0] === "`" ? "`" : "~"}{${mark.length},}\\s*$`);
      const body: string[] = [];
      i++;
      while (i < lines.length && !close.test(lines[i]!)) body.push(lines[i++]!);
      i++; // closing fence (or end of input)
      out.push({ t: "code", lang: fence[2] ?? "", v: body.join("\n") });
      continue;
    }

    if (HR.test(line)) {
      out.push({ t: "hr" });
      i++;
      continue;
    }

    const heading = HEADING.exec(line);
    if (heading) {
      out.push({ t: "h", level: heading[1]!.length, c: parseInline(heading[2] ?? "") });
      i++;
      continue;
    }

    if (depth < MAX_DEPTH && QUOTE.test(line)) {
      const body: string[] = [];
      while (i < lines.length && QUOTE.test(lines[i]!)) body.push(lines[i++]!.replace(QUOTE, ""));
      out.push({ t: "quote", c: parseBlocks(body, depth + 1) });
      continue;
    }

    const align = line.includes("|") && i + 1 < lines.length ? tableAlign(lines[i + 1]!) : null;
    if (align) {
      const head = splitRow(line);
      i += 2;
      const rows: Inline[][][] = [];
      while (i < lines.length && !isBlank(lines[i]!) && lines[i]!.includes("|")) {
        const cells = splitRow(lines[i++]!);
        rows.push(head.map((_, k) => parseInline(cells[k] ?? "")));
      }
      out.push({
        t: "table",
        align: head.map((_, k) => align[k] ?? null),
        head: head.map((c) => parseInline(c)),
        rows,
      });
      continue;
    }

    const item = LIST_ITEM.exec(line);
    if (depth < MAX_DEPTH && item) {
      i = parseList(lines, i, depth, out);
      continue;
    }

    // Paragraph: runs until a blank line or the start of another block.
    const para: string[] = [line.trim()];
    i++;
    while (i < lines.length && !isBlank(lines[i]!) && !startsBlock(lines[i]!)) {
      const next = lines[i + 1];
      if (lines[i]!.includes("|") && next !== undefined && tableAlign(next)) break;
      para.push(lines[i++]!.trim());
    }
    out.push({ t: "p", c: parseInline(para.join("\n")) });
  }
  return out;
}

/** Parses the list starting at `start`, pushes it to `out` and returns the index after it. */
function parseList(lines: string[], start: number, depth: number, out: Block[]): number {
  const first = LIST_ITEM.exec(lines[start]!)!;
  const base = first[1]!.length;
  const ordered = /\d/.test(first[2]!);
  const items: Block[][] = [];
  let i = start;

  while (i < lines.length) {
    const m = LIST_ITEM.exec(lines[i]!);
    if (!m || m[1]!.length > base + 1 || m[1]!.length < base || /\d/.test(m[2]!) !== ordered) break;
    const offset = m[0].length === lines[i]!.length ? m[1]!.length + m[2]!.length + 1 : m[0].length;
    const body: string[] = [lines[i]!.slice(m[0].length)];
    i++;
    while (i < lines.length) {
      const l = lines[i]!;
      if (isBlank(l)) {
        // A blank line keeps the item open only if indented content follows.
        let j = i + 1;
        while (j < lines.length && isBlank(lines[j]!)) j++;
        if (j < lines.length && indentOf(lines[j]!) > base && !isSibling(lines[j]!, base)) {
          while (i < j) body.push(lines[i++]!.trim());
          continue;
        }
        break;
      }
      if (isSibling(l, base)) break;
      const ind = indentOf(l);
      if (ind > base) body.push(l.slice(Math.min(ind, offset)));
      else if (!startsBlock(l) && !isBlank(body[body.length - 1] ?? ""))
        body.push(l.trim()); // lazy line
      else break;
      i++;
    }
    items.push(parseBlocks(body, depth + 1));
  }

  out.push({ t: "list", ordered, start: ordered ? parseInt(first[2]!, 10) : 1, items });
  return i;
}

function isSibling(line: string, base: number): boolean {
  const m = LIST_ITEM.exec(line);
  return !!m && m[1]!.length <= base + 1;
}

// ---- inline ---------------------------------------------------------------------------------------------

const PUNCT = /[!-/:-@[-`{-~]/;

export function parseInline(src: string): Inline[] {
  // Positions from which a closing delimiter is known to be missing, so unmatched `*` stay linear.
  const noCloser = new Map<string, number>();
  return inline(src, noCloser);
}

function inline(src: string, noCloser: Map<string, number>): Inline[] {
  const out: Inline[] = [];
  let text = "";
  const flush = (): void => {
    if (text) out.push({ t: "text", v: text });
    text = "";
  };
  const findClose = (delim: string, from: number, check: (at: number) => boolean): number => {
    const failed = noCloser.get(delim);
    if (failed !== undefined && from >= failed) return -1;
    let at = src.indexOf(delim, from);
    while (at !== -1 && !check(at)) at = src.indexOf(delim, at + 1);
    if (at === -1) noCloser.set(delim, Math.min(failed ?? Infinity, from));
    return at;
  };

  let i = 0;
  while (i < src.length) {
    const ch = src[i]!;

    if (ch === "\\" && i + 1 < src.length && PUNCT.test(src[i + 1]!)) {
      text += src[i + 1];
      i += 2;
      continue;
    }
    if (ch === "\n") {
      flush();
      out.push({ t: "br" });
      i++;
      continue;
    }

    if (ch === "`") {
      let n = 1;
      while (src[i + n] === "`") n++;
      const ticks = "`".repeat(n);
      const end = findClose(ticks, i + n, (at) => src[at - 1] !== "`" && src[at + n] !== "`");
      if (end !== -1) {
        flush();
        const v = src.slice(i + n, end).replace(/\n/g, " ");
        out.push({ t: "code", v: /^ .*[^ ].* $/.test(v) ? v.slice(1, -1) : v });
        i = end + n;
        continue;
      }
      text += ticks;
      i += n;
      continue;
    }

    const two = src.slice(i, i + 2);
    if ((two === "**" || two === "__" || two === "~~") && src[i + 2] && !/\s/.test(src[i + 2]!)) {
      const end = findClose(two, i + 3, (at) => !/\s/.test(src[at - 1]!));
      if (end !== -1) {
        flush();
        out.push({ t: two === "~~" ? "s" : "b", c: inline(src.slice(i + 2, end), new Map()) });
        i = end + 2;
        continue;
      }
    }

    if ((ch === "*" || ch === "_") && src[i + 1] && !/\s/.test(src[i + 1]!) && src[i + 1] !== ch) {
      const wordBefore = ch === "_" && i > 0 && /\w/.test(src[i - 1]!);
      if (!wordBefore) {
        const end = findClose(
          ch,
          i + 2,
          (at) =>
            !/\s/.test(src[at - 1]!) &&
            src[at + 1] !== ch &&
            src[at - 1] !== ch &&
            !(ch === "_" && /\w/.test(src[at + 1] ?? "")),
        );
        if (end !== -1) {
          flush();
          out.push({ t: "i", c: inline(src.slice(i + 1, end), new Map()) });
          i = end + 1;
          continue;
        }
      }
    }

    if (ch === "[") {
      const close = src.indexOf("](", i + 1);
      const nl = src.indexOf("\n", i);
      if (close !== -1 && (nl === -1 || close < nl)) {
        const end = src.indexOf(")", close + 2);
        const href = end === -1 ? "" : src.slice(close + 2, end).trim();
        if (end !== -1 && href && !/\s/.test(href)) {
          flush();
          out.push({ t: "a", c: inline(src.slice(i + 1, close), new Map()), href });
          i = end + 1;
          continue;
        }
      }
    }

    text += ch;
    i++;
  }
  flush();
  return out;
}
