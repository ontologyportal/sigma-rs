<script setup lang="ts">
import { computed, ref } from "vue";
import { useSymbolLinks } from "../../composables/useSymbolLinks";
import Card from "../Card.vue";
import ManPageFormulas from "./ManPageFormulas.vue";
import ManPageOverview from "./ManPageOverview.vue";
import WordNetEntry from "./WordNetEntry.vue";
import Row from "../Row.vue";
import Col from "../Col.vue";
import { ManPage } from "sigmakee/sdk";
import { useShellStore } from "../../stores/shell.ts";
import { useWordNetStore } from "../../stores/wordnet";

type View = "overview" | "formulas" | "wordnet";

const props = defineProps<{
  /** The worker's `manpage` payload, or null when the symbol has none. */
  page: ManPage | null;
  /** The symbol asked for, named in the missing-page card. */
  symbol: string;
  /** The requested sub-tab (`?view=`); unknown or inapplicable values show
   *  the overview. */
  view?: string;
}>();

const emit = defineEmits<{
  back: [];
  "update:view": [view: View];
  /** A statement was edited in place; the page is out of date. */
  changed: [];
}>();

const shell = useShellStore();
const wordnet = useWordNetStore();
const isCompact = computed(() => shell.isCompact);

const root = ref<HTMLElement | null>(null);
useSymbolLinks(root);

const hasWordnet = computed(
  () => wordnet.enabled || (props.page?.wordnet?.length ?? 0) > 0,
);

const subtab = computed<View>(() => {
  if (props.view === "formulas") return "formulas";
  if (props.view === "wordnet" && hasWordnet.value) return "wordnet";
  return "overview";
});
</script>

<template>
  <Card v-if="!page" class="hint"
    >No man page for <code>{{ symbol }}</code
    >.</Card
  >
  <div v-else ref="root">
    <Card class="man">
      <div class="man-head">
        <a class="hint back" @click.prevent="emit('back')">← back to results</a>
        <h2>{{ page.name }}</h2>
        <div class="kinds">{{ page.kinds.join(" · ") || "symbol" }}</div>
        <div class="man-subtabs" role="tablist">
          <button
            type="button"
            role="tab"
            :aria-selected="subtab === 'overview'"
            @click="emit('update:view', 'overview')"
          >
            Overview
          </button>
          <button
            v-if="isCompact"
            type="button"
            role="tab"
            :aria-selected="subtab === 'formulas'"
            @click="emit('update:view', 'formulas')"
          >
            Formulas
            <span class="hint">({{ page.references.length }})</span>
          </button>
          <button
            v-if="hasWordnet"
            type="button"
            role="tab"
            :aria-selected="subtab === 'wordnet'"
            @click="emit('update:view', 'wordnet')"
          >
            WordNet
            <span v-if="wordnet.installed" class="hint"
              >({{ page.wordnet.length }})</span
            >
          </button>
        </div>
      </div>
      <div v-if="isCompact">
        <ManPageOverview v-show="subtab === 'overview'" :page="page" />
        <ManPageFormulas
          v-show="subtab === 'formulas'"
          :page="page"
          @changed="emit('changed')"
        />
        <div v-if="hasWordnet" v-show="subtab === 'wordnet'">
          <p v-if="wordnet.loading" class="hint">Loading WordNet...</p>
          <WordNetEntry v-for="(m, i) in page.wordnet" :key="i" :entry="m" />
        </div>
      </div>
      <div v-else>
        <Row v-show="subtab == 'overview'">
          <Col :span="8">
            <ManPageFormulas :page="page" @changed="emit('changed')" />
          </Col>
          <Col :span="4">
            <ManPageOverview
              :page="page"
              style="
                position: sticky;
                top: 150px;
                margin-left: 20px;
                max-height: calc(100dvh - 150px);
                overflow-y: auto;
              "
            />
          </Col>
        </Row>
        <div v-if="hasWordnet" v-show="subtab === 'wordnet'">
          <p v-if="wordnet.loading" class="hint">Loading WordNet...</p>
          <WordNetEntry v-for="(m, i) in page.wordnet" :key="i" :entry="m" />
        </div>
      </div>
    </Card>
  </div>
</template>

<style scoped>
.man h2 {
  font-family: var(--mono);
  font-size: 20px;
  margin: 0 0 2px;
}
/* Sticky header: the symbol name, kinds and sub-tabs stay pinned while long
   formula lists scroll underneath. */
.man-head {
  position: sticky;
  top: var(--sticky-top);
  z-index: 5;
  background: var(--card);
  margin: -14px -14px 8px;
  padding: 12px 14px 0;
  border-bottom: 1px solid var(--line);
  border-radius: 10px 10px 0 0;
}

/* Sticky header: the symbol name, kinds and sub-tabs stay pinned while long
   formula lists scroll underneath. */
.man-head-card {
  position: sticky;
  top: var(--sticky-top);
  z-index: 5;
}

.man-head-card .kinds {
  margin-left: 25px;
}
/* Man page sub-tabs (Overview / Formulas / WordNet) -- a lighter-weight
   local echo of nav.tabs, scoped inside the sticky man-head. */
.man-subtabs {
  display: flex;
  gap: 2px;
  margin-top: 8px;
}
.man-subtabs button {
  font: inherit;
  font-size: 13px;
  background: none;
  border: none;
  color: var(--muted);
  cursor: pointer;
  padding: 5px 10px;
  border-bottom: 2px solid transparent;
}
.man-subtabs button[aria-selected="true"] {
  color: var(--fg);
  border-bottom-color: var(--accent);
  font-weight: 600;
}
</style>
