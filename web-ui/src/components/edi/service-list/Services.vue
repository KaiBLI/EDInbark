<script setup lang="ts">
import { storeToRefs } from 'pinia'
import { useEDIStore } from '@/stores/edi'

import Service from './Service.vue'

const ediStore = useEDIStore()
const { services } = storeToRefs(ediStore)

defineEmits<{
  (event: 'select', scid: number): void
  (event: 'play', scid: number): void
  (event: 'stop'): void
}>()
</script>

<template>
  <div class="services">
    <Service
      v-for="service in services"
      :key="`service-${service.scid}`"
      :service="service"
      @select="$emit('select', $event)"
      @play="$emit('play', $event)"
      @stop="$emit('stop', $event)"
    />
  </div>
</template>

<style lang="scss" scoped>
.services {
  min-height: 100%;
}
.service {
  padding: 8px;
  &:nth-child(even) {
    background: hsl(var(--c-fg) / 0.05);
  }
}
</style>
