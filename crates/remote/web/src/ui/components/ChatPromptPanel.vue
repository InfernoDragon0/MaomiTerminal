<script setup lang="ts">
/**
 * One of the chat's own prompts (mockup chat-panel v8): what Claude wants when no hook decided (`canUseTool`).
 * Docked above the composer, raised with a border in the kind's fixed colour (tool amber, question blue, plan green)
 * and a kind label, so it never blends into the chat.
 * - tool: Allow once · Allow for this session (when the SDK suggested rules) · Deny (with an optional note);
 * - plan: the plan, then Approve with auto edits · Approve, ask before edits · Keep planning;
 * - question: each question's options (one, or several when `multiSelect`), or a written answer.
 * A tool prompt whose reason is a Maomi delete preview shows as a delete card instead (red, the targets listed).
 */
import type { ChatPrompt, ChatPromptAnswer } from "@maomi/core";
import { computed, reactive, ref } from "vue";
import { prettyJson } from "../chatTimeline.js";
import { parseDeletePreview } from "../deletePreview.js";
import { clip } from "../view.js";
import MarkdownText from "./MarkdownText.vue";

const props = defineProps<{ prompt: ChatPrompt }>();
const emit = defineEmits<{ answer: [answer: ChatPromptAnswer] }>();

const KIND_LABEL = { tool: "Permission", plan: "Plan", question: "Question" } as const;

const denying = ref(false);
const note = ref("");
const input = computed(() => clip(prettyJson(props.prompt.input), 1200));
const del = computed(() => (props.prompt.kind === "tool" ? parseDeletePreview(props.prompt.reason) : null));
const label = computed(() => (del.value ? "Delete" : KIND_LABEL[props.prompt.kind]));

// ---- questions ----
const picked = reactive<Record<string, string[]>>({});
const other = reactive<Record<string, string>>({});
function toggle(question: string, label: string, multi: boolean): void {
  const now = picked[question] ?? [];
  picked[question] = multi ? (now.includes(label) ? now.filter((l) => l !== label) : [...now, label]) : [label];
  if (!multi) other[question] = "";
}
function answerOf(question: string): string {
  const typed = (other[question] ?? "").trim();
  return typed || (picked[question] ?? []).join(", ");
}
const complete = computed(() => (props.prompt.questions ?? []).every((q) => answerOf(q.question) !== ""));
function sendAnswers(): void {
  const answers: Record<string, string> = {};
  for (const q of props.prompt.questions ?? []) answers[q.question] = answerOf(q.question);
  emit("answer", { decision: "answer", answers });
}

function deny(): void {
  const message = note.value.trim();
  emit("answer", message ? { decision: "deny", message } : { decision: "deny" });
}
</script>

<template>
  <div :class="['cp', `cp--${del ? 'delete' : prompt.kind}`]" role="group" :aria-label="label">
    <span class="kind"><span class="dot" aria-hidden="true"></span>{{ label }}</span>

    <template v-if="prompt.kind === 'tool'">
      <template v-if="del">
        <b class="ttl">Claude wants to delete · {{ clip(del.summary, 120) }}</b>
        <span v-if="del.checked" class="mw-note">The agent saw this list first and sent the command again.</span>
        <ul class="del-list" aria-label="Will be deleted">
          <li v-for="(it, i) in del.items.slice(0, 20)" :key="i" :class="{ gone: it.what.startsWith('not found') }">
            <span class="del-path mw-mono" :title="clip(it.path, 600)">{{ clip(it.path, 300) }}</span>
            <span v-if="it.what || it.by" class="del-what">{{ it.what }}<template v-if="it.by"> · {{ it.by }}</template></span>
          </li>
        </ul>
        <span v-for="(n, i) in del.notes.slice(0, 6)" :key="`n${i}`" class="mw-note">{{ clip(n, 200) }}</span>
      </template>
      <template v-else>
        <b class="ttl">{{ prompt.title ? clip(prompt.title, 200) : `Claude wants to use ${prompt.toolName}` }}</b>
        <span v-if="prompt.reason" class="mw-note">{{ clip(prompt.reason, 300) }}</span>
      </template>
      <span v-if="prompt.blockedPath" class="mw-note">Outside the allowed folders: {{ clip(prompt.blockedPath, 200) }}</span>
      <pre class="in">{{ input }}</pre>
      <div v-if="denying" class="deny-row">
        <input v-model="note" class="note" maxlength="500" placeholder="Tell Claude why (optional)" @keydown.enter="deny" />
        <button type="button" class="mw-btn mw-btn--danger" @click="deny">Deny</button>
      </div>
      <div v-else class="btns">
        <button
          type="button"
          :class="['mw-btn', del ? 'mw-btn--danger' : 'mw-btn--primary']"
          @click="emit('answer', { decision: 'allow-once' })"
        >
          {{ del ? "Delete" : "Allow once" }}
        </button>
        <button
          v-if="prompt.canAllowSession"
          type="button"
          class="mw-btn"
          @click="emit('answer', { decision: 'allow-session' })"
        >
          Allow for this session
        </button>
        <button type="button" class="mw-btn mw-btn--quiet" @click="denying = true">Deny…</button>
      </div>
      <span v-if="!denying && prompt.canAllowSession" class="mw-note fine"
        >Allow for this session lasts for the rest of this chat and is not saved to settings.</span
      >
    </template>

    <template v-else-if="prompt.kind === 'plan'">
      <b class="ttl">Plan ready</b>
      <div class="plan"><MarkdownText :source="prompt.plan || '(no plan text)'" /></div>
      <div class="btns">
        <button type="button" class="mw-btn mw-btn--primary" @click="emit('answer', { decision: 'plan-auto-edits' })">
          Approve, auto edits
        </button>
        <button type="button" class="mw-btn" @click="emit('answer', { decision: 'plan-manual' })">
          Approve, ask before edits
        </button>
        <button
          type="button"
          class="mw-btn mw-btn--quiet"
          @click="emit('answer', { decision: 'deny', message: 'Keep planning.' })"
        >
          Keep planning
        </button>
      </div>
    </template>

    <template v-else>
      <div v-for="q in prompt.questions ?? []" :key="q.question" class="q">
        <b class="ttl">{{ q.question }}</b>
        <div class="opts" :role="q.multiSelect ? 'group' : 'radiogroup'" :aria-label="q.header || q.question">
          <button
            v-for="o in q.options"
            :key="o.label"
            type="button"
            :class="['opt', { sel: (picked[q.question] ?? []).includes(o.label) }]"
            :role="q.multiSelect ? 'checkbox' : 'radio'"
            :aria-checked="(picked[q.question] ?? []).includes(o.label)"
            @click="toggle(q.question, o.label, q.multiSelect)"
          >
            {{ o.label }}<span v-if="o.description">{{ o.description }}</span>
          </button>
        </div>
        <input
          v-model="other[q.question]"
          class="note"
          maxlength="2000"
          placeholder="Or write your own answer"
          :aria-label="`Your own answer to: ${q.question}`"
        />
      </div>
      <div class="btns">
        <button type="button" class="mw-btn mw-btn--primary" :disabled="!complete" @click="sendAnswers">Answer</button>
        <button type="button" class="mw-btn mw-btn--quiet" @click="emit('answer', { decision: 'deny' })">Skip</button>
      </div>
    </template>
  </div>
