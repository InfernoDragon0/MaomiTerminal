/**
 * Clickable links in the Agent HQ chat. A reply's Markdown links and a tool's file stay inert text unless the
 * drawer provides an opener (`provideChatLinks`): then a file opens in its own editor tab (`openFile`, the host
 * checks the folder) and an http(s) link in the browser after the host's confirmation (`openLink`). Nothing opens
 * without a click; other schemes (`vscode:`, `javascript:`, `mailto:` …) and network paths never do.
 */
import type { ChatImage } from "@maomi/core";
import { inject, provide, type InjectionKey } from "vue";


export type ChatLinkTarget = { kind: "file"; path: string; line?: number } | { kind: "web"; url: string };

/** `#L42`, `#L42-L51`, `#L42C3`: the first line number. */
const LINE_ANCHOR = /#L(\d+)(?:C\d+)?(?:-L?\d+(?:C\d+)?)?$/i;

function isAbsolutePath(p: string): boolean {
  return /^[A-Za-z]:[\\/]/.test(p) || (p.startsWith("/") && !p.startsWith("//"));
}

/** A link's target, or `null` when it should stay inert. Relative paths resolve against the session folder `cwd`. */
export function linkTarget(href: string, cwd?: string): ChatLinkTarget | null {
  const raw = href.trim();
  if (!raw || raw.length > 4096) return null;
  if (/^https?:\/\//i.test(raw)) return { kind: "web", url: raw };
  let rest = raw;
  if (/^file:\/\//i.test(rest)) {
    rest = rest.replace(/^file:\/\/(localhost)?/i, "");
    if (!rest.startsWith("/")) return null; // file://server/… names a network host
    if (/^\/[A-Za-z]:[\\/]/.test(rest)) rest = rest.slice(1);
  } else if (/^[A-Za-z][A-Za-z0-9+.-]*:/.test(rest) && !/^[A-Za-z]:[\\/]/.test(rest)) return null;
  if (/^[\\/]{2}/.test(rest)) return null; // UNC / network
  let line: number | undefined;
  const anchor = LINE_ANCHOR.exec(rest);
  if (anchor) {
    line = Number(anchor[1]);
    rest = rest.slice(0, anchor.index);
  } else rest = rest.replace(/#.*$/, "");
  try {
    rest = decodeURI(rest);
  } catch {
    // keep it as written
  }
  if (!rest || rest.includes("\0")) return null;
  let path = rest;
  if (!isAbsolutePath(path)) {
    if (!cwd) return null;
    path = `${cwd.replace(/[\\/]+$/, "")}/${path.replace(/^\.[\\/]/, "")}`;
  }
  return line && line > 0 ? { kind: "file", path, line } : { kind: "file", path };
}

/**
 * A file path Claude wrote as inline code (`src/a.ts`, `src/a.ts:42`, `C:\x\b.vue`) as a link href (`…#L42`), or
 * `null` for code that is not clearly a path: it needs a folder separator and a file extension, so `npm test`,
 * `a.b` or `LimitWindow` stay code. The host still checks the folder before opening.
 */
const CODE_PATH = /^((?:[A-Za-z]:)?[\\/]?(?:[\w.@-]+[\\/])+[\w.@-]*\.[A-Za-z0-9]{1,10})(?::(\d{1,7}))?$/;

/** A path to a picture the chat can preview (PNG / JPEG / GIF / WebP). */
export function isImagePath(href: string): boolean {
  return /\.(?:png|jpe?g|gif|webp)$/i.test(href.replace(/#L\d+$/, ""));
}

export function codePathHref(code: string): string | null {
  const m = CODE_PATH.exec(code.trim());
  if (!m || m[1]!.includes("..")) return null;
  return m[2] ? `${m[1]}#L${m[2]}` : m[1]!;
}

/**
 * `path` (absolute, or relative to `cwd`) relative to the repository folder `root`, `/`-separated; `null` when it
 * is outside `root` or climbs out with `..`.
 */
export function repoRelative(path: string, cwd: string, root: string): string | null {
  const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "");
  const abs = /^(?:[A-Za-z]:)?\//.test(norm(path)) ? norm(path) : `${norm(cwd)}/${norm(path)}`;
  const r = norm(root);
  if (abs.toLowerCase() !== r.toLowerCase() && !abs.toLowerCase().startsWith(`${r.toLowerCase()}/`))
    return null;
  const rel = abs.slice(r.length + 1);
  if (!rel || rel.split("/").some((seg) => seg === "..")) return null;
  return rel;
}

export interface ChatLinks {
  /** The session folder relative links resolve against. */
  cwd(): string | undefined;
  open(target: ChatLinkTarget): void;
  /** Shows the file's changes (HEAD ↔ working tree) in the editor; absent where diffs cannot open. */
  diff?(path: string): void;
  /** Shows an image of the chat in an editor tab; absent where tabs cannot open (desktop, Agent HQ). */
  openImage?(image: ChatImage): void;
  /** Reads an image file Claude named (for its preview); absent outside the chat panel. */
  readImage?(path: string): Promise<ChatImage | null>;
  /** Only http(s) links are clickable (text from the web, e.g. an issue body: a file path in it stays inert). */
  webOnly?: boolean;
}

const CHAT_LINKS: InjectionKey<ChatLinks> = Symbol("maomi-chat-links");

/** The remote page opens no files or links (no provideChatLinks): they stay inert text. */
/**
 * Makes the http(s) links under this component clickable through `open` (the host's own confirmation before the
 * browser opens); file paths and every other scheme stay inert. For Markdown that did not come from this machine.
 */
export function provideWebLinks(open: (url: string) => void): void {
  provide(CHAT_LINKS, {
    cwd: () => undefined,
    webOnly: true,
    open(target) {
      if (target.kind === "web") open(target.url);
    },
  });
}

/** The opener, when an ancestor provided one (else links stay inert). */
export function useChatLinks(): ChatLinks | null {
  return inject(CHAT_LINKS, null);
}
