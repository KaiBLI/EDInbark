<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { storeToRefs } from 'pinia'
import { useEDIStore } from '@/stores/edi'

import type * as Types from '@/types'

// reception statistics: EDI / AF layer, audio subchannels (from WASM) and
// playback of the selected service (browser). polled while the panel is open.

const props = defineProps<{
  getStats: () => Promise<Types.SourceStats | null>
  playback: Types.PlaybackStats
}>()

const POLL_MS = 1000

const { ensemble, selectedService } = storeToRefs(useEDIStore())

const stats = ref<Types.SourceStats | null>(null)

// rates, from the difference to the previous snapshot
const frameRate = ref(0) // AF frames / s
const kbitRate = ref(0) // kbit/s
let prev: { t: number; frames: number; bytes: number } | null = null

const poll = async () => {
  const s = await props.getStats()
  if (!s) return
  const t = performance.now()

  // counters go back to 0 on reset (other ensemble)
  if (prev && s.edi.rx_frames >= prev.frames) {
    const dt = (t - prev.t) / 1000
    if (dt > 0) {
      frameRate.value = (s.edi.rx_frames - prev.frames) / dt
      kbitRate.value = ((s.edi.rx_bytes - prev.bytes) * 8) / 1000 / dt
    }
  } else {
    frameRate.value = 0
    kbitRate.value = 0
  }
  prev = { t, frames: s.edi.rx_frames, bytes: s.edi.rx_bytes }
  stats.value = s
}

let timer: ReturnType<typeof setInterval> | undefined
onMounted(() => {
  poll()
  timer = setInterval(poll, POLL_MS)
})
onUnmounted(() => clearInterval(timer))

const fibErrorRate = computed(() => {
  const e = stats.value?.edi
  if (!e?.fib_count) return null
  return (e.fib_crc_errors / e.fib_count) * 100
})

// subchannels with the service(s) using them
const subchannels = computed(() =>
  (stats.value?.subchannels ?? []).map((sc) => {
    const labels = ensemble.value.services
      .filter((svc) => svc.components.some((c) => c.scid === sc.scid))
      .map((svc) => svc.label?.trim() ?? '-')
    return {
      ...sc,
      label: labels.length ? labels.join(', ') : '-',
      selected: selectedService.value?.scid === sc.scid,
    }
  }),
)

const fmt = (n: number | undefined) => (n ?? 0).toLocaleString()
</script>

