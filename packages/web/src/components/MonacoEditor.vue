<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, shallowRef, watch } from "vue";
import type * as Monaco from "monaco-editor/esm/vs/editor/editor.api.js";
import {
  diagsToMarkers,
  loadMonaco,
  lspEditor,
  setLspEditor,
  TAB_FOCUS_KEY,
  tabFocusKeybinding,
  themeName,
  type MonacoNs,
} from "../services/monaco";
import { useShellStore } from "../stores/shell";
import type { Diagnostic } from "../stores/kb";

const props = withDefaults(
  defineProps<{
    /** The editor's text (v-model). */
    modelValue: string;
    /** Keep a separate model and view state for each open editor tab. */
    documentKey?: string;
    /** Language id of the model. */
    language?: "kif" | "tptp";
    /** Read-only editor. */
    readOnly?: boolean;
    /** Ask/Tell pane preset: no line numbers, folding, or glyph margin; narrow
     *  decorations gutter; no overview ruler; no scroll past the last line. */
    compact?: boolean;
    /** Extra construction options, merged last. */
    options?: Record<string, unknown>;
    /** Register this editor as the LSP-backed one (`setLspEditor`) while mounted. */
    lsp?: boolean;
    /** Text shown centered in the host while Monaco loads. */
    placeholder?: string;
    /** Let Monaco suggest words already typed in the buffer (default off). */
    wordBasedSuggestions?: boolean;
  }>(),
  {
    language: "kif",
    readOnly: false,
    compact: false,
    options: () => ({}),
    lsp: false,
    placeholder: "Loading editor...",
    wordBasedSuggestions: false,
  },
);

const emit = defineEmits<{
  "update:modelValue": [value: string];
  ready: [editor: Monaco.editor.IStandaloneCodeEditor, monaco: MonacoNs];
  cursor: [pos: { lineNumber: number; column: number }];
  failed: [error: Error];
}>();

const shell = useShellStore();

const host = ref<HTMLElement | null>(null);
const mount = ref<HTMLElement | null>(null);
const editor = shallowRef<Monaco.editor.IStandaloneCodeEditor | null>(null);
const ready = ref(false);
const failed = ref(false);
const fallbackText = ref(props.modelValue);

let monaco: MonacoNs | null = null;
let unmounted = false;
const documents = new Map<
  string,
  {
    model: Monaco.editor.ITextModel;
    view: Monaco.editor.ICodeEditorViewState | null;
  }
>();
let currentDocument: string | undefined;

const COMPACT_OPTIONS: Monaco.editor.IStandaloneEditorConstructionOptions = {
  lineNumbers: "off",
  folding: false,
  glyphMargin: false,
  lineDecorationsWidth: 6,
  scrollBeyondLastLine: false,
  overviewRulerLanes: 0,
  hideCursorInOverviewRuler: true,
};

/** Phones: long lines wrap rather than scroll sideways, the gutter is
 *  narrow, and the text a size up. */
const PHONE = "(max-width: 760px)";
const PHONE_OPTIONS: Monaco.editor.IEditorOptions = {
  wordWrap: "on",
  lineNumbersMinChars: 3,
  folding: false,
  glyphMargin: false,
  lineDecorationsWidth: 6,
  fontSize: 14,
};
/** Monaco's own defaults for what PHONE_OPTIONS changes, at the app's size. */
const WIDE_OPTIONS: Monaco.editor.IEditorOptions = {
  wordWrap: "off",
  lineNumbersMinChars: 5,
  folding: true,
  glyphMargin: true,
  lineDecorationsWidth: 10,
  fontSize: 13,
};

/** The options that follow the screen, then the preset and the caller's. */
function sizedOptions(phone: boolean): Monaco.editor.IEditorOptions {
  return {
    ...(phone ? PHONE_OPTIONS : WIDE_OPTIONS),
    ...(props.compact ? COMPACT_OPTIONS : {}),
    ...(props.options as Monaco.editor.IEditorOptions),
  };
}

let phone: MediaQueryList | null = null;
const onPhone = (e: MediaQueryListEvent) =>
  editor.value?.updateOptions(sizedOptions(e.matches));

