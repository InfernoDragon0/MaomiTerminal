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
