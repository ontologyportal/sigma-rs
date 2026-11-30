<script setup lang="ts">
/** A chat's term card: the term's Browse overview (taxonomy, documentation,
 *  signature), with ways into Browse, the editor and WordNet. A term with
 *  no article offers to define it, or the word WordNet spells nearest. */
import { computed, inject, onMounted, ref, shallowRef } from "vue";
import type { ManPage } from "sigmakee/sdk";
import Card from "../Card.vue";
import ManPageOverview from "../browse/ManPageOverview.vue";
import { useSymbolLinks } from "../../composables/useSymbolLinks";
import { navigate } from "../../router";
import { call } from "../../services/sigma";
import { definitionSite } from "../../utils/chat";
import { errMsg } from "../../utils/format";
import { DEFINE_TERM } from "../../composables/useChatDefine";
import {
  respellings,
  termName,
  type GlossedSense,
  type Respelling,
} from "../../utils/termArticle";

const props = defineProps<{ symbol: string }>();

const page = shallowRef<ManPage | null>(null);
const loading = ref(true);
const error = ref("");
const root = ref<HTMLElement | null>(null);
useSymbolLinks(root);

const site = computed(
  () => page.value && definitionSite(page.value.references),
);

const defineTerm = inject(DEFINE_TERM, null);
/** WordNet's nearest spelling, when the term is missing and WordNet does
 *  not know the word either. */
const respelled = ref<Respelling | null>(null);

onMounted(async () => {
  try {
    page.value = (await call("manpage", { symbol: props.symbol })).page;
    if (!page.value && defineTerm) {
      const { senses } = await call("wordnetSenses", {
        query: props.symbol,
        limit: 10,
      });
      respelled.value =
        respellings(senses.items as GlossedSense[], props.symbol, 1)[0] ?? null;
    }
  } catch (e) {
    error.value = errMsg(e);
  } finally {
    loading.value = false;
  }
});
</script>

<template>
  <div ref="root">
    <Card v-if="page" :title="page.name" :description="page.kinds.join(' · ')">
      <ManPageOverview :page="page" />
      <div class="links">
        <a href="#" @click.prevent="navigate('browse', { sym: page.name })"
          >Open in Browse</a
        >
        <a
          v-if="site"
          href="#"
          @click.prevent="navigate('edit', { file: site.file, l: site.line })"
          >Edit definition</a
        >
        <a
          href="#"
          @click.prevent="navigate('wordnet', { q: page.name, by: 'term' })"
          >WordNet senses</a
        >
      </div>
    </Card>
    <Card v-else-if="!loading">
      <span v-if="error" class="error-text">{{ error }}</span>
      <template v-else>
        No term <code>{{ symbol }}</code> in the knowledge base.
        <a href="#" @click.prevent="navigate('browse', { q: symbol })"
          >Search for it</a
        >
        <p v-if="respelled" class="hint respelled">
          WordNet has <strong>{{ respelled.words }}</strong
          >:
          {{ respelled.gloss }}
        </p>
        <div v-if="defineTerm" class="define-actions">
          <button
            v-if="respelled"
            type="button"
            class="btn small"
            @click="defineTerm(respelled.words)"
          >
            Define {{ termName(respelled.words) }}
          </button>
          <button
            type="button"
            class="btn small"
            :class="{ ghost: respelled }"
            @click="defineTerm(symbol)"
          >
            Define {{ symbol }}
          </button>
        </div>
      </template>
    </Card>
    <Card v-else class="hint">Looking up {{ symbol }}…</Card>
  </div>
</template>

<style scoped>
.respelled {
  margin: 8px 0 0;
}
.define-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 8px;
}
.links {
  display: flex;
  flex-wrap: wrap;
  gap: 6px 16px;
  font-size: 13px;
}
.error-text {
  color: var(--bad);
}
</style>
