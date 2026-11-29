<script setup lang="ts">
/** Its contents see `route` as the current route (`useRoute()`), whatever
 *  the router is on: a page left showing under a sheet that has the URL
 *  keeps reading its own query instead of the sheet's. */
import { provide, shallowReactive } from "vue";
import {
  routeLocationKey,
  START_LOCATION,
  type RouteLocationNormalizedLoaded,
} from "vue-router";

const props = defineProps<{ route: RouteLocationNormalizedLoaded }>();

// As the router provides its own current route: one getter per field.
const shown = {} as RouteLocationNormalizedLoaded;
for (const key of Object.keys(START_LOCATION))
  Object.defineProperty(shown, key, {
    get: () => props.route[key as keyof RouteLocationNormalizedLoaded],
    enumerable: true,
  });
provide(routeLocationKey, shallowReactive(shown));
</script>

<template>
  <slot />
</template>