function constructionOptions(): Monaco.editor.IStandaloneEditorConstructionOptions {
  return {
    value: props.modelValue,
    language: props.language,
    theme: themeName(shell.isDark),
    readOnly: props.readOnly,
    automaticLayout: true,
    minimap: { enabled: false },
    // Otherwise a hover diagnostic near the editor's edge gets clipped by the
    // container's own border/overflow instead of floating over it (#21).
    fixedOverflowWidgets: true,
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    tabFocusMode: shell.tabMovesFocus,
    ariaLabel: `Editor content. Press ${TAB_FOCUS_KEY} to make Tab move focus out of the editor.`,
    wordBasedSuggestions: props.wordBasedSuggestions ? "allDocuments" : "off",
    // The default ('configuredByTheme') would silently no-op unless a
    // theme opts in; force it on so the LSP's KB-aware semantic tokens
    // actually render.
    "semanticHighlighting.enabled": true,
    ...sizedOptions(!!globalThis.matchMedia?.(PHONE).matches),
  };
}

onMounted(async () => {
  let m: MonacoNs;
  try {
    m = await loadMonaco();
  } catch (e) {
    if (unmounted) return;
    failed.value = true;
    emit("failed", e instanceof Error ? e : new Error(String(e)));
    return;
  }
  if (unmounted || !mount.value) return;
  monaco = m;
  // Pass an explicit model: Monaco disposes a model it creates from value
  // on the first setModel(), but document tabs must be able to restore it.
  const initialModel = m.editor.createModel(props.modelValue, props.language);
  const ed = m.editor.create(mount.value, {
    ...constructionOptions(),
    model: initialModel,
  });
  editor.value = ed;
  currentDocument = props.documentKey;
  if (currentDocument !== undefined && ed.getModel())
    documents.set(currentDocument, { model: ed.getModel()!, view: null });
  ready.value = true;
  ed.onDidChangeModelContent(() => emit("update:modelValue", ed.getValue()));
  ed.onDidChangeCursorPosition((e) => {
    emit("cursor", {
      lineNumber: e.position.lineNumber,
      column: e.position.column,
    });
  });
  ed.addCommand(tabFocusKeybinding(m), toggleTabFocus);
  if (props.lsp) setLspEditor(ed);
  phone = globalThis.matchMedia?.(PHONE) ?? null;
  phone?.addEventListener("change", onPhone);
  emit("ready", ed, m);
});

/** Spoken by the focused editor's live region when the mode changes, as
 *  Monaco's own toggle announces it. */
const tabFocusNotice = ref("");

// A keybinding added with editor.addCommand runs the most recently created
// editor's handler whichever editor has focus, so the handler only flips the
// shared mode and each editor reacts to it.
function toggleTabFocus(): void {
  shell.tabMovesFocus = !shell.tabMovesFocus;
}

watch(
  () => shell.tabMovesFocus,
  (tabFocusMode) => {
    const ed = editor.value;
    if (!ed) return;
    ed.updateOptions({ tabFocusMode });
    tabFocusNotice.value = !ed.hasWidgetFocus()
      ? ""
      : tabFocusMode
        ? "Pressing Tab will now move focus to the next focusable element"
        : "Pressing Tab will now insert the tab character";
  },
);

/** The badge's click: turn the mode off and return to this editor. */
function typeTabs(): void {
  editor.value?.focus();
  toggleTabFocus();
}

onBeforeUnmount(() => {
  unmounted = true;
  phone?.removeEventListener("change", onPhone);
  const ed = editor.value;
  if (!ed) return;
  if (lspEditor() === ed) setLspEditor(null);
  const model = ed.getModel();
  ed.dispose();
  model?.dispose();
  for (const document of documents.values())
    if (document.model !== model) document.model.dispose();
  documents.clear();
  editor.value = null;
});

watch(
  () => [props.documentKey, props.modelValue, props.language] as const,
  ([key, v, language]) => {
    fallbackText.value = v;
    const ed = editor.value;
    if (ed && monaco && key !== currentDocument) {
      const previous =
        currentDocument !== undefined && documents.get(currentDocument);
      if (previous) previous.view = ed.saveViewState();
      let document = key !== undefined ? documents.get(key) : undefined;
      if (!document) {
        document = {
          model: monaco.editor.createModel(v, language),
          view: null,
        };
        if (key !== undefined) documents.set(key, document);
      }
      const oldModel = ed.getModel();
      ed.setModel(document.model);
      if (currentDocument === undefined) oldModel?.dispose();
      currentDocument = key;
      if (document.view) ed.restoreViewState(document.view);
    }
    if (ed && ed.getValue() !== v) {
      const pos = ed.getPosition();
      ed.setValue(v);
      if (pos) ed.setPosition(pos);
    }
  },
);

