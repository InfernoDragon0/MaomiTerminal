<script lang="ts">
/**
 * Renders assistant Markdown (D83) from the tree of `markdown.ts` with `h()`. Every transcript string ends
 * up as a text node, never as HTML (checklist C3 / I1). Links are styled text with the URL as a tooltip and do not
 * navigate; inside a chat that provides an opener (`chatLinks.ts`), a click on a file or http(s) link asks the host
 * to open it (a file in its own tab, a web page after the host's confirmation). Inside the chat panel
 * (`chatBoard.ts`), card ids and titles and plan ids of the board become chips with a hover preview that open
 * the card or plan in the dashboard.
 */
import { computed, defineComponent, h, ref, type VNode, type VNodeArrayChildren } from "vue";
import {
  cardBlock,
  useBoardRefs,
  type BoardRefs,
  type BoardRefTarget,
  type CardBlock,
  type RefSegment,
} from "../chatBoard.js";
import { codePathHref, isImagePath, linkTarget, useChatLinks, type ChatLinks } from "../chatLinks.js";
import ChatPathImage from "./ChatPathImage.vue";
import { parseMarkdown, type Block, type Inline } from "../markdown.js";

/** The opener of the tree being rendered (render is synchronous; set around `blocks`). */
let links: ChatLinks | null = null;
let refs: BoardRefs | null = null;
/** Cards this turn already showed as a block (earlier replies, then this one): later mentions stay chips. */
let shownCards: Set<string> = new Set();

/** A card ref that gets its block: the first mention of a card the loaded board has. */
function blockFor(ref: BoardRefTarget): CardBlock | null {
  if (!refs || ref.kind !== "card" || shownCards.has(ref.cardId)) return null;
  return cardBlock(refs.board(), ref.cardId);
}

/**
 * The card's ▾ fold: the rest of the description line, plan · state · size · agent and the task list. The list
 * renders only while the fold is open (a closed fold has none in the DOM).
 */
const CardFold = defineComponent({
  props: { d: { type: Object as () => CardBlock, required: true } },
  setup(props) {
    const open = ref(false);
    // The fold toggles in place: its clicks must not open the card.
    const stop = (e: Event) => e.stopPropagation();
    return () => {
      const d = props.d;
      const now = d.column !== "done" ? d.tasks.findIndex((t) => !t.done) : -1;
      return h(
        "details",
        {
          class: "mc-more",
          onClick: stop,
          onKeydown: stop,
          onToggle: (e: Event) => (open.value = (e.target as HTMLDetailsElement).open),
        },
        [
          h("summary", { title: "More details" }, [
            h("span", { class: "mc-desc" }, d.desc || d.meta),
            h("span", { class: "mc-chev", "aria-hidden": "true" }, "▾"),
          ]),
          h("div", { class: "mc-extra" }, [
            h("div", { class: "mc-meta" }, d.meta),
            open.value && d.tasks.length
              ? h(
                  "ul",
                  { class: "mc-tasklist", "aria-label": "Tasks" },
                  d.tasks.map((t, i) =>
                    h("li", { class: ["mc-task", { done: t.done, now: i === now }] }, [
                      h("span", { class: "mc-chk", "aria-hidden": "true" }, t.done ? "✓" : ""),
                      h("span", t.text),
                    ]),
                  ),
                )
              : null,
          ]),
        ],
      );
    };
  },
});

