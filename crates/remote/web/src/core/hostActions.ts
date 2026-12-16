/**
 * The actions the remote page calls (`crates/remote/PROTOCOL.md`, "Actions"). Trimmed from AgentSummary
 * `shared/core/src/hostActions.ts`: only the chat panel's calls, plus the `remote*` ones.
 */
import type {
  ChatCommand,
  ChatConfig,
  ChatInput,
  ChatMcpServer,
  ChatModelInfo,
  ChatModelsCache,
  ChatPromptAnswer,
} from "./chat/chatTypes.js";
import type { FolderDir, FolderRoot, OpenPlan, Panel, PastSession } from "./remote.js";
import type { TranscriptBlock, TranscriptPage, TranscriptPageRequest, TranscriptRef } from "./types.js";

export interface HostActions {
  remotePanels(): Promise<Panel[]>;
  remoteFolders(path?: string): Promise<{ roots: FolderRoot[] } | FolderDir>;
  remoteOpenPanel(cwd: string): Promise<Panel>;
  /** Closes the desktop tab; its Claude process ends. */
  remoteClosePanel(chatId: string): Promise<void>;
  /** The folder's past sessions, newest first. */
  chatSessions(chatId: string): Promise<PastSession[]>;
  /** Resumes a session of the folder, or starts a new chat without `sessionId`. */
  chatSwitch(chatId: string, sessionId?: string): Promise<void>;
  /** The folder's open board plans ("Where we left off"). */
  chatPlans(chatId: string): Promise<OpenPlan[]>;
  /** Up to 50 more card titles of one plan column, from `offset`. */
  chatPlanCards(chatId: string, planId: string, column: string, offset: number): Promise<string[]>;
  /** Subscribes this socket to a panel; returns the pane's stable chat id. */
  chatStart(request: { panel: string }): Promise<{ chatId: string }>;
  chatClose(chatId: string): Promise<void>;
  chatSend(chatId: string, input: ChatInput): Promise<void>;
  chatInterrupt(chatId: string): Promise<void>;
  chatStopTask(chatId: string, taskId: string): Promise<void>;
  chatBackgroundTask(chatId: string, toolUseId?: string): Promise<boolean>;
  chatMcpStatus(chatId: string): Promise<ChatMcpServer[]>;
  chatAnswerPrompt(chatId: string, promptId: string, answer: ChatPromptAnswer): Promise<void>;
  chatModels(chatId: string): Promise<ChatModelInfo[]>;
  chatModelsCached(): Promise<ChatModelsCache | null>;
  chatConfigure(chatId: string, config: ChatConfig): Promise<void>;
  chatCommands(chatId: string): Promise<ChatCommand[]>;
  chatUsage(chatId: string): Promise<null>;
  chatFindFiles(cwd: string, query: string): Promise<string[]>;
  getTranscriptPage(sessionId: string, request: TranscriptPageRequest): Promise<TranscriptPage | null>;
  getTranscriptBlock(sessionId: string, ref: TranscriptRef, agentId?: string): Promise<TranscriptBlock>;
}

export type HostActionName = keyof HostActions;
export type HostActionArgs<K extends HostActionName> = Parameters<HostActions[K]>;
export type HostActionResult<K extends HostActionName> = Awaited<ReturnType<HostActions[K]>>;
export type HostActionCall = { [K in HostActionName]: { name: K; args: HostActionArgs<K> } }[HostActionName];
