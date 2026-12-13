/**
 * The chat composer's suggestions (plan p-mwwxaoaechi5, card m-mwwxaoafnee0): `/` at the start of the message lists
 * the chat's slash commands, `@` before a word lists the folder's files. Pure text helpers; the composer draws the
 * list and the host answers the lookups.
 */
import type { ChatCommand, ChatEditorContext } from "@maomi/core";

export type SuggestTrigger =
  { kind: "command"; query: string; start: number } | { kind: "file"; query: string; start: number };

const MAX_COMMANDS = 12;

/** What the caret is typing: a slash command (first word of the message) or an @-mention, else `null`. */
export function suggestTrigger(text: string, caret: number): SuggestTrigger | null {
  const before = text.slice(0, caret);
  const slash = /^\/(\S*)$/.exec(before);
  if (slash) return { kind: "command", query: slash[1]!, start: 0 };
  const at = /(^|\s)@([^\s@]*)$/.exec(before);
  if (at) return { kind: "file", query: at[2]!, start: before.length - at[2]!.length - 1 };
  return null;
}

/** Commands whose name starts with the query, then those that contain it. */
export function filterCommands(commands: readonly ChatCommand[], query: string): ChatCommand[] {
  const q = query.toLowerCase();
  const starts = commands.filter((c) => c.name.toLowerCase().startsWith(q));
  const contains = q
    ? commands.filter((c) => !c.name.toLowerCase().startsWith(q) && c.name.toLowerCase().includes(q))
    : [];
  return [...starts, ...contains].slice(0, MAX_COMMANDS);
}

/** A file path as an @-mention; a path with spaces is quoted. */
export function mentionOf(path: string): string {
  return /\s/.test(path) ? `@"${path}"` : `@${path}`;
}

/** The text with the trigger replaced by `insert` and a space after it, and the caret after that space. */
export function applySuggestion(
  text: string,
  caret: number,
  trigger: SuggestTrigger,
  insert: string,
): { text: string; caret: number } {
  const head = text.slice(0, trigger.start) + insert + " ";
  const tail = text.slice(caret).replace(/^ /, "");
  return { text: head + tail, caret: head.length };
}

/** The chip of the editor context: "selection · usage.ts L12–14" or the open file's name. */
export function contextLabel(c: ChatEditorContext): string {
  const name = c.path.slice(c.path.lastIndexOf("/") + 1);
  if (!c.text) return name;
  return c.startLine === c.endLine
    ? `selection · ${name} L${c.startLine}`
    : `selection · ${name} L${c.startLine}–${c.endLine}`;
}

/** The context as text sent after the message: the selection in a fenced block, or the open file's mention. */
export function contextText(c: ChatEditorContext): string {
  if (!c.text) return `(Open in the editor: ${mentionOf(c.path)})`;
  const lines = c.startLine === c.endLine ? `line ${c.startLine}` : `lines ${c.startLine}–${c.endLine}`;
  const fence = c.text.includes("```") ? "````" : "```";
  const cut = c.truncated ? "\n(selection cut)" : "";
  return `Selected in ${mentionOf(c.path)} (${lines}):\n${fence}\n${c.text}\n${fence}${cut}`;
}

/** Same file and lines: a dismissed chip stays away until the selection changes. */
export function contextKey(c: ChatEditorContext | null): string {
  return c ? `${c.path}:${c.startLine}-${c.endLine}:${c.text.length}` : "";
}