/** The card in place (title, state, task progress with a bar that shimmers while in progress, now, what it is). */
function cardNode(ref: BoardRefTarget & { kind: "card" }, d: CardBlock): VNode {
  const opener = refs!;
  const go = (e: Event) => {
    e.preventDefault();
    opener.open(ref);
  };
  return h(
    "div",
    {
      class: ["md-card", `md-card--${d.column}`],
      role: "link",
      tabindex: 0,
      title: "Open card ↗",
      "aria-label": `Card ${d.title}, ${d.percent}% done`,
      onClick: go,
      onKeydown: (e: KeyboardEvent) => {
        if (e.key === "Enter") go(e);
      },
    },
    [
      h("div", { class: "mc-top" }, [
        h("b", { class: "mc-title" }, d.title),
        d.type
          ? h(
              "span",
              { class: "mc-type", style: { "--tc": `var(--mw-${d.type.color})` }, title: "Card type" },
              d.type.label,
            )
          : null,
        h("span", { class: "mc-tasks" }, d.total ? `${d.done}/${d.total} tasks` : `${d.percent}%`),
      ]),
      h("div", { class: ["mc-bar", { live: d.column === "in-progress" }] }, [
        h("i", { style: { width: `${Math.max(0, Math.min(100, d.percent))}%` } }),
      ]),
      h(CardFold, { d }),
    ],
  );
}

/**
 * A paragraph with its first mention of each card split out: the text before, the card block, the text after
 * (the comma, dash or · left at the split is dropped). Ids in bold or italic text split too; tables keep chips.
 * Other refs and later mentions of a shown card stay chips.
 */
function paragraph(c: Inline[]): VNode[] {
  if (!refs) return [h("p", inlines(c))];
  const out: VNode[] = [];
  // Text pieces stay strings (with their bold / italic tag) until the flush, so the separator next to a block
  // can be trimmed off them.
  type Piece = { s: string; tag?: "strong" | "em" } | VNode;
  let cur: Piece[] = [];
  let trimLead = false;
  const isText = (x: Piece | undefined): x is { s: string; tag?: "strong" | "em" } =>
    !!x && typeof (x as { s?: unknown }).s === "string";
  const push = (s: string, tag?: "strong" | "em") => {
    let t = s;
    if (trimLead) t = t.replace(/^[\s,;:)·–—-]+/, "");
    if (!t) return;
    trimLead = false;
    cur.push(tag ? { s: t, tag } : { s: t });
  };
  const flush = () => {
    const last = cur[cur.length - 1];
    if (isText(last)) {
      const t = last.s.replace(/[\s,;:(·–—-]+$/, "");
      if (t) cur[cur.length - 1] = { ...last, s: t };
      else cur.pop();
    }
    if (cur.some((x) => !isText(x) || x.s.trim()))
      out.push(
        h(
          "p",
          cur.map((x) => (isText(x) ? (x.tag ? h(x.tag, x.s) : x.s) : x)),
        ),
      );
    cur = [];
  };
  const seg = (s: RefSegment, tag?: "strong" | "em") => {
    if (typeof s === "string") return push(s, tag);
    const d = blockFor(s.ref);
    if (d && s.ref.kind === "card") {
      shownCards.add(s.ref.cardId);
      flush();
      out.push(cardNode(s.ref, d));
      trimLead = true;
      return;
    }
    trimLead = false;
    const chip = refChip(s.text, s.ref);
    cur.push(tag ? h(tag, [chip]) : chip);
  };
  // Bold or italic text that names a card due a block splits like plain text (nested marks stay as they are).
  const blockIn = (v: string) =>
    refs!
      .matcher()
      .split(v)
      .some((s) => typeof s !== "string" && !!blockFor(s.ref));
  for (const n of c) {
    if (n.t === "text") {
      for (const s of refs.matcher().split(n.v)) seg(s);
      continue;
    }
    if ((n.t === "b" || n.t === "i") && n.c.every((x) => x.t === "text") && n.c.some((x) => blockIn(x.v))) {
      const tag = n.t === "b" ? "strong" : "em";
      for (const x of n.c) for (const s of refs.matcher().split((x as { v: string }).v)) seg(s, tag);
      continue;
    }
    if (n.t === "code") {
      const segs = refs.matcher().split(n.v);
      const only = segs.length === 1 ? segs[0] : undefined;
      if (only && typeof only !== "string" && only.ref.kind === "card") {
        seg(only);
        continue;
      }
    }
    trimLead = false;
    for (const v of inlines([n])) cur.push(typeof v === "string" ? { s: v } : (v as VNode));
  }
  flush();
  return out;
}