watch(fallbackText, (v) => {
  if (failed.value && v !== props.modelValue) emit("update:modelValue", v);
});

watch(
  () => shell.isDark,
  (dark) => {
    monaco?.editor.setTheme(themeName(dark));
  },
);

watch(
  () => props.language,
  (lang) => {
    const model = editor.value?.getModel();
    if (monaco && model) monaco.editor.setModelLanguage(model, lang);
  },
);

watch(
  () => props.readOnly,
  (readOnly) => {
    editor.value?.updateOptions({ readOnly });
  },
);

watch(
  () => props.lsp,
  (on) => {
    const ed = editor.value;
    if (!ed) return;
    if (on) setLspEditor(ed);
    else if (lspEditor() === ed) setLspEditor(null);
  },
);

/** Replace the 'sigma'-owned markers on the editor's model. */
function setMarkers(diags: Diagnostic[]): void {
  const model = editor.value?.getModel();
  if (!monaco || !model) return;
  monaco.editor.setModelMarkers(model, "sigma", diagsToMarkers(monaco, diags));
}

/** Scroll `line` into the center, move the caret there, and focus. */
function revealLine(line: number, column = 1): void {
  const ed = editor.value;
  if (!ed) return;
  ed.revealLineInCenter(line);
  ed.setPosition({ lineNumber: line, column });
  ed.focus();
}

function focus(): void {
  editor.value?.focus();
}

function layout(): void {
  editor.value?.layout();
}

/** Run one of the editor's actions by id (e.g. `editor.action.formatDocument`). */
function runAction(id: string): void {
  editor.value?.getAction(id)?.run();
}

function getValue(): string {
  return editor.value ? editor.value.getValue() : props.modelValue;
}

function getPosition(): { lineNumber: number; column: number } | null {
  const pos = editor.value?.getPosition();
  return pos ? { lineNumber: pos.lineNumber, column: pos.column } : null;
}

/** Release a closed tab's model and undo history. */
function closeDocument(key: string): void {
  const document = documents.get(key);
  if (!document || key === currentDocument) return;
  document.model.dispose();
  documents.delete(key);
}

defineExpose({
  closeDocument,
  editor,
  setMarkers,
  revealLine,
  focus,
  layout,
  runAction,
  getValue,
  getPosition,
});
</script>

<template>
  <div class="monaco-host" ref="host">
    <div v-if="failed" class="fallback">
      <textarea
        v-model="fallbackText"
        :readonly="readOnly"
        spellcheck="false"
      ></textarea>
    </div>
    <div v-else-if="!ready" class="placeholder">{{ placeholder }}</div>
    <div ref="mount" class="mount"></div>
    <button
      v-if="ready && shell.tabMovesFocus"
      type="button"
      class="tab-focus"
      :title="`Tab moves focus out of code editors. Press ${TAB_FOCUS_KEY} or click to type tabs again.`"
      @click="typeTabs"
    >
      Tab moves focus
    </button>
    <span class="tab-focus-notice" role="status">{{ tabFocusNotice }}</span>
  </div>
</template>

<style scoped>
.monaco-host {
  position: relative;
  height: 100%;
  min-height: inherit;
}

.mount {
  position: absolute;
  inset: 0;
}

.placeholder {
  position: absolute;
  inset: 0;
  color: var(--muted);
  font-size: 13px;
  display: flex;
  align-items: center;
  justify-content: center;
  height: 100%;
}

.fallback {
  position: absolute;
  inset: 0;
  z-index: 1;
}

/* VS Code's status-bar "Tab Moves Focus" indicator, as a corner badge. */
.tab-focus {
  position: absolute;
  right: 18px;
  bottom: 6px;
  z-index: 2;
  font: inherit;
  font-size: 11px;
  padding: 2px 8px;
  border: 1px solid var(--accent);
  border-radius: 999px;
  background: var(--card);
  color: var(--accent);
  cursor: pointer;
}
/* Heard, not seen. */
.tab-focus-notice {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
  white-space: nowrap;
}

.fallback textarea {
  width: 100%;
  height: 100%;
  box-sizing: border-box;
  resize: none;
  border: 0;
  background: var(--card);
  color: var(--fg);
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 13px;
  padding: 6px 8px;
}
/* Monaco sets an inline auto width after measuring; near the editor edge
   that shrinks tooltips and changes their height after positioning. */
.mount :deep(.context-view:has(> .workbench-hover-container)) {
  width: max-content !important;
}
</style>
