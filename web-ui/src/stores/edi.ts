import { computed, ref } from 'vue'
import { useStorage } from '@vueuse/core'
import { defineStore } from 'pinia'

import type * as Types from '@/types'

import { usePlayerStore } from './player'
import { loadSLS, saveSLS, pruneSLS } from './slsCache'

// remove old cached slideshow images once per page load
pruneSLS()

export const useEDIStore = defineStore('edi', () => {
  const playerStore = usePlayerStore()

  const connected = ref(false)

  // const ensemble = ref<Ensemble | null>(null)
  const ensemble = ref<Types.Ensemble>({
    eid: 0,
    services: [],
    subchannels: [],
  })

  const audioFormats = ref<Map<number, Types.AudioFormat>>(new Map())

  const dls = ref<Types.DL[]>([])
  const sls = ref<Types.SLS[]>([])

  // a service list row is one service component - identified by its sub-channel
  // (a secondary component shares the SId of its service)
  const selectedScid = ref<number | null>(null)

  const services = computed(() => {
    if (!ensemble.value) return []

    return ensemble.value.services
      .filter((svc) => svc.label !== undefined)
      .flatMap((svc) => {
        // "Primary" / "Secondary" markers only for services offering a secondary component
        const hasSecondary = svc.components.some((c) => !c.primary)

        return svc.components.map((comp) => {
          const role: Types.ComponentRole | undefined = hasSecondary
            ? comp.primary
              ? 'primary'
              : 'secondary'
            : undefined

          return {
            sid: svc.sid,
            scid: comp.scid,
            // a secondary component is named by its component label (FIG 1/4)
            label: (!comp.primary && comp.label) || svc.label,
            short_label: (!comp.primary && comp.short_label) || svc.short_label,
            serviceLabel: svc.label,
            role,
            language: comp.language,
            user_apps: comp.user_apps ?? [],
            subchannel: ensemble.value.subchannels.find((sc) => sc.id === comp.subchannel_id),
            audioFormat: audioFormats.value.get(comp.scid),
            // signalled in FIC - known before the first audio frame arrives
            audioCodec: comp.audio_codec,
            dl: dls.value.find((v) => v.scid === comp.scid),
            sls: sls.value.find((v) => v.scid === comp.scid),
            isPlaying: comp.scid === selectedScid.value && playerStore.state === 'playing',
          }
        })
      })
      .sort(
        (a, b) =>
          // by station, the primary component first, then its secondary ones
          a.serviceLabel!.localeCompare(b.serviceLabel!) ||
          a.sid - b.sid ||
          Number(a.role === 'secondary') - Number(b.role === 'secondary') ||
          a.label!.localeCompare(b.label!),
      )
  })

  const selectedService = computed(() => {
    return services.value.find((svc) => svc.scid === selectedScid.value)
  })

  const ediHost = useStorage('edi/host', 'edi-ch.digris.net', localStorage, {
    serializer: {
      read: (v) => v,
      write: (v) => v,
    },
  })

  const ediPort = useStorage('edi/port', 8855, localStorage, {
    serializer: {
      read: (v: string) => Number(v),
      write: (v: number) => v.toString(),
    },
  })

  const reset = async () => {
    console.debug('STORE: reset')
    ensemble.value = {
      eid: 0,
      services: [],
      subchannels: [],
    }
    audioFormats.value.clear()
    dls.value = []
    for (const v of sls.value) {
      if (v.url) URL.revokeObjectURL(v.url)
    }
    sls.value = []
    slsCacheRequested.clear()
    selectedScid.value = null
  }

  // `scid`: sub-channel of the service component (service list row) to select
  const selectService = async (scid: number) => {
    console.debug('STORE: selectService', scid)
    selectedScid.value = scid
  }

  const updateEnsemble = async (val: Types.Ensemble) => {
    console.debug('STORE: updateEnsemble', val)
    ensemble.value = val

    // show cached slideshow images for services seen for the first time
    if (!val.eid) return
    for (const svc of val.services) {
      const key = `${val.eid}:${svc.sid}`
      if (slsCacheRequested.has(key)) continue
      // components are announced in FIC after the service: wait for them.
      // the cache holds the station's (primary component's) image only
      const scids = svc.components.filter((c) => c.primary).map((c) => c.scid)
      if (!scids.length) continue
      slsCacheRequested.add(key)
      restoreSLS(val.eid, svc.sid, scids)
    }
  }

  // SLS cache: services (eid:sid) already looked up for the current ensemble
  const slsCacheRequested = new Set<string>()

  const restoreSLS = async (eid: number, sid: number, scids: number[]) => {
    const cached = await loadSLS(eid, sid)
    // ensemble changed meanwhile, or no image cached
    if (!cached || ensemble.value.eid !== eid) return

    for (const scid of scids) {
      // a live image already arrived: it is newer than the cached one
      if (sls.value.some((v) => v.scid === scid)) continue
      sls.value.push({
        scid,
        mimetype: cached.mimetype,
        md5: cached.md5,
        len: cached.len,
        width: cached.width,
        height: cached.height,
        url: URL.createObjectURL(cached.blob),
        cached: true,
      })
    }
  }

  // store the image for the service(s) using this subchannel
  const cacheSLS = async (val: Types.SLS, blob: Blob, width: number, height: number) => {
    const eid = ensemble.value.eid
    if (!eid || !val.mimetype) return

    // cached per station (eid:sid): images of its primary component only
    const sids = ensemble.value.services
      .filter((svc) => svc.components.some((c) => c.primary && c.scid === val.scid))
      .map((svc) => svc.sid)

    for (const sid of sids) {
      await saveSLS({
        eid,
        sid,
        mimetype: val.mimetype,
        md5: val.md5,
        len: val.len,
        width,
        height,
        blob,
        ts: Date.now(),
      })
    }
  }

  const setAudioFormat = async (scid: number, val: Types.AudioFormat) => {
    // console.debug('STORE: setAudioFormat', scid, val)
    // NOTE: i assume this does not change (at least not in the same session),
    // except for a switch between DAB (MP2) and DAB+ (AAC)
    if (audioFormats.value.get(scid)?.kind !== val.kind) {
      audioFormats.value.set(scid, val)
    }
  }

  const updateDL = async (val: Types.DL) => {
    const index = dls.value.findIndex((v) => v.scid === val.scid)
    if (-1 !== index) {
      dls.value[index] = val
    } else {
      dls.value.push(val)
    }
  }

  const updateSLS = async (val: Types.SLS) => {
    // the MOT carousel repeats images: nothing to do if it is the one shown
    // (live). a cached one is still replaced, to refresh the cache entry.
    const current = sls.value.find((v) => v.scid === val.scid)
    if (current && !current.cached && val.md5 && current.md5 === val.md5) {
      return
    }

    // create a Blob URL
    if (val.data && val.mimetype) {
      const blob = new Blob([new Uint8Array(val.data)], { type: val.mimetype })
      const url = URL.createObjectURL(blob)

      // get image dimensions (check if this has any implications as we need to load/decode the image here)
      const getImageSize = (url: string): Promise<{ width: number; height: number }> =>
        new Promise((resolve) => {
          const img = new window.Image()
          // oxlint-disable-next-line prefer-add-event-listener
          img.onload = () => {
            resolve({ width: img.naturalWidth, height: img.naturalHeight })
          }
          // oxlint-disable-next-line prefer-add-event-listener
          img.onerror = () => {
            resolve({ width: 0, height: 0 })
          }
          img.src = url
        })

      const { width, height } = await getImageSize(url)

      // only cache images the browser can display
      if (width && height) {
        cacheSLS(val, blob, width, height)
      }

      // oxlint-disable-next-line @typescript-eslint/no-unused-vars
      const { data, ...rest } = val
      val = { ...rest, url, width, height }
    }

    // look up again: the list may have changed while the image was loading
    const index = sls.value.findIndex((v) => v.scid === val.scid)

    // revoke old object URL if it exists
    if (-1 !== index && sls.value[index].url) {
      URL.revokeObjectURL(sls.value[index].url!)
    }

    if (-1 !== index) {
      sls.value[index] = val
    } else {
      sls.value.push(val)
    }
  }

  return {
    // state
    connected,
    ensemble,
    services,
    selectedService,
    selectedScid,
    audioFormats,
    // settings
    ediHost,
    ediPort,
    // methods
    reset,
    selectService,
    // state updates
    updateEnsemble,
    setAudioFormat,
    updateDL,
    updateSLS,
  }
})