function refChip(text: string, ref: BoardRefTarget): VNode {
  const opener = refs!;
  const go = (e: Event) => {
    e.preventDefault();
    opener.open(ref);
  };
  return h(
    "span",
    {
      class: ["md-ref", `md-ref--${ref.kind}`],
      role: "link",
      tabindex: 0,
      "aria-label": `${ref.title} (${ref.sub})`,
      onClick: go,
      onKeydown: (e: KeyboardEvent) => {
        if (e.key === "Enter") go(e);
      },
    },
    [
      text,
      h("span", { class: "md-ref-pop", "aria-hidden": "true" }, [
        h("b", ref.title),
        h("span", ref.sub),
        h(
          "span",
          { class: "go" },
          ref.kind === "card" ? "Open card ↗" : ref.kind === "plan" ? "Open plan board ↗" : "Open plans ↗",
        ),
      ]),
    ],
  );
}

/** A link to an image file Claude named gets the picture under it (the chat panel only). */
function withPreview(href: string, node: VNode): VNodeArrayChildren {
  if (!links?.readImage || links.webOnly || !isImagePath(href) || /^https?:/i.test(href)) return [node];
  return [node, h(ChatPathImage, { path: href.replace(/#L\d+$/, "") })];
}

/** Text with the board's refs as chips (plain text outside the chat panel). */
function withRefs(text: string): VNodeArrayChildren {
  if (!refs) return [text];
  return refs
    .matcher()
    .split(text)
    .map((seg) => (typeof seg === "string" ? seg : refChip(seg.text, seg.ref)));
}

function link(href: string, children: VNodeArrayChildren): VNode {
  const target = links ? linkTarget(href, links.cwd()) : null;
  if (!links || !target || (links.webOnly && target.kind !== "web"))
    return h("span", { class: "md-link", title: href }, children);
  const opener = links;
  const go = (e: Event) => {
    e.preventDefault();
    opener.open(target);
  };
  return h(
    "a",
    {
      class: "md-link md-link--on",
      role: "link",
      tabindex: 0,
      title: target.kind === "file" ? `Open ${href} in a tab` : `Open ${href}`,
      onClick: go,
      onKeydown: (e: KeyboardEvent) => {
        if (e.key === "Enter") go(e);
      },
    },
    children,
  );
}

function inlines(nodes: Inline[]): VNodeArrayChildren {
  return nodes.flatMap((n): VNodeArrayChildren => {
    switch (n.t) {
      case "text":
        return withRefs(n.v);
      case "code": {
        // A path in inline code is an underlined link (the chat panel: file paths open in a tab).
        const href = links && !links.webOnly ? codePathHref(n.v) : null;
        if (href) return withPreview(href, link(href, [h("code", { class: "md-code md-path" }, n.v)]));
        // A board id alone in inline code (`m-…`) is a ref chip too.
        const segs = refs ? refs.matcher().split(n.v) : [n.v];
        const only = segs.length === 1 ? segs[0] : undefined;
        if (only && typeof only !== "string") return [refChip(only.text, only.ref)];
        return [h("code", { class: "md-code" }, n.v)];
      }
      case "br":
        return [h("br")];
      case "b":
        return [h("strong", inlines(n.c))];
      case "i":
        return [h("em", inlines(n.c))];
      case "s":
        return [h("s", inlines(n.c))];
      case "a":
        return withPreview(n.href, link(n.href, inlines(n.c)));
    }
  });
}

function blocks(nodes: Block[]): VNode[] {
  return nodes.flatMap((b): VNode | VNode[] => {
    switch (b.t) {
      case "p":
        return paragraph(b.c);
      case "h":
        return h("div", { class: ["md-h", `md-h${b.level}`] }, inlines(b.c));
      case "code":
        return h("pre", { class: "md-pre", "data-lang": b.lang || undefined }, [h("code", b.v)]);
      case "quote":
        return h("blockquote", blocks(b.c));
      case "list":
        return h(
          b.ordered ? "ol" : "ul",
          b.ordered && b.start !== 1 ? { start: b.start } : {},
          b.items.map((item) => h("li", blocks(item))),
        );
      case "table":
        return h("div", { class: "md-table" }, [
          h("table", [
            h("thead", [
              h(
                "tr",
                b.head.map((c, k) => h("th", { style: align(b.align[k]) }, inlines(c))),
              ),
            ]),
            h(
              "tbody",
              b.rows.map((r) =>
                h(
                  "tr",
                  r.map((c, k) => h("td", { style: align(b.align[k]) }, inlines(c))),
                ),
              ),
            ),
          ]),
        ]);
      case "hr":
        return h("hr");
    }
  });
}

function align(a: string | null | undefined): Record<string, string> | undefined {
  return a ? { textAlign: a } : undefined;
}

export default defineComponent({
  name: "MarkdownText",
  props: {
    source: { type: String, required: true },
    /** Cards earlier replies of the same turn showed as blocks (one block per card per turn). */
    seenCards: { type: Array as () => string[], default: () => [] },
  },
  setup(props) {
    const tree = computed(() => parseMarkdown(props.source));
    const opener = useChatLinks();
    const boardRefs = useBoardRefs();
    return () => {
      links = opener;
      refs = boardRefs;
      shownCards = new Set(props.seenCards);
      try {
        return h("div", { class: "md" }, blocks(tree.value));
      } finally {
        links = null;
        refs = null;
      }
    };
  },
});
</script>

<style scoped>
.md {
  overflow-wrap: anywhere;
}
.md :deep(> :first-child) {
  margin-top: 0;
}
.md :deep(> :last-child) {
  margin-bottom: 0;
}
.md :deep(p),
.md :deep(ul),
.md :deep(ol),
.md :deep(blockquote),
.md :deep(.md-pre),
.md :deep(.md-table) {
  margin: 0 0 8px;
}
.md :deep(li > p) {
  margin: 0;
}
.md :deep(li > ul),
.md :deep(li > ol) {
  margin: 2px 0 0;
}
.md :deep(ul),
.md :deep(ol) {
  padding-left: 20px;
}
.md :deep(.md-h) {
  margin: 10px 0 6px;
  font-weight: 600;
  color: var(--mw-heading, var(--mw-fg-strong));
}
.md :deep(.md-h1) {
  font-size: 1.3em;
}
.md :deep(.md-h2) {
  font-size: 1.18em;
}
.md :deep(.md-h3) {
  font-size: 1.06em;
}
.md :deep(strong) {
  color: var(--mw-fg-strong, var(--mw-fg));
}
.md :deep(.md-code),
.md :deep(.md-pre) {
  font-family: var(--mw-font-mono);
  font-size: 0.95em;
  background: var(--mw-code-bg);
  border-radius: 3px;
}
.md :deep(.md-code) {
  padding: 1px 4px;
}
.md :deep(.md-pre) {
  padding: 6px 8px;
  overflow-x: auto;
  white-space: pre;
  overflow-wrap: normal;
}
.md :deep(blockquote) {
  padding-left: 10px;
  border-left: 3px solid var(--mw-border);
  color: var(--mw-muted);
}
.md :deep(hr) {
  border: 0;
  border-top: 1px solid var(--mw-border);
  margin: 10px 0;
}
.md :deep(.md-link) {
  color: var(--mw-accent-bright, var(--mw-accent));
  text-decoration: underline;
  cursor: help;
}
.md :deep(.md-link--on) {
  cursor: pointer;
}
/* A file path from inline code (mockup chat-panel .flink): mono, no code box, a soft accent underline. */
.md :deep(.md-link:has(.md-path)) {
  color: var(--mw-fg-emph);
  text-decoration-color: color-mix(in srgb, var(--mw-accent) 60%, transparent);
  text-underline-offset: 2px;
}
.md :deep(.md-link .md-path) {
  padding: 0;
  background: none;
}
.md :deep(.md-link--on:hover),
.md :deep(.md-link--on:focus-visible) {
  color: var(--mw-accent-bright, var(--mw-accent));
  text-decoration-color: currentColor;
}
/* A card Claude names, in place: title, type and tasks, a bar, one description line with a ▾ fold. Status
   shows as the full border mixed with its fixed colour plus a top tint (design rule: no left stripes). */
.md :deep(.md-card) {
  --k: var(--mw-border-strong);
  display: grid;
  /* minmax(0, 1fr): the one-line description must not widen the card past the chat. */
  grid-template-columns: minmax(0, 1fr);
  min-width: 0;
  gap: 4px;
  margin: 6px 0 8px;
  padding: 8px 10px;
  font-size: 12px;
  background: linear-gradient(
    180deg,
    color-mix(in srgb, var(--k) 10%, var(--mw-panel2)),
    var(--mw-panel2) 70%
  );
  border: 1px solid color-mix(in srgb, var(--k) 50%, var(--mw-border));
  border-radius: 8px;
  cursor: pointer;
}
.md :deep(.md-card--in-progress) {
  --k: var(--mw-now);
}
.md :deep(.md-card--review),
.md :deep(.md-card--blocked) {
  --k: var(--mw-warn);
}
.md :deep(.md-card--done) {
  --k: var(--mw-ok);
}
.md :deep(.md-card:hover),
.md :deep(.md-card:focus-visible) {
  border-color: var(--mw-accent);
  outline: none;
}
.md :deep(.mc-top) {
  display: flex;
  align-items: baseline;
  gap: 8px;
}
.md :deep(.mc-title) {
  flex: 1;
  min-width: 0;
  font-size: 12.5px;
  color: var(--mw-fg-emph);
}
/* Top right, as on the plan board's card face: the type badge in its colour, then the task count. */
.md :deep(.mc-type),
.md :deep(.mc-tasks) {
  flex: none;
  padding: 0 6px;
  font-size: 11px;
  line-height: 16px;
  border-radius: 5px;
}
.md :deep(.mc-type) {
  font-weight: 650;
  color: var(--tc, var(--mw-fg));
  background: color-mix(in srgb, var(--tc, var(--mw-muted)) 13%, transparent);
}
.md :deep(.mc-tasks) {
  font-variant-numeric: tabular-nums;
  color: var(--mw-fg);
  background: var(--mw-track);
}
.md :deep(.mc-meta),
.md :deep(.mc-desc) {
  color: var(--mw-muted);
}
/* Task list in the fold: a green tick for done, an empty box for open, the current one in full colour. */
.md :deep(.mc-tasklist) {
  display: grid;
  gap: 1px;
  margin: 4px 0 0;
  padding: 0;
  list-style: none;
}
.md :deep(.mc-task) {
  display: flex;
  align-items: baseline;
  gap: 6px;
  color: var(--mw-muted);
}
.md :deep(.mc-task.now) {
  color: var(--mw-fg-emph);
  font-weight: 600;
}
.md :deep(.mc-chk) {
  display: inline-grid;
  flex: none;
  place-items: center;
  width: 13px;
  height: 13px;
  font-size: 9.5px;
  font-weight: 700;
  border: 1px solid var(--mw-border-strong);
  border-radius: 3px;
  transform: translateY(2px);
}
.md :deep(.mc-task.done .mc-chk) {
  color: var(--mw-ok);
  background: color-mix(in srgb, var(--mw-ok) 14%, transparent);
  border-color: color-mix(in srgb, var(--mw-ok) 45%, transparent);
}
/* One description line; ▾ opens the rest (whole description, plan · state · size · agent, current task). */
.md :deep(.mc-more) {
  min-width: 0;
}
.md :deep(.mc-more > summary) {
  display: flex;
  min-width: 0;
  align-items: baseline;
  gap: 6px;
  list-style: none;
  cursor: pointer;
}
.md :deep(.mc-more > summary::-webkit-details-marker) {
  display: none;
}
.md :deep(.mc-more .mc-desc) {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.md :deep(.mc-more[open] .mc-desc) {
  white-space: normal;
}
.md :deep(.mc-chev) {
  flex: none;
  padding: 0 4px;
  color: var(--mw-muted);
  border-radius: 4px;
  transition: transform 0.15s;
}
.md :deep(.mc-more > summary:hover .mc-chev),
.md :deep(.mc-more > summary:focus-visible .mc-chev) {
  color: var(--mw-fg-emph);
  background: var(--mw-track);
}
.md :deep(.mc-more[open] .mc-chev) {
  transform: rotate(180deg);
}
.md :deep(.mc-extra) {
  display: grid;
  gap: 2px;
  margin-top: 4px;
}
.md :deep(.mc-bar) {
  height: 4px;
  border-radius: 2px;
  background: var(--mw-border);
  overflow: hidden;
}
.md :deep(.mc-bar > i) {
  display: block;
  height: 100%;
  border-radius: 2px;
  background: var(--mw-ok);
}
/* In progress: the fill shimmers, one 200% tile per loop so it never jumps. */
.md :deep(.mc-bar.live > i) {
  background: linear-gradient(
    90deg,
    var(--mw-now),
    color-mix(in srgb, var(--mw-now) 45%, white),
    var(--mw-now)
  );
  background-size: 200% 100%;
  animation: mc-shimmer 1.6s linear infinite;
}
@keyframes mc-shimmer {
  from {
    background-position: 0% 0;
  }
  to {
    background-position: -200% 0;
  }
}
@media (prefers-reduced-motion: reduce) {
  .md :deep(.mc-bar.live > i) {
    animation: none;
  }
}
/* Board ref chip (mockup chat-panel v16 .ref): a quiet pill; the preview shows on hover or focus. */
.md :deep(.md-ref) {
  position: relative;
  display: inline-flex;
  align-items: center;
  padding: 0 6px;
  margin: 0 1px;
  font: 600 11.5px/18px var(--mw-font);
  color: var(--mw-fg-emph);
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 9px;
  cursor: pointer;
  white-space: nowrap;
}
.md :deep(.md-ref::before) {
  content: "";
  width: 6px;
  height: 6px;
  margin-right: 5px;
  border-radius: 2px;
  background: var(--mw-accent);
}
.md :deep(.md-ref--plan::before) {
  border-radius: 50%;
}
.md :deep(.md-ref:hover),
.md :deep(.md-ref:focus-visible) {
  border-color: var(--mw-accent);
  outline: none;
}
.md :deep(.md-ref-pop) {
  display: none;
  position: absolute;
  z-index: 5;
  left: 0;
  top: calc(100% + 6px);
  width: 240px;
  padding: 8px 10px;
  gap: 4px;
  white-space: normal;
  font-weight: 400;
  text-align: left;
  color: var(--mw-fg);
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 8px;
  box-shadow: var(--mw-shadow);
}
.md :deep(.md-ref:hover .md-ref-pop),
.md :deep(.md-ref:focus-visible .md-ref-pop) {
  display: grid;
}
.md :deep(.md-ref-pop b) {
  font-size: 12px;
  color: var(--mw-fg-emph);
}
.md :deep(.md-ref-pop span) {
  font-size: 11.5px;
  color: var(--mw-muted);
}
.md :deep(.md-ref-pop .go) {
  font-weight: 600;
  color: var(--mw-accent);
}
.md :deep(.md-table) {
  overflow-x: auto;
}
.md :deep(table) {
  border-collapse: collapse;
}
.md :deep(th),
.md :deep(td) {
  padding: 3px 8px;
  border: 1px solid var(--mw-border);
  text-align: left;
  vertical-align: top;
}
.md :deep(th) {
  font-weight: 600;
  background: var(--mw-panel);
}
</style>
