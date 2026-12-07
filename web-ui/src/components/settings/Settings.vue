<script setup lang="ts">
import { computed } from 'vue'
import { storeToRefs } from 'pinia'
import { useColorMode } from '@vueuse/core'
import { usePlayerStore } from '@/stores/player'
import { useEDIStore } from '@/stores/edi'

import IconTheme from '@/components/icons/IconTheme.vue'
import Input from '@/components/ui/Input.vue'

const { volume } = storeToRefs(usePlayerStore())
const { selectedService } = storeToRefs(useEDIStore())

// decoder used for the selected service, based on its audio format
// (DAB+ = AAC via faad2, DAB = MP2 via symphonia / wasm)
const decoderName = computed(() => {
  switch (selectedService.value?.audioFormat?.kind) {
    case 'aac':
      return 'FAAD2Decoder'
    case 'mp2':
      return 'Mp2Decoder (symphonia)'
    default:
      return '–'
  }
})

const { store: theme } = useColorMode({
  attribute: 'data-theme',
  storageKey: 'ui:theme',
})

const toggleTheme = () => {
  theme.value = theme.value === 'dark' ? 'light' : 'dark'
}
</script>

<template>
  <div class="settings">
    <div :class="['theme', theme]">
      <IconTheme @click="toggleTheme()" :size="16" />
    </div>
    <div class="volume">
      <Input type="range" v-model="volume" min="0" max="1" step="0.0025" />
    </div>
    <div class="decoder">
      <span>Decoder:</span>
      <span>{{ decoderName }}</span>
    </div>
  </div>
</template>

<style lang="scss" scoped>
.settings {
  display: flex;
  gap: 0.5rem;
  align-items: center;
  padding: 0 0.5rem;
  > .theme {
    display: flex;
    align-items: center;
    > svg {
      cursor: pointer;
    }
  }
  > .volume {
    display: flex;
    align-items: center;
  }
  > .decoder {
    font-size: var(--t-fs-s);
    font-family: var(--t-family-mono);
    flex-grow: 1;
    gap: 0.25rem;
    display: flex;
    justify-content: flex-end;
  }
}
</style>
