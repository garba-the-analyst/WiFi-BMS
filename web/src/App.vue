<template>
  <router-view />
  <!-- Legal links on every customer page. Plain links to static pages, so they load without the app and before login. -->
  <footer v-if="!staff" class="legal-links">
    <a href="/terms.html">Terms of use</a>
    <span aria-hidden="true">·</span>
    <a href="/privacy.html">Privacy policy</a>
  </footer>
</template>

<script setup>
import { computed } from 'vue'
import { useRoute } from 'vue-router'

const route = useRoute()
const staff = computed(() => route.path.startsWith('/admin'))
</script>

<style scoped>
.legal-links { display: flex; justify-content: center; gap: 10px; padding: 20px 16px 28px; font-size: 13px; color: var(--muted, #5b6678); }
.legal-links a { color: inherit; text-decoration: underline; text-underline-offset: 2px; }
</style>
