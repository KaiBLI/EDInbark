// Media Session integration: lock screen / notification / media key controls.
//
// Browsers only show media controls for pages that play an HTML media element.
// EDInbark plays through the Web Audio API, so a silent, looping <audio> element
// is played alongside it to "own" the media session. It has to be started from a
// user gesture (play click, or a media session action) - see `activate()`.

import { watch, type Ref } from 'vue'
import type * as Types from '@/types'

// the parts of a (store) service used here
interface MediaService {
  sid: number
  scid: number
  label?: string
  dl?: Types.DL
  sls?: Types.SLS
}

interface Options {
  service: Ref<MediaService | undefined>
  services: Ref<MediaService[]>
  state: Ref<Types.PlayerState>
  ensembleLabel: Ref<string | undefined>
  // `scid`: sub-channel of the service component to play
  play: (scid: number) => Promise<void> | void
  stop: () => Promise<void> | void
  // element that plays the actual audio (iOS). if given, it is used instead of
  // the silent keepalive element.
  mediaElement?: HTMLAudioElement | null
}

// 10 s of 8-bit mono silence (Chrome on Android ignores media shorter than 5 s)
function silentWavUrl(seconds = 10, rate = 8000): string {
  const n = seconds * rate
  const buf = new ArrayBuffer(44 + n)
  const v = new DataView(buf)
  const str = (offset: number, s: string) => {
    for (let i = 0; i < s.length; i++) v.setUint8(offset + i, s.charCodeAt(i))
  }
  str(0, 'RIFF')
  v.setUint32(4, 36 + n, true)
  str(8, 'WAVE')
  str(12, 'fmt ')
  v.setUint32(16, 16, true) // fmt chunk size
  v.setUint16(20, 1, true) // PCM
  v.setUint16(22, 1, true) // mono
  v.setUint32(24, rate, true)
  v.setUint32(28, rate, true) // byte rate
  v.setUint16(32, 1, true) // block align
  v.setUint16(34, 8, true) // bits per sample
  str(36, 'data')
  v.setUint32(40, n, true)
  new Uint8Array(buf, 44).fill(128) // 8-bit PCM is unsigned: 128 = silence
  return URL.createObjectURL(new Blob([buf], { type: 'audio/wav' }))
}

function dlPlusValue(service: MediaService | undefined, kind: string): string | undefined {
  return service?.dl?.dl_plus?.find((t) => t.kind === kind)?.value?.trim() || undefined
}

export function useMediaSession(options: Options) {
  const supported = 'mediaSession' in navigator
  const ms = supported ? navigator.mediaSession : null

  let keepalive: HTMLAudioElement | null = options.mediaElement ?? null
  let lastScid: number | null = null

  const activate = () => {
    if (!supported && !keepalive) return
    if (!keepalive) {
      keepalive = new Audio(silentWavUrl())
      keepalive.loop = true
    }
    keepalive.play().catch((e) => console.debug('MediaSession: keepalive not started', e))
  }

  const deactivate = () => {
    keepalive?.pause()
  }

  const play = async (scid: number) => {
    activate()
    await options.play(scid)
  }

  const stop = async () => {
    deactivate()
    await options.stop()
  }

  // step through the service list (sorted by label), wrapping around
  const step = async (offset: number) => {
    const list = options.services.value
    if (!list.length) return
    const current = options.service.value
    const idx = current ? list.findIndex((s) => s.scid === current.scid) : -1
    const next = list[(idx + offset + list.length) % list.length]
    if (next) await play(next.scid)
  }

  if (ms) {
    const handlers: [MediaSessionAction, MediaSessionActionHandler][] = [
      [
        'play',
        () => {
          // sub-channel 0 is valid
          const scid = options.service.value?.scid ?? lastScid
          if (scid != null) play(scid)
        },
      ],
      ['pause', () => stop()],
      ['stop', () => stop()],
      ['nexttrack', () => step(1)],
      ['previoustrack', () => step(-1)],
    ]
    for (const [action, handler] of handlers) {
      try {
        ms.setActionHandler(action, handler)
      } catch {
        // action not supported by this browser
      }
    }

    // metadata: station name, DL(+) text, ensemble, slideshow as artwork
    watch(
      () => {
        const svc = options.service.value
        const artist = dlPlusValue(svc, 'ITEM_ARTIST')
        const title = dlPlusValue(svc, 'ITEM_TITLE')
        return {
          scid: svc?.scid,
          station: svc?.label?.trim(),
          // "Artist - Title" from DL+, otherwise the plain DL text
          text: artist && title ? `${artist} - ${title}` : (title ?? svc?.dl?.label?.trim()),
          ensemble: options.ensembleLabel.value?.trim(),
          artwork: svc?.sls?.url,
          mimetype: svc?.sls?.mimetype,
        }
      },
      (m) => {
        if (m.scid != null) lastScid = m.scid
        if (!m.station) {
          ms.metadata = null
          return
        }
        ms.metadata = new MediaMetadata({
          title: m.text || m.station,
          artist: m.text ? m.station : '',
          album: m.ensemble ?? '',
          artwork: m.artwork ? [{ src: m.artwork, ...(m.mimetype ? { type: m.mimetype } : {}) }] : [],
        })
      },
      { immediate: true },
    )

    watch(
      options.state,
      (state) => {
        // stopped is reported as paused, so the lock screen keeps offering "play"
        ms.playbackState = state === 'playing' ? 'playing' : 'paused'
        // live radio: no seek bar
        try {
          ms.setPositionState()
        } catch {
          // not supported
        }
      },
      { immediate: true },
    )
  }

  return { play, stop, activate, deactivate }
}
