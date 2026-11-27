<script setup lang="ts">
/** A chat's term card: the term's Browse overview (taxonomy, documentation,
 *  signature), with ways into Browse, the editor and WordNet. */
import { computed, onMounted, ref, shallowRef } from "vue";
import type { ManPage } from "sigmakee/sdk";
import Card from "../Card.vue";
import ManPageOverview from "../browse/ManPageOverview.vue";
import { useSymbolLinks } from "../../composables/useSymbolLinks";
import { navigate } from "../../router";
import { call } from "../../services/sigma";
import { definitionSite } from "../../utils/chat";
import { errMsg } from "../../utils/format";

const props = defineProps<{ symbol: string }>();

const page = shallowRef<ManPage | null>(null);
const loading = ref(true);
const error = ref("");
const root = ref<HTMLElement | null>(null);
useSymbolLinks(root);

const site = computed(
  () => page.value && definitionSite(page.value.references),
);

onMounted(async () => {
  try {
    page.value = (await call("manpage", { symbol: props.symbol })).page;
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
      </template>
    </Card>
    <Card v-else class="hint">Looking up {{ symbol }}…</Card>
  </div>
</template>

<style scoped>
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