</template>

<style scoped>
.cp {
  --k: var(--mw-warn);
  display: grid;
  gap: 6px;
  padding: 10px 12px;
  background: linear-gradient(180deg, color-mix(in srgb, var(--k) 20%, var(--mw-panel2)), var(--mw-panel2) 60%);
  border: 1.5px solid var(--k);
  border-radius: 10px;
  box-shadow:
    var(--mw-shadow),
    0 0 0 3px color-mix(in srgb, var(--k) 14%, transparent);
}
.cp--question {
  --k: var(--mw-now);
}
.cp--plan {
  --k: var(--mw-ok);
}
.cp--delete {
  --k: var(--mw-error);
}
.del-list {
  display: grid;
  gap: 2px;
  max-height: 180px;
  margin: 0;
  padding: 4px;
  overflow: auto;
  list-style: none;
  background: var(--mw-bg);
  border-radius: 6px;
}
.del-list li {
  display: grid;
  gap: 1px;
  padding: 3px 6px;
  border-left: 2px solid var(--k);
}
.del-list li.gone {
  border-left-color: var(--mw-border-strong);
  opacity: 0.7;
}
.del-path {
  font-size: 11.5px;
  color: var(--mw-fg-emph);
  overflow-wrap: anywhere;
}
.del-what {
  font-size: 11px;
  color: var(--mw-muted);
}
.kind {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.04em;
  text-transform: uppercase;
  color: var(--k);
}
.dot {
  width: 7px;
  height: 7px;
  background: var(--k);
  border-radius: 50%;
}
.ttl {
  font-size: 12.5px;
  color: var(--mw-fg-emph);
}
.in {
  max-height: 140px;
  margin: 0;
  padding: 6px 8px;
  overflow: auto;
  font: 11.5px/1.45 var(--mw-font-mono);
  white-space: pre-wrap;
  background: var(--mw-bg);
  border-radius: 6px;
}
.plan {
  max-height: 220px;
  padding: 6px 8px;
  overflow: auto;
  font-size: 12px;
  background: var(--mw-bg);
  border-radius: 6px;
}
.btns,
.deny-row {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.note {
  flex: 1;
  min-width: 140px;
  padding: 5px 8px;
  font: inherit;
  font-size: 12px;
  color: var(--mw-fg-emph);
  background: var(--mw-input-bg);
  border: 1px solid var(--mw-border-strong);
  border-radius: 6px;
}
.note:focus {
  border-color: var(--mw-accent);
  outline: 0;
}
.q {
  display: grid;
  gap: 5px;
}
.opts {
  display: grid;
  gap: 5px;
}
.opt {
  display: grid;
  gap: 1px;
  padding: 6px 8px;
  font: inherit;
  font-size: 12px;
  color: var(--mw-fg);
  text-align: left;
  cursor: pointer;
  background: var(--mw-bg);
  border: 1px solid var(--mw-border);
  border-radius: 6px;
}
.opt span {
  font-size: 11.5px;
  color: var(--mw-muted);
}
.opt.sel {
  background: var(--mw-accent-soft);
  border-color: var(--mw-accent);
}
.opt:focus-visible {
  outline: 2px solid var(--mw-focus);
  outline-offset: 1px;
}
.fine {
  font-size: 11px;
}
/* Phones: 44 px targets, 16 px input text (no iOS zoom), the prompt scrolls instead of growing past the screen. */
@media (max-width: 700px), (pointer: coarse) {
  .btns .mw-btn,
  .deny-row .mw-btn {
    min-height: 44px;
    padding: 0 14px;
    font-size: 14px;
  }
  .note {
    min-height: 44px;
    font-size: 16px;
  }
  .opt {
    min-height: 48px;
    padding: 8px 12px;
    font-size: 14px;
  }
  .opt span {
    font-size: 12px;
  }
  .ttl {
    font-size: 14px;
  }
  .in,
  .plan {
    max-height: 30dvh;
  }
  .del-list {
    max-height: 26dvh;
  }
}
</style>
