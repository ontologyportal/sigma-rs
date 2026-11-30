<script setup lang="ts">
/** The fullscreen toggle's icon: outward corner brackets to enter, inward
 *  ones to `exit`. */
defineProps<{ exit?: boolean }>();

const ENTER_PATH =
  "M2 5.5V2.75A.75.75 0 0 1 2.75 2h2.75M2 10.5v2.75c0 .414.336.75.75.75h2.75" +
  "M14 5.5V2.75a.75.75 0 0 0-.75-.75h-2.75M14 10.5v2.75a.75.75 0 0 1-.75.75h-2.75";
const EXIT_PATH =
  "M5.5 2v2.75a.75.75 0 0 1-.75.75H2M10.5 2v2.75c0 .414.336.75.75.75H14" +
  "M5.5 14v-2.75a.75.75 0 0 0-.75-.75H2M10.5 14v-2.75c0-.414.336-.75.75-.75H14";
</script>

<template>
  <svg
    viewBox="0 0 16 16"
    width="16"
    height="16"
    fill="none"
    stroke="currentColor"
    stroke-width="1.5"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path :d="exit ? EXIT_PATH : ENTER_PATH" />
  </svg>
</template>
