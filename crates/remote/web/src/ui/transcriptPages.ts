/**
 * Transcript pages of the Agent HQ chat timeline (D105): the newest page on first use, older pages on request
 * ("Load older" with `prevCursor`), and the newest page again after new activity while the session runs
 * (throttled like the recent messages, D84), merged with {@link mergeNewest}. Full blocks (a tool's input or
 * result, a long prompt) load on demand through {@link useBlockLoader}.
 *
 * Privacy (D105): everything stays in component state while a drawer shows it; never stored, cached across
 * drawers or logged.
 */
import type { TranscriptBlock, TranscriptEntry, TranscriptPage, TranscriptRef } from "@maomi/core";
import {
  inject,
  onScopeDispose,
  provide,
  ref,
  shallowRef,
  toValue,
  watch,
  type InjectionKey,
  type MaybeRefOrGetter,
  type Ref,
  type ShallowRef,
} from "vue";
import { mergeNewest, prependOlder, TRANSCRIPT_PAGE_SIZE } from "./chatTimeline.js";
import type { UiClient } from "./protocol.js";

/** Reloads at most this often while the session keeps producing activity (as the recent messages, D84). */
const RELOAD_GAP_MS = 700;
/** Short settle delay so the transcript line being written is complete. */
const RELOAD_SETTLE_MS = 250;
/** Empty pages in a row followed before giving up (an empty page with a cursor means "keep paging"). */
const EMPTY_STEPS = 6;

function errorText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export interface TranscriptPages {
  entries: ShallowRef<TranscriptEntry[]>;
  /** `loading` until the first page; `missing`: the host has no transcript (Codex, unknown session). */
  state: Ref<"idle" | "loading" | "ready" | "missing" | "error">;
  error: Ref<string>;
  /** Cursor of the next older page; `null` at the start of the transcript. */
  cursor: Ref<number | null>;
  fileBytes: Ref<number>;
  loadingOlder: Ref<boolean>;
  loadOlder: () => Promise<void>;
  /** Starts over from the newest page (a reconnect: the page keeps nothing from before). */
  reload: () => Promise<void>;
}

/**
 * Pages of `sessionId`'s main thread (or of subagent `agentId`). Loads once `enabled` turns true; `poke`
 * changing (e.g. `lastActivityAt`) refreshes the newest page; `onAppend` hears how many new entries came in.
 */
