/**
 * Checks one request line from MaomiTerminal before the sidecar acts on it (the same rules as AgentSummary's
 * `validateHostActionCall` for its chat actions). Unknown names, wrong argument counts and bad values are refused.
 */
import {
  parseChatConfig,
  parseChatId,
  parseChatInput,
  parseChatMcpName,
  parseChatPromptAnswer,
  parseChatPromptId,
  parseChatStartRequest,
  parseChatTaskId,
} from "./chatTypes.js";

/** Accepted argument counts per request name: [min, max]. */
const ARITY: Record<string, [number, number]> = {
  chatStart: [1, 1],
  chatSend: [2, 2],
  chatInterrupt: [1, 1],
  chatStopTask: [2, 2],
  chatBackgroundTask: [1, 2],
  chatMcpStatus: [1, 1],
  chatMcpReconnect: [2, 2],
  chatMcpToggle: [3, 3],
  chatClose: [1, 1],
  chatAnswerPrompt: [3, 3],
  chatModels: [1, 1],
  chatUsage: [1, 1],
  chatConfigure: [2, 2],
  chatCommands: [1, 1],
  sdkStatus: [0, 0],
  sdkInstall: [0, 1],
  sdkLatest: [0, 0],
};

export interface HostCall {
  name: string;
  args: unknown[];
}

export type HostCallCheck = { ok: true; call: HostCall } | { ok: false; error: string };

class Refused extends Error {}

function fail(message: string): never {
  throw new Refused(message);
}

function check<T>(parsed: { ok: true; value: T } | { ok: false; error: string }): T {
  if (!parsed.ok) fail(parsed.error);
  return parsed.value;
}

export function validateHostActionCall(call: { name: unknown; args: unknown }): HostCallCheck {
  try {
    const name = typeof call.name === "string" ? call.name : "";
    const arity = ARITY[name];
    if (!arity) fail(`unknown request ${String(call.name).slice(0, 40)}`);
    if (!Array.isArray(call.args)) fail("args must be a list");
    const a = call.args as unknown[];
    if (a.length < arity[0] || a.length > arity[1]) fail(`${name} takes ${arity[0]}–${arity[1]} arguments`);
    switch (name) {
      case "chatStart":
        return { ok: true, call: { name, args: [check(parseChatStartRequest(a[0]))] } };
      case "chatSend":
        return { ok: true, call: { name, args: [check(parseChatId(a[0])), check(parseChatInput(a[1]))] } };
      case "chatConfigure":
        return { ok: true, call: { name, args: [check(parseChatId(a[0])), check(parseChatConfig(a[1]))] } };
      case "chatCommands":
      case "chatModels":
      case "chatUsage":
      case "chatInterrupt":
      case "chatClose":
      case "chatMcpStatus":
        return { ok: true, call: { name, args: [check(parseChatId(a[0]))] } };
      case "chatStopTask":
        return { ok: true, call: { name, args: [check(parseChatId(a[0])), check(parseChatTaskId(a[1]))] } };
      case "chatBackgroundTask": {
        const id = check(parseChatId(a[0]));
        if (a[1] === undefined) return { ok: true, call: { name, args: [id] } };
        return { ok: true, call: { name, args: [id, check(parseChatTaskId(a[1], "toolUseId"))] } };
      }
      case "chatMcpReconnect":
        return { ok: true, call: { name, args: [check(parseChatId(a[0])), check(parseChatMcpName(a[1]))] } };
      case "chatMcpToggle": {
        const id = check(parseChatId(a[0]));
        const server = check(parseChatMcpName(a[1]));
        if (typeof a[2] !== "boolean") fail("enabled must be true or false");
        return { ok: true, call: { name, args: [id, server, a[2]] } };
      }
      case "chatAnswerPrompt":
        return {
          ok: true,
          call: {
            name,
            args: [check(parseChatId(a[0])), check(parseChatPromptId(a[1])), check(parseChatPromptAnswer(a[2]))],
          },
        };
      case "sdkInstall": {
        if (a[0] !== undefined && (typeof a[0] !== "string" || !/^\d{1,4}\.\d{1,4}\.\d{1,6}$/.test(a[0])))
          fail("version must be x.y.z");
        return { ok: true, call: { name, args: a[0] === undefined ? [] : [a[0]] } };
      }
      default:
        return { ok: true, call: { name, args: [] } };
    }
  } catch (err) {
    if (err instanceof Refused) return { ok: false, error: err.message };
    throw err;
  }
}
