<script setup lang="ts">
import { computed } from 'vue'
import { storeToRefs } from 'pinia'
import { useEDIStore } from '@/stores/edi'

import HexValue from '@/components/ui/HexValue.vue'

const ediStore = useEDIStore()
const { ensemble, audioFormats } = storeToRefs(ediStore)

// `scid`: sub-channel of the service component
defineEmits<{
  (event: 'select', scid: number): void
}>()

const services = computed(() => {
  if (!ensemble.value) return []

  return ensemble.value.services
    .flatMap((svc) => {
      const hasSecondary = svc.components.some((c) => !c.primary)

      return svc.components.map((comp) => {
        const subchannel = ensemble.value.subchannels.find((sc) => sc.id === comp.subchannel_id)

        return {
          sid: svc.sid,
          // a secondary component is named by its component label (FIG 1/4)
          label: (!comp.primary && comp.label) || svc.label,
          short_label: (!comp.primary && comp.short_label) || svc.short_label,
          // "Primary" / "Secondary" only for services offering a secondary component
          role: hasSecondary ? (comp.primary ? 'Primary' : 'Secondary') : null,
          scids: comp.scids,
          scid: comp.scid,
          language: comp.language,
          user_apps: comp.user_apps,
          audioFormat: audioFormats.value.get(comp.scid),
          subchannel,
        }
      })
    })
    .sort((a, b) => a.scid - b.scid)
})
</script>

<template>
  <div class="service-table">
    <div v-if="services.length" class="table">
      <div
        class="service"
        v-for="(svc, index) in services ?? []"
        :key="`table-svc-${index}`"
        @click.prevent="$emit('select', svc.scid)"
      >
        <span class="scid">{{ svc.scid }}</span>
        <HexValue class="sid" :value="svc.sid" />
        <span class="label">
          <span>{{ svc?.label ?? '-' }}</span>
          <span
            v-if="svc.role"
            :class="['role', { 'role--secondary': svc.role === 'Secondary' }]"
            :title="svc.scids != null ? `SCIdS ${svc.scids}` : undefined"
            >{{ svc.role }}</span
          >
        </span>
        <span class="short-label">{{ svc?.short_label ?? '-' }}</span>
        <span class="language">{{ svc?.language ?? '-' }}</span>
        <span class="user-apps">
          <span v-if="svc?.user_apps">
            {{ svc.user_apps.join(', ') }}
          </span>
        </span>
        <span class="audio-format">
          <span v-if="svc?.audioFormat">
            <span class="codec">{{ svc.audioFormat.codec }}</span>
            <span>{{ svc.audioFormat.samplerate }} kHz</span>
            <span>@ {{ svc.audioFormat.bitrate }} kBit/s</span>
            <span v-if="svc.audioFormat.channels == 2">S</span>
            <span v-else>M</span>
          </span>
          <span v-else>format not supported</span>
        </span>
        <span class="subchannel">
          <span v-if="svc?.subchannel">
            SA: {{ String(svc.subchannel.start).padStart(3, '0') }} CU: {{ svc.subchannel.size }} •
            {{ svc.subchannel.pl }}
          </span>
        </span>
      </div>
    </div>
    <div v-else class="table table--skeleton">
      <div class="info">
        <span>no services scanned</span>
      </div>
    </div>
  </div>
</template>

<style lang="scss" scoped>
.service-table {
  border-top: 1px solid hsl(var(--c-fg));
  font-family: var(--t-family-mono);
}

.table {
  padding-top: 8px;
  padding-bottom: 8px;
  font-size: var(--t-fs-s);
  .service {
    display: grid;
    grid-template-columns: 32px 48px 2fr 1fr 1fr 40px 3fr 3fr;
    gap: 8px;
    padding: 2px 8px;
    cursor: pointer;

    strong {
      font-weight: 600;
    }

    &:hover {
      background: hsl(var(--c-fg) / 0.05);
    }

    > .scid {
      text-align: end;
    }

    > .label {
      display: flex;
      gap: 6px;
      align-items: baseline;

      > .role {
        padding: 0 4px;
        font-size: var(--t-fs-xs);
        border-radius: var(--b-r-s);
        border: 1px solid hsl(var(--c-cta));

        &.role--secondary {
          background: hsl(var(--c-cta));
          color: hsl(var(--c-cta-fg));
        }
      }
    }

    > .audio-format {
      > span {
        display: flex;
        gap: 4px;
        > .codec {
          min-width: 66px;
        }
      }
    }
  }
  &--skeleton {
    padding: 8px;
    > .info {
      .message {
        display: inline-flex;
        color: hsl(var(--c-fg));
        padding: 2px 4px;
        font-size: var(--t-fs-s);
      }
    }
  }
}
</style>
