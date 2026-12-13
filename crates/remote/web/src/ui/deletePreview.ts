/**
 * The Maomi delete preview inside a permission prompt's reason (bridge/maomi-hook.js formatPreview and
 * boardPreviewText): a header line, one `- path  (what)  ← by arg` line per target, then ⚠ notes. The chat shows
 * such a prompt as a delete card with the list. Pure.
 */
export interface DeletePreviewItem {
  /** The path, or a board item ("card m-1 on p-2: title") */
  path: string;
  /** "file · 198 B", "folder · 1 files · 40 KB", "not found: nothing to delete here"; "" when the line has none */
  what: string;
  /** The command that names it ("rm", "rmdir", …); "" when the line has none */
  by: string;
}

export interface DeletePreviewView {
  /** "(the agent checked it)": the agent was shown this list first */
  checked: boolean;
  /** "3 targets, 3 files, 81 KB" or "board delete, cannot be undone" */
  summary: string;
  items: DeletePreviewItem[];
  /** ⚠ lines, "… and N more" and anything else after the header */
  notes: string[];
}

const HEAD = /^Maomi delete preview( \(the agent checked it\))?: (.+)$/;
const ITEM = /^- (.+?) {2}\((.+?)\)(?: {2}← (\S+).*)?$/;

/** The parsed preview when `reason` is one, else `null`. */
export function parseDeletePreview(reason: string | undefined): DeletePreviewView | null {
  if (reason === undefined) return null;
  const lines = reason.split(/\r?\n/).map((l) => l.trimEnd());
  const head = HEAD.exec(lines[0] ?? "");
  if (!head) return null;
  const view: DeletePreviewView = { checked: head[1] !== undefined, summary: head[2]!, items: [], notes: [] };
  for (const line of lines.slice(1)) {
    if (line === "") continue;
    if (line.startsWith("- …")) {
      view.notes.push(line.slice(2));
      continue;
    }
    const m = ITEM.exec(line);
    if (m) view.items.push({ path: m[1]!, what: m[2]!, by: m[3] ?? "" });
    else if (line.startsWith("- ")) view.items.push({ path: line.slice(2), what: "", by: "" });
    else view.notes.push(line);
  }
  return view;
}
