/**
 * What an opened tool row shows for the call's input: the command of a shell call, a red / green diff of an edit,
 * the content of a write, the few fields of a read or search. Anything else (and input that does not parse) stays
 * pretty-printed JSON; the row keeps a toggle to the raw JSON either way.
 */
export interface DiffLine {
  sign: "-" | "+";
  text: string;
}

export type ToolInputView =
  | { kind: "code"; text: string; label?: string }
  | { kind: "diff"; path: string; hunks: DiffLine[][] }
  | { kind: "fields"; rows: { label: string; value: string }[] }
  | { kind: "json"; text: string };

type Obj = Record<string, unknown>;
const str = (v: unknown) => (typeof v === "string" ? v : typeof v === "number" ? String(v) : "");

function diffHunk(oldText: string, newText: string): DiffLine[] {
  const lines = (t: string) => (t === "" ? [] : t.replace(/\r\n/g, "\n").split("\n"));
  return [
    ...lines(oldText).map((text) => ({ sign: "-" as const, text })),
    ...lines(newText).map((text) => ({ sign: "+" as const, text })),
  ];
}

function pretty(json: string): string {
  try {
    return JSON.stringify(JSON.parse(json), null, 2);
  } catch {
    return json;
  }
}

/** The view of `name`'s input JSON (as the transcript block returns it). */
export function toolInputView(name: string, json: string): ToolInputView {
  let a: Obj;
  try {
    const v: unknown = JSON.parse(json);
    if (!v || typeof v !== "object" || Array.isArray(v)) return { kind: "json", text: json };
    a = v as Obj;
  } catch {
    return { kind: "json", text: json };
  }
  switch (name) {
    case "Bash":
    case "PowerShell":
      if (str(a.command)) return { kind: "code", text: str(a.command) };
      break;
    case "Edit":
      if (typeof a.old_string === "string" && typeof a.new_string === "string")
        return { kind: "diff", path: str(a.file_path), hunks: [diffHunk(a.old_string, a.new_string)] };
      break;
    case "MultiEdit":
      if (Array.isArray(a.edits))
        return {
          kind: "diff",
          path: str(a.file_path),
          hunks: a.edits
            .filter((e): e is Obj => !!e && typeof e === "object")
            .map((e) => diffHunk(str(e.old_string), str(e.new_string))),
        };
      break;
    case "Write":
      if (typeof a.content === "string")
        return { kind: "diff", path: str(a.file_path), hunks: [diffHunk("", a.content)] };
      break;
    case "Read":
    case "Grep":
    case "Glob":
    case "WebFetch":
    case "WebSearch": {
      const rows = Object.entries(a)
        .filter(([, v]) => typeof v === "string" || typeof v === "number" || typeof v === "boolean")
        .map(([label, v]) => ({ label: label.replace(/_/g, " "), value: String(v) }));
      if (rows.length) return { kind: "fields", rows };
      break;
    }
  }
  return { kind: "json", text: pretty(json) };
}
