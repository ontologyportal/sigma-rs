<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { call } from "../services/sigma";
import { useKBStore } from "../stores/kb";
import { highlightKif } from "../utils/highlight-kif";
import { highlightTptp } from "../utils/highlight-tptp";
import { useSymbolLinks } from "../composables/useSymbolLinks";
import { useShellStore } from "../stores/shell.ts";
import SourceLoc from "./SourceLoc.vue";
import Row from "./Row.vue";
import Col from "./Col.vue";

const props = withDefaults(
  defineProps<{
    /** The formula; the paraphrase is always derived from this, whatever is displayed. */
    kif: string;
    /** The step's TPTP rendering, displayed when `lang` is `tptp`. `null` when
     *  the step had no TPTP representation. */
    tptp?: string | null;
    /** Displayed dialect: `tptp` shows `tptp` (falling back to `kif` when absent), anything else `kif`. */
    lang?: "kif" | "tptp";
    /** Source constituent of the formula, for the `file:line` + blame footer.
     *  `null` for a step with no source origin (a synthetic/CNF sentence). */
    file?: string | null;
    /** 1-based source line inside `file`. */
    line?: number | null;
    /** The viewed symbol: highlighted rather than linked inside the formula. */
    focusSymbol?: string;
    /** Show the formula's English paraphrase beside (or under) it. */
    paraphrase?: boolean;
    /** Lead with the paraphrase, the formula folded away under it. */
    nlFirst?: boolean;
  }>(),
  { paraphrase: true },
);

const shell = useShellStore();
const isCompact = computed(() => shell.isCompact);

const kb = useKBStore();
const root = ref<HTMLElement | null>(null);
useSymbolLinks(root);

const highlighted = computed(() =>
  props.lang === "tptp" && props.tptp != null
    ? highlightTptp(props.tptp, {
        focusSymbol: props.focusSymbol,
        linkSymbols: true,
      }).replace(/\n$/, "")
    : highlightKif(props.kif, {
        focusSymbol: props.focusSymbol,
        linkSymbols: true,
      }).replace(/\n$/, ""),
);

const isOpen = ref(false);
const nlText = ref("");
/** The `language|genericVars|kif` stamp the shown paraphrase was rendered
 *  for; '' when nothing (or a failure) is showing, so the next open retries. */
const nlLang = ref("");
const nlError = ref(false);
let seq = 0;

const nlKey = computed(() => `${kb.uiLanguage}|${kb.genericVars}|${props.kif}`);

async function renderNl() {
  const key = nlKey.value;
  if (nlLang.value === key) return;
  nlLang.value = key;
  nlError.value = false;
  nlText.value = "rendering…";
  const mine = ++seq;
  try {
    const { text } = await call("renderNl", {
      kif: props.kif,
      language: kb.uiLanguage,
      genericVars: kb.genericVars,
    });
    if (mine !== seq) return;
    nlText.value = text && text.trim() ? text : "no paraphrase available";
  } catch {
    if (mine !== seq) return;
    // A failed call is not a verdict -- clear the stamp so the next
    // expand retries instead of treating the failure as a cached answer.
    nlLang.value = "";
    nlError.value = true;
    nlText.value = "paraphrase failed — reopen to retry";
  }
}

function onToggle(e: Event) {
  isOpen.value = (e.target as HTMLDetailsElement).open;
}

const isVisible = computed(
  () => props.paraphrase && (props.nlFirst || !isCompact.value || isOpen.value),
);

/** Nothing to read in English, so the formula is shown instead. */
const noNl = computed(
  () => nlError.value || nlText.value === "no paraphrase available",
);

watch(
  [isVisible, nlKey],
  ([visible]) => {
    if (visible) renderNl();
  },
  { immediate: true },
);

// A paraphrase rendered mid-promote only sees the already-promoted `format`
// templates; re-render once the promote window closes.
watch(
  () => kb.promoting,
  (promoting) => {
    if (promoting || !isVisible.value) return;
    nlLang.value = "";
    renderNl();
  },
);
</script>

<template>
  <li ref="root">
    <div v-if="!paraphrase">
      <div v-if="$slots.header" class="hint"><slot name="header" /></div>
      <pre class="ref-kif" v-html="highlighted"></pre>
      <div v-if="file" class="ref-meta">
        <SourceLoc :file="file" :line="line" />
        <slot name="actions" />
      </div>
    </div>
    <div v-else-if="nlFirst" class="nl-first">
      <div v-if="$slots.header" class="hint"><slot name="header" /></div>
      <pre v-if="noNl" class="ref-kif" v-html="highlighted"></pre>
      <template v-else>
        <p class="nl-main">{{ nlText }}</p>
        <details class="kif-src">
          <summary>SUO-KIF</summary>
          <pre class="ref-kif" v-html="highlighted"></pre>
        </details>
      </template>
      <div v-if="file || $slots.actions" class="ref-meta">
        <SourceLoc v-if="file" :file="file" :line="line" />
        <slot name="actions" />
      </div>
    </div>
    <div v-else-if="isCompact">
      <details class="cite" @toggle="onToggle">
        <summary>
          <div v-if="$slots.header" class="hint"><slot name="header" /></div>
          <pre class="ref-kif" v-html="highlighted"></pre>
        </summary>
        <div class="nl">{{ nlText }}</div>
      </details>
      <div v-if="file" class="ref-meta">
        <SourceLoc :file="file" :line="line" />
        <slot name="actions" />
      </div>
    </div>
    <div v-else>
      <Row class="split-cite">
        <Col :span="7" justify-content="center">
          <div v-if="$slots.header" class="hint"><slot name="header" /></div>
          <pre class="ref-kif" v-html="highlighted"></pre>
          <div v-if="file" class="ref-meta">
            <SourceLoc :file="file" :line="line" />
            <slot name="actions" />
          </div>
        </Col>
        <Col :span="5" class="cite" justify-content="center">
          {{ nlText }}
        </Col>
      </Row>
    </div>
    <slot name="footer" />
  </li>
</template>

<style scoped>
details.cite > summary {
  cursor: pointer;
  list-style: none;
}
details.cite > summary::-webkit-details-marker {
  display: none;
}
details.cite > summary::after {
  content: "⌄ paraphrase";
  display: inline-block;
  margin-top: 4px;
  color: var(--muted);
  font-size: 11px;
}
details.cite[open] > summary::after {
  content: "⌃ hide paraphrase";
}
details.cite > .nl {
  margin-top: 6px;
  font-size: 12px;
  color: var(--muted);
  font-style: italic;
}
.nl-main {
  margin: 0;
  overflow-wrap: anywhere;
}
.kif-src > summary {
  width: fit-content;
  margin-top: 2px;
  color: var(--muted);
  font-size: 11px;
  cursor: pointer;
}
.kif-src > .ref-kif {
  margin-top: 4px;
}
.ref-kif {
  margin: 0;
  font-family: var(--mono);
  font-size: 12px;
  white-space: pre;
  overflow-x: auto;
  background-color: var(--bg);
  padding: 8px 5px;
}
.ref-meta {
  display: flex;
  gap: 8px;
  align-items: baseline;
  flex-wrap: wrap;
  margin-top: 4px;
}

.split-cite .cite {
  margin-left: 25px;
  color: var(--muted);
  min-width: 0;
  overflow-wrap: anywhere;
}
</style>
