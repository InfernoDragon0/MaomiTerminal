/**
 * Stub of AgentSummary `shared/ui/src/chatBoard.ts`. The remote page has no board, so board refs in Claude's text
 * stay plain text and maomi-board tool calls show as ordinary tool rows. The types are kept so the copied
 * MarkdownText / ChatToolRow compile unchanged.
 */
export interface ChatBoard {
  projectKey: string;
}

export interface BoardToolRow {
  label: string;
  meta: string;
  review: boolean;
  mockupId?: string;
}

export interface CardBlock {
  title: string;
  meta: string;
  percent: number;
  done: number;
  total: number;
  current?: string;
  tasks: { text: string; done: boolean }[];
  desc: string;
  column: string;
  type?: { label: string; color: string };
}

export type BoardRefTarget =
  | { kind: "card"; projectKey: string; planId: string; cardId: string; title: string; sub: string }
  | { kind: "plan"; projectKey: string; planId: string; title: string; sub: string }
  | { kind: "decision"; projectKey: string; planId?: string; title: string; sub: string };

export type RefSegment = string | { text: string; ref: BoardRefTarget };

export interface RefMatcher {
  split(text: string): RefSegment[];
}

export interface BoardRefs {
  matcher(): RefMatcher;
  open(ref: BoardRefTarget): void;
  board(): ChatBoard | null;
  openMockup(projectKey: string, mockupId: string): void;
}

export function boardMockupId(_name: string, _input: string): string | null {
  return null;
}

export function boardToolRow(_name: string, _input: string, _board: ChatBoard | null): BoardToolRow | null {
  return null;
}

export function cardBlock(_board: ChatBoard | null, _cardId: string): CardBlock | null {
  return null;
}

/** No board on this page. */
export function useBoardRefs(): BoardRefs | null {
  return null;
}
