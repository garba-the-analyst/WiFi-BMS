<template>
  <div>
    <div class="head"><h1>Live</h1><span class="muted small">{{ siteName }}</span></div>
    <div class="panel"><LiveLine :site="currentSite" :height="320" /></div>
    <div class="panel small muted">
      <p style="margin:0 0 6px"><strong>How to read this.</strong> The line is the speed of the site's internet port, read from the router about twice a second and redrawn every half second. <em>Download</em> is data coming to customers; <em>Upload</em> is data they send.</p>
      <p style="margin:0">A gap means no reading reached us (the site PC or its internet is down), never zero traffic. If the badge says "No data from the site", check the site PC's agent: <span class="mono">sudo journalctl -u site-agent -n 50</span>.</p>
    </div>
  </div>
</template>
<script setup>
import { computed } from 'vue'
import { currentSite, config } from '../../api'
import LiveLine from '../../components/LiveLine.vue'
const siteName = computed(() => (currentSite.value ? ((config().sites || []).find((s) => s.slug === currentSite.value) || {}).name || currentSite.value : 'All sites'))
</script>