export function useTranscriptPages(
  client: UiClient,
  opts: {
    sessionId: MaybeRefOrGetter<string>;
    agentId?: MaybeRefOrGetter<string | undefined>;
    enabled?: MaybeRefOrGetter<boolean>;
    poke?: MaybeRefOrGetter<unknown>;
    onAppend?: (added: number) => void;
  },
): TranscriptPages {
  const entries = shallowRef<TranscriptEntry[]>([]);
  const state = ref<TranscriptPages["state"]["value"]>("idle");
  const error = ref("");
  const cursor = ref<number | null>(null);
  const fileBytes = ref(0);
  const loadingOlder = ref(false);
  /** Bumped by a new subject or a reset; answers of an older epoch are dropped. */
  let epoch = 0;
  let refreshSeq = 0;
  let lastLoadAt = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const request = (before?: number) => {
    const agentId = toValue(opts.agentId);
    return {
      limit: TRANSCRIPT_PAGE_SIZE,
      ...(before === undefined ? {} : { before }),
      ...(agentId === undefined ? {} : { agentId }),
    };
  };

  async function loadFirst(): Promise<void> {
    const mine = ++epoch;
    clearTimeout(timer);
    timer = undefined;
    entries.value = [];
    cursor.value = null;
    fileBytes.value = 0;
    error.value = "";
    state.value = "loading";
    lastLoadAt = Date.now();
    try {
      let before: number | undefined;
      for (let step = 0; step < EMPTY_STEPS; step++) {
        const page = await client.call("getTranscriptPage", toValue(opts.sessionId), request(before));
        if (mine !== epoch) return;
        if (!page) {
          state.value = "missing";
          return;
        }
        if (step === 0) fileBytes.value = page.fileBytes;
        entries.value = prependOlder(entries.value, page.entries);
        cursor.value = page.prevCursor;
        if (page.entries.length || page.prevCursor === null) break;
        before = page.prevCursor;
      }
      state.value = "ready";
    } catch (err) {
      if (mine !== epoch) return;
      error.value = errorText(err);
      state.value = "error";
    }
  }

  async function loadOlder(): Promise<void> {
    if (loadingOlder.value || cursor.value === null || state.value !== "ready") return;
    const mine = epoch;
    loadingOlder.value = true;
    try {
      for (let step = 0; step < EMPTY_STEPS && cursor.value !== null; step++) {
        const before: number = cursor.value;
        const page: TranscriptPage | null = await client.call(
          "getTranscriptPage",
          toValue(opts.sessionId),
          request(before),
        );
        if (mine !== epoch) return;
        if (!page) break;
        entries.value = prependOlder(entries.value, page.entries);
        cursor.value = page.prevCursor;
        if (page.entries.length) break;
      }
    } catch (err) {
      if (mine === epoch) error.value = errorText(err);
    } finally {
      if (mine === epoch) loadingOlder.value = false;
    }
  }

  async function refresh(): Promise<void> {
    if (state.value !== "ready") return;
    const mine = epoch;
    const seq = ++refreshSeq;
    lastLoadAt = Date.now();
    try {
      const page = await client.call("getTranscriptPage", toValue(opts.sessionId), request());
      if (mine !== epoch || seq !== refreshSeq || !page) return;
      fileBytes.value = page.fileBytes;
      const merged = mergeNewest(entries.value, page.entries);
      if (merged.reset) {
        // A reset makes older pages from the old cursor meaningless: an in-flight "Load older" is dropped.
        epoch++;
        loadingOlder.value = false;
        cursor.value = page.prevCursor;
      }
      entries.value = merged.entries;
      error.value = "";
      if (merged.added) opts.onAppend?.(merged.added);
    } catch {
      // A failed refresh keeps what is shown; the next activity tries again.
    }
  }

  // Throttled, not debounced: a busy session pokes every cycle (see `pokeRecent`).
  function poke(): void {
    if (timer || !(toValue(opts.enabled) ?? true)) return;
    // A session that just started may have no transcript yet (the chat panel): activity tries the first load again.
    if (state.value === "missing") {
      timer = setTimeout(() => {
        timer = undefined;
        void loadFirst();
      }, RELOAD_SETTLE_MS);
      return;
    }
    if (state.value !== "ready") return;
    const wait = Math.max(RELOAD_SETTLE_MS, lastLoadAt + RELOAD_GAP_MS - Date.now());
    timer = setTimeout(() => {
      timer = undefined;
      void refresh();
    }, wait);
  }

  watch(
    [
      () => toValue(opts.sessionId),
      () => toValue(opts.agentId),
      () => toValue(opts.enabled) ?? true,
    ] as const,
    ([, , on], old) => {
      if (!on) return;
      // Only a new subject reloads; closing and reopening a thread keeps its pages.
      const same = old && old[0] === toValue(opts.sessionId) && old[1] === toValue(opts.agentId);
      if (same && state.value !== "idle") {
        poke(); // reopened: catch up on what came in while closed
        return;
      }
      void loadFirst();
    },
    { immediate: true },
  );
  watch(
    () => toValue(opts.poke),
    () => poke(),
  );
  onScopeDispose(() => {
    epoch++;
    clearTimeout(timer);
    timer = undefined;
  });

  return { entries, state, error, cursor, fileBytes, loadingOlder, loadOlder, reload: loadFirst };
}

// ---- full blocks ----------------------------------------------------------------------------------------------

export type BlockLoader = (ref: TranscriptRef) => Promise<TranscriptBlock>;

const BLOCKS: InjectionKey<BlockLoader> = Symbol("transcript-blocks");

/**
 * Provides a loader of full blocks for one timeline (main thread or a subagent): each block is fetched once
 * with `getTranscriptBlock` and kept while the timeline is shown. Returns the loader (a component does not
 * inject what it provides itself).
 */
export function provideBlockLoader(
  client: UiClient,
  sessionId: MaybeRefOrGetter<string>,
  agentId?: MaybeRefOrGetter<string | undefined>,
): BlockLoader {
  const cache = new Map<string, Promise<TranscriptBlock>>();
  watch([() => toValue(sessionId), () => toValue(agentId)], () => cache.clear());
  onScopeDispose(() => cache.clear());
  const loader: BlockLoader = (r) => {
    const key = `${r.offset}:${r.block}:${r.part}`;
    let hit = cache.get(key);
    if (!hit) {
      const id = toValue(agentId);
      // No trailing `undefined`: it would cross the protocol as `null`.
      const call =
        id === undefined
          ? client.call("getTranscriptBlock", toValue(sessionId), r)
          : client.call("getTranscriptBlock", toValue(sessionId), r, id);
      hit = call.catch((err: unknown): TranscriptBlock => ({ ok: false, error: errorText(err) }));
      cache.set(key, hit);
      // A failed read may work later (the line was still being written).
      void hit.then((b) => {
        if (!b.ok) cache.delete(key);
      });
    }
    return hit;
  };
  provide(BLOCKS, loader);
  return loader;
}

/** The block loader of the enclosing timeline. */
export function useBlockLoader(): BlockLoader {
  const load = inject(BLOCKS, null);
  return load ?? (() => Promise.resolve({ ok: false, error: "No transcript" }));
}