<template>
  <div class="statistics">
    <section class="group">
      <h4>EDI</h4>
      <div class="items">
        <span class="item">
          <span class="key">Frames</span>
          <span class="value">{{ fmt(stats?.edi.rx_frames) }}</span>
          <span class="unit">({{ frameRate.toFixed(1) }}/s)</span>
        </span>
        <span class="item">
          <span class="key">Rate</span>
          <span class="value">{{ kbitRate.toFixed(0) }}</span>
          <span class="unit">kbit/s</span>
        </span>
        <span class="item" :class="{ bad: stats?.edi.af_seq_gaps }" title="AF frames missing (sequence numbers)">
          <span class="key">Missing</span>
          <span class="value">{{ fmt(stats?.edi.af_seq_gaps) }}</span>
        </span>
        <span class="item" :class="{ bad: stats?.edi.af_crc_errors }" title="AF frames with CRC mismatch">
          <span class="key">AF CRC</span>
          <span class="value">{{ fmt(stats?.edi.af_crc_errors) }}</span>
        </span>
        <span class="item" :class="{ bad: stats?.edi.af_errors }" title="AF frames that could not be decoded">
          <span class="key">AF errors</span>
          <span class="value">{{ fmt(stats?.edi.af_errors) }}</span>
        </span>
        <span class="item" :class="{ bad: stats?.edi.fib_crc_errors }" title="FIBs discarded due to CRC mismatch">
          <span class="key">FIB CRC</span>
          <span class="value">{{ fmt(stats?.edi.fib_crc_errors) }}</span>
          <span v-if="fibErrorRate !== null" class="unit">({{ fibErrorRate.toFixed(2) }} %)</span>
        </span>
      </div>
    </section>

    <section class="group">
      <h4>Playback</h4>
      <div class="items">
        <span class="item">
          <span class="key">Service</span>
          <span class="value">{{ selectedService?.label?.trim() ?? '-' }}</span>
        </span>
        <span class="item" :class="{ bad: playback.decodeErrors }" title="frames the audio decoder rejected">
          <span class="key">Decode errors</span>
          <span class="value">{{ fmt(playback.decodeErrors) }}</span>
        </span>
        <span class="item" :class="{ bad: playback.underruns }" title="playback ran out of audio (gaps)">
          <span class="key">Underruns</span>
          <span class="value">{{ fmt(playback.underruns) }}</span>
        </span>
        <span class="item" :class="{ bad: playback.dropped }" title="audio dropped: playback buffer full">
          <span class="key">Dropped</span>
          <span class="value">{{ fmt(playback.dropped) }}</span>
        </span>
        <span class="item" title="audio buffered for playback">
          <span class="key">Buffer</span>
          <span class="value">{{ playback.bufferedMs.toFixed(0) }}</span>
          <span class="unit">ms</span>
        </span>
      </div>
    </section>

    <section class="group">
      <h4>Subchannels</h4>
      <div v-if="subchannels.length" class="table">
        <div class="row head">
          <span class="num">SubCh</span>
          <span>Service</span>
          <span>Codec</span>
          <span>Sync</span>
          <span class="num" title="DAB+ AUs / MP2 frames">Frames</span>
          <span class="num" title="DAB+: AUs discarded (CRC / invalid position)">AU err</span>
          <span class="num" title="DAB+: superframes failing the Fire code check">SF err</span>
          <span class="num" title="sync lost">Sync lost</span>
          <span class="num" title="MP2: bytes skipped while re-syncing">Skipped</span>
        </div>
        <div
          v-for="sc in subchannels"
          :key="`stats-sc-${sc.scid}`"
          :class="['row', { selected: sc.selected }]"
        >
          <span class="num">{{ sc.scid }}</span>
          <span class="label">{{ sc.label }}</span>
          <span>{{ sc.codec === 'aac' ? 'DAB+' : sc.codec === 'mp2' ? 'DAB' : '-' }}</span>
          <span :class="{ bad: !sc.in_sync }">{{ sc.in_sync ? 'ok' : 'no' }}</span>
          <span class="num">{{ fmt(sc.frames) }}</span>
          <span class="num" :class="{ bad: sc.frame_errors }">{{
            sc.codec === 'aac' ? fmt(sc.frame_errors) : '-'
          }}</span>
          <span class="num" :class="{ bad: sc.superframe_errors }">{{
            sc.codec === 'aac' ? fmt(sc.superframe_errors) : '-'
          }}</span>
          <span class="num" :class="{ bad: sc.sync_losses }">{{ fmt(sc.sync_losses) }}</span>
          <span class="num" :class="{ bad: sc.skipped_bytes }">{{
            sc.codec === 'mp2' ? fmt(sc.skipped_bytes) : '-'
          }}</span>
        </div>
      </div>
      <div v-else class="info">no audio subchannels yet</div>
    </section>
  </div>
</template>

<style lang="scss" scoped>
.statistics {
  border-top: 1px solid hsl(var(--c-fg));
  font-family: var(--t-family-mono);
  font-size: var(--t-fs-s);
  padding: 8px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.group {
  > h4 {
    margin: 0 0 4px;
    font-size: var(--t-fs-s);
    font-weight: 600;
  }

  > .items {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 20px;

    > .item {
      display: flex;
      gap: 6px;

      > .key {
        opacity: 0.6;
      }
    }
  }

  > .info {
    opacity: 0.6;
  }
}

.table {
  > .row {
    display: grid;
    grid-template-columns: 48px 3fr 56px 40px repeat(5, 1fr);
    gap: 8px;
    padding: 2px 8px;

    &.head {
      opacity: 0.6;
    }

    &.selected {
      background: hsl(var(--c-fg) / 0.08);
    }

    > .num {
      text-align: end;
    }

    > .label {
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
  }
}

.bad {
  color: hsl(var(--c-error));

  > .key {
    opacity: 1 !important;
  }
}
</style>
