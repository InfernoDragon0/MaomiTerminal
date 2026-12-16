/** Shapes of the remote server's own actions and panels (`crates/remote/PROTOCOL.md`). */

export type PanelStatus = "none" | "idle" | "working" | "waiting" | "error";

export interface Panel {
  id: string;
  chatId: string;
  cwd: string;
  title?: string;
  sessionId?: string;
  status: PanelStatus;
}

export interface FolderRoot {
  path: string;
  label: string;
  kind: "trusted" | "open";
}

export interface FolderDir {
  path: string;
  parent?: string;
  dirs: string[];
}

/** One past Claude session of a pane's folder (`chatSessions`). */
export interface PastSession {
  sessionId: string;
  /** Last activity, epoch ms. */
  at: number;
  title: string;
  /** The session the pane runs now. */
  current: boolean;
}

/** One open plan of the folder's Maomi board (`chatPlans`). */
/** A board column of an open plan, with its card titles in board order. */
export interface OpenColumn {
  /** `backlog`, `in-progress`, `review`, `blocked` or `done`. */
  column: string;
  label: string;
  /** The first 50 card titles; `chatPlanCards` pages through the rest. */
  cards: string[];
  /** Cards in the column. */
  total: number;
}

export interface OpenPlan {
  id: string;
  title: string;
  /** 0 to 100. */
  percent: number;
  /** Columns that hold cards; empty when the plan could not be read. */
  columns: OpenColumn[];
}
