# Chat sidecar protocol

MaomiTerminal starts one sidecar, `node maomi-chat-host.mjs`, for all its Claude tabs. The app embeds
`dist/maomi-chat-host.mjs` (`npm run build`) and writes it to its data folder before starting it. Every message is
one JSON object per line over stdio, UTF-8.

The TypeScript sources come from AgentSummary's `shared/core/src/chat`. `src/chatTypes.ts` is the source of truth
for every shape named below. Keep the Rust types in `crates/chat/src/protocol.rs` in step with it.

## Environment

| Variable | Meaning |
| --- | --- |
| `MAOMI_CHAT_DATA` | Folder for the SDK install (`<dir>/sdk`). |
| `MAOMI_CLAUDE` | The user's `claude` executable. Empty means chats fail with `no-cli`. |

Closing stdin ends every chat, then the process.

## Sidecar → app

| Line | When |
| --- | --- |
| `{"type":"ready","version":1,"sdk":"0.3.332"}` | Once at start. `sdk` is the pinned SDK version. |
| `{"type":"reply","id":N,"ok":true,"result":…}` | One per request. |
| `{"type":"reply","id":N,"ok":false,"error":{"code","message"}}` | The request failed. See the codes below. |
| `{"type":"chatEvent","chatId","seq","event":ChatEvent}` | Pushed. `seq` counts up per chat. |
| `{"type":"log","level":"debug"\|"warn","message"}` | Diagnostics. |

Error codes:
- `bad-request`: the line failed validation.
- `failed`: anything else.
- `unknown-chat`, `not-allowed`, `no-cli`, `too-many`, `closed`, `sdk-missing`, `unsupported`: from `ChatError`.

## App → sidecar

`{"id":N,"name":"…","args":[…]}`. `id` is a number the reply echoes.

| name | args | result |
| --- | --- | --- |
| `chatStart` | `[ChatStartRequest]` (`cwd` must be an existing absolute folder) | `{chatId}` |
| `chatSend` | `[chatId, ChatInput]` | `null` |
| `chatInterrupt` / `chatClose` | `[chatId]` | `null` |
| `chatModels` | `[chatId]` | `ChatModelInfo[]` |
| `chatCommands` | `[chatId]` | `ChatCommand[]` |
| `chatUsage` | `[chatId]` | `null`. A `usage` event follows when the SDK answered (context fill, plan windows). |
| `chatConfigure` | `[chatId, ChatConfig]` | `null`. A `config` event confirms the change. |
| `chatAnswerPrompt` | `[chatId, promptId, ChatPromptAnswer]` | `null` |
| `chatMcpStatus` | `[chatId]` | `ChatMcpServer[]` |
| `chatMcpReconnect` | `[chatId, server]` | `null` |
| `chatMcpToggle` | `[chatId, server, enabled]` | `null` |
| `chatStopTask` | `[chatId, taskId]` | `null` |
| `chatBackgroundTask` | `[chatId, toolUseId?]` | `boolean` |
| `sdkStatus` | `[]` | `{status: ready\|missing\|outdated, version?, cliVersion?, wanted, dir, claudeVersion?, claudeOlder?}` |
| `sdkInstall` | `[version?]` (`x.y.z`, default the pinned one) | the new status. Runs `npm install` and can take minutes. |
| `sdkLatest` | `[]` | the newest version on npm, or `null`. It returns `null` when called again within a day, offline, or without npm. |

The app asks the user before calling `sdkInstall`. The sidecar never installs on its own.
