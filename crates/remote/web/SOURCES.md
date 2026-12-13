# Sources

`src/ui/` and `src/core/` are copies from AgentSummary (`F:/GitProjects/Automation/AgentSummary/shared/ui/src` and
`shared/core/src`), trimmed to the Maomi chat panel. `@maomi/core` resolves to `src/core/index.ts` (vite alias and
tsconfig path), so the copied imports stay unchanged. To re-sync, diff a file against its source and carry the change over.

Own code (not from AgentSummary): `src/main.ts`, `src/App.vue`, `src/app.css`, `src/screens/*`, `src/remote/*`,
`src/core/remote.ts`, `src/ui/components/ChatSessionMenu.vue` (new chat, resume, close tab),
`src/ui/components/ChatPlansMenu.vue` (the "Where we left off" flag), `dev/mock-server.mjs`, the build config and
the tests marked "own" below.

## `src/ui/components/` (from `shared/ui/src/components/`)

| File | Changes |
| --- | --- |
| `ChatPanel.vue` | Props are `{ panel }`; header with back button replaces `ChatSessionBar`; attaches with `chat.attach(panel)` and re-attaches (and reloads the transcript) when `state.epoch` changes; removed board context, reviews, plans, loadout, flag watch, editor context, Agent HQ `PermissionPanel` / `QuestionPanel`, session resume / new chat, idle close, resumed-session cache. Mobile CSS (`dvh`, no dimming on touch). |
| `ChatComposer.vue` | Image attach button with `<input type="file" accept="image/*">` (shared `addImages` with paste), Enter breaks the line on a touch keyboard, suggestion highlight on `pointerdown`, 16 px box text and 44 px targets on phones, wrapping button row. |
| `ChatModeMenu.vue`, `ChatModelPicker.vue` | Phone CSS only (44 px rows and buttons, `dvh`). |
| `ChatPromptPanel.vue` | The "Allow for this session" `title=` became a visible note; phone CSS. |
| `ChatMcpPanel.vue` | Read only: reconnect button and switch removed; phone CSS. |
| `ChatTimeline.vue` | `ChatDaydream` (board handoff card) removed. |
| `ChatUsageStrip.vue`, `ChatShellStrip.vue`, `ChatFold.vue` | Phone CSS appended (44 px targets, wrapping text). |
| `ChatClipText`, `ChatLiveText`, `ChatModeIcon`, `ChatPathImage`, `ChatShots`, `ChatSubagentStrip`, `ChatToolRow`, `ChatToolShots`, `ChatYouShots`, `MarkdownText`, `ModelBadge`, `SubagentThread` | Verbatim. |

Not copied: `ChatSessionBar`, `ChatWorkStrip`, `ChatDaydream` and its cards, `ChatLoadoutMenu`, `ChatSafeguardDialog`,
`ChatFlagChangesDialog`, `ChatPlansMenu`, `ChatReviewsMenu`, `PermissionPanel`, `QuestionPanel`, `MwSwitch`, `ChatFallback`.

## `src/ui/` modules (from `shared/ui/src/`)

| File | Changes |
| --- | --- |
| `chatSession.ts` | `start` / `retry` / `reset` replaced by `attach(panel)` (`chatStart` with `{ panel }`, chat id known before the answer, empty state per attach); `chatResync` bumps `transcriptTick`; `isSameCall` / `hidesTwin` removed (no Agent HQ twin). `applyChatEvent` and the rest are unchanged. |
| `transcriptPages.ts` | Added `reload()`. |
| `state.ts` | Rewritten small: init / theme / `remotePanels` / `link`, toasts, `epoch`, `online`, `device`, `panels`. Keeps `MAOMI_STATE` / `MAOMI_CLIENT`, `applyTheme`, `pushToast`, `createMaomiState`. |
| `composables.ts` | Reduced to `useMaomi`, `useNow`, `errorText`, `safeCall`. |
| `view.ts` | Reduced to `clip`. |
| `chatControls.ts` | Session menu / past sessions / open chats removed. |
| `chatLinks.ts` | `provideChatLinks` removed (files and links stay inert on this page). |
| `chatBoard.ts` | Stub: board refs, board tool rows and card blocks return nothing. |
| `protocol.ts` | Re-exports from `@maomi/core`, fewer names. |
| `chatTimeline.ts`, `chatUsage.ts`, `chatToolView.ts`, `chatLiveText.ts`, `composerSuggest.ts`, `deletePreview.ts`, `markdown.ts` | Verbatim. |
| `theme/*.css` | Verbatim (`tokens`, `base`, `primitives`, `aurora`, `mochi`, `luxcat`). |

## `src/core/` (from `shared/core/src/`)

| File | Changes |
| --- | --- |
| `chat/chatTypes.ts`, `chat/sdkUsage.ts`, `format.ts` | Verbatim. |
| `types.ts` | Extracted declarations the chat panel needs (transcript types, `Subagent`, `ClaudeLimits`, units). |
| `protocol.ts` | Rewritten to the remote frames: `init` with `remote`, `remotePanels`, `chatResync`, local `link`, `pageTheme()` (unknown skin becomes `aurora`). |
| `hostActions.ts` | Only the actions of `crates/remote/PROTOCOL.md`. |
| `uiClient.ts` | `call`, `onMessage`, `ready`, `dispose`; a `link` message that is not `open` rejects waiting calls. |
| `constants.ts` | `AGENT_KINDS`, `AGENT_LABELS` only. |
| `index.ts`, `remote.ts` | Own. |

## Tests (`test/`)

From AgentSummary `shared/ui/test/`, import paths changed to `../src/ui/`: `chatControls`, `chatLinks`, `chatLiveText`,
`chatSession`, `chatShells`, `chatTimeline`, `chatToolView`, `chatUsage`, `composerSuggest`, `deletePreview`. Tests of the
removed code were deleted (`sessionMenu`, `isSameCall` / `hidesTwin`, the handoff Daydream).

Own: `endpoint.test.ts`, `state.test.ts`, `pairing.test.ts`, `attach.test.ts`.
