<script setup lang="ts">
import type { Ref, ComputedRef } from 'vue'
import { computed, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'
import { useStorage } from '@vueuse/core'
import { useBrowser } from './composables/browser'
import { useMediaSession } from './composables/mediaSession'
import settings from '@/settings'

// TODO: how to import cross-package?
import { EDI, Mp2Decoder } from '../../wasm/pkg'

// import FAAD2Decoder from '@/decoder/faad2'
import FAAD2Decoder from '@ohrstrom/faad2-wasm/faad2_decoder.js'
import { Upsampler } from '@/decoder/upsampler'

import type * as Types from '@/types'

import { useEDIStore } from '@/stores/edi'
import { usePlayerStore } from '@/stores/player'

import Panel from '@/components/ui/Panel.vue'
import Connection from '@/components/edi/connection/Connection.vue'
import Ensemble from '@/components/edi/ensemble/Ensemble.vue'
import ServiceTable from '@/components/edi/ensemble/ServiceTable.vue'
import ServiceDetail from '@/components/edi/service-detail/Service.vue'
import ServiceList from '@/components/edi/service-list/Services.vue'

import Settings from '@/components/settings/Settings.vue'
import EnsembleDiscovery from '@/components/directory/EnsembleDiscovery.vue'
import Statistics from '@/components/edi/statistics/Statistics.vue'
import BrowserSupport from '@/components/browser/BrowserSupport.vue'
import Footer from '@/components/footer/Footer.vue'

const { browser } = useBrowser()

const resample = async (
  buffer: Float32Array,
  sourceRate: number,
  targetRate: number,
): Promise<Float32Array> => {
  if (sourceRate === targetRate) {
    return buffer // no resampling needed
  }

  const numFrames = buffer.length

  // Calculate target length
  const targetLength = Math.ceil((numFrames * targetRate) / sourceRate)

  // Create OfflineAudioContext
  const offlineContext = new OfflineAudioContext({
    numberOfChannels: 1,
    length: targetLength,
    sampleRate: targetRate,
  })

  // Create buffer in source rate
  const audioBuffer = offlineContext.createBuffer(1, numFrames, sourceRate)
  audioBuffer.copyToChannel(buffer, 0)

  // Buffer source
  const sourceNode = offlineContext.createBufferSource()
  sourceNode.buffer = audioBuffer
  sourceNode.connect(offlineContext.destination)
  sourceNode.start()

  // Render
  const resampledBuffer = await offlineContext.startRendering()

  return resampledBuffer.getChannelData(0)
}

// iPhone / iPod / iPad (iPadOS reports itself as a Mac with touch)
const isIOS = (): boolean =>
  /iPad|iPhone|iPod/.test(navigator.userAgent) ||
  (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1)

// Safari 16.4+ Audio Session API: declare media playback, so audio keeps playing
// in the background and with the iOS ring / silent switch set to silent
const audioSession = (navigator as Navigator & { audioSession?: { type: string } }).audioSession
if (audioSession) {
  try {
    audioSession.type = 'playback'
  } catch (e) {
    console.debug('EDInbark: audio session type not set', e)
  }
}

interface Analyser {
  l: AnalyserNode
  r: AnalyserNode
}

class EDInbark {
  edi: EDI
  ws: WebSocket | null = null
  audioContext: AudioContext | null = null
  workletNode: AudioWorkletNode | null = null
  gainNode: GainNode | null = null
  gainFadeNode: GainNode | null = null
  decoder: FAAD2Decoder | AudioDecoder | null = null
  useFAAD2Decoder: boolean = true
  // DAB (MPEG Audio Layer II) decoder - in WASM, as browsers can not decode MP2
  mp2Decoder: Mp2Decoder | null = null
  // L/R upsamplers for MP2 at a lower rate than the context (24 kHz LSF -> 48 kHz)
  mp2Upsamplers: [Upsampler, Upsampler] | null = null
  analyser: Analyser | null = null
  analyserReading = false

  // faad decoder
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  faad: any = undefined

  decodeAudio: boolean = false
  volume: number = 0

  // iOS suspends Web Audio when Safari is in the background / the phone is locked,
  // unless the audio is played by a media element. so there the output is routed
  // through an <audio> element (MediaStream) instead of the context destination.
  readonly elementOutput: boolean = isIOS()
  readonly outputElement: HTMLAudioElement | null = this.elementOutput ? new Audio() : null

  // Store methods
  updateEnsemble: typeof useEDIStore.prototype.updateEnsemble
  updateDL: typeof useEDIStore.prototype.updateDL
  updateSLS: typeof useEDIStore.prototype.updateSLS
  selectService: typeof useEDIStore.prototype.selectService
  setAudioFormat: typeof useEDIStore.prototype.setAudioFormat
  setPlayerState: typeof usePlayerStore.prototype.setState

  // Reactive store state
  connected: Ref<boolean>
  selectedService: ComputedRef<Types.Service | undefined>
  playerVolume: ComputedRef<number>

  level: Ref<Types.Level>

  // playback statistics of the current service (reset on service change)
  playbackStats: Ref<Types.PlaybackStats>

  constructor({
    updateEnsemble,
    updateDL,
    updateSLS,
    selectService,
    setAudioFormat,
    setPlayerState,
    //
    connected,
    selectedService,
    playerVolume,
  }: {
    updateEnsemble: typeof useEDIStore.prototype.updateEnsemble
    updateDL: typeof useEDIStore.prototype.updateDL
    updateSLS: typeof useEDIStore.prototype.updateSLS
    selectService: typeof useEDIStore.prototype.selectService
    setAudioFormat: typeof useEDIStore.prototype.setAudioFormat
    setPlayerState: typeof usePlayerStore.prototype.setState
    //
    connected: Ref<boolean>
    selectedService: ComputedRef<Types.Service | undefined>
    playerVolume: ComputedRef<number>
  }) {
    console.log('EDInbark:init')

    // pinia store mappings
    this.updateEnsemble = updateEnsemble
    this.updateDL = updateDL
    this.updateSLS = updateSLS
    this.selectService = selectService
    this.setAudioFormat = setAudioFormat
    this.setPlayerState = setPlayerState
    //
    this.connected = connected
    this.selectedService = selectedService
    this.playerVolume = playerVolume

    this.level = ref<Types.Level>({
      l: 0,
      r: 0,
    })

    this.playbackStats = ref<Types.PlaybackStats>({
      decodeErrors: 0,
      underruns: 0,
      dropped: 0,
      bufferedMs: 0,
    })

    /******************************************************************
     EDI Events / Callbacks
     ******************************************************************/

    const edi = new EDI()

    edi.addEventListener('ensemble_updated', async (e: CustomEvent) => {
      await this.updateEnsemble(e.detail as Types.Ensemble)
    })

    edi.addEventListener('mot_image', async (e: CustomEvent) => {
      // console.debug('EDInbark: mot_image', e.detail)
      await this.updateSLS(e.detail as Types.SLS)
    })

    edi.addEventListener('dl_object', async (e: CustomEvent) => {
      await this.updateDL(e.detail as Types.DL)
    })

    edi.addEventListener('audio_segment', async (e: CustomEvent) => {
      const segment = e.detail as Types.AudioSegment

      if (segment.audio_format) {
        this.setAudioFormat(segment.scid, segment.audio_format)
      }

      if (!this.decodeAudio) {
        return
      }

      const selected = this.selectedService.value
      if (!selected) {
        return
      }

      if (segment.scid !== selected.scid) {
        return
      }

      const isMP2 = segment.audio_format?.kind === 'mp2'

      segment.frames.forEach((frame) => {
        if (isMP2) {
          this.processMP2Frame(new Uint8Array(frame))
        } else {
          this.processAACSegment(new Uint8Array(frame))
        }
      })
    })

    this.edi = edi

    // Watch for selected SID changes
    watch(
      () => this.selectedService.value?.scid,
      async (newScid, oldScid) => {
        if (newScid !== oldScid) {
          await this.resetAudioDecoder(this.selectedService.value?.audioFormat)
          await this.startAnalyser()
          await this.fadeIn(0.2)
        }
        // this.decodeAudio = true
      },
      { immediate: true },
    )

    // Watch settings
    watch(
      () => this.playerVolume.value,
      async (val) => {
        this.volume = val
        if (this.gainNode) {
          this.gainNode.gain.value = val
        }
      },
      { immediate: true },
    )
  }

  private wsOnMessage = (event: MessageEvent) => {
    this.edi.feed(new Uint8Array(event.data))
  }

  private wsOnMClose = () => {
    console.info('WebSocket closed')
    this.connected.value = false
    this.ws = null
    this.wsReset()
  }

  private wsOnError = (e: Event) => {
    console.error('WebSocket error:', e)
  }

  private wsReset(): void {
    if (!this.ws) return
    this.ws.removeEventListener('message', this.wsOnMessage)
    this.ws.removeEventListener('close', this.wsOnMClose)
    this.ws.removeEventListener('error', this.wsOnError)
  }

  private getWsUri(host: string, port: number): string {
    const path = settings.FRAME_FORWARDER_ENDPOINT
    // in case of an absolute URL
    if (path.startsWith('ws://') || path.startsWith('wss://')) {
      return `${path}/${host}/${port}/`
    }

    // build ws url depending on protocol
    const isHttps = document.location.protocol === 'https:'
    return `${isHttps ? 'wss://' : 'ws://'}${document.location.host}${path}/${host}/${port}/`
  }

  async connect(conn: { host: string; port: number }): Promise<void> {
    // const uri = `ws://localhost:9000/ws/${conn.host}/${conn.port}/`

    const uri = this.getWsUri(conn.host, conn.port)

    console.log('EDInbark:connect', conn.host, conn.port, uri)

    const ws = new WebSocket(uri)

    ws.binaryType = 'arraybuffer'

    ws.addEventListener('message', this.wsOnMessage)
    ws.addEventListener('close', this.wsOnMClose)
    ws.addEventListener('error', this.wsOnError)

    this.ws = ws
    this.connected.value = true

    if (!this.decoder) {
      await this.initializeAudioDecoder()
    }
  }

  async reset(): Promise<void> {
    console.log('EDInbark:reset')

    if (this.ws) {
      this.wsReset()

      try {
        this.ws.close(1000, 'Client disconnecting')

        await new Promise<void>((resolve) => {
          this.ws!.addEventListener('close', () => resolve(), { once: true })
        })
      } catch (err) {
        console.warn('WebSocket close error:', err)
      }

      this.ws = null
    }

    await this.edi.reset()

    this.connected.value = false
  }

  async initializeAudioDecoder(): Promise<void> {
    console.log('EDInbark: initializeAudioDecoder')

    if (this.decoder) {
      console.info('EDInbark: decoder already initialized')
      return
    }

    const sampleRate = this.useFAAD2Decoder ? 48_000 : 24_000

    const audioContext = new AudioContext({
      latencyHint: 'balanced',
      sampleRate,
      // sampleRate: 48_000, // when using faad2 decoder
      // sampleRate: 24_000, // when using browser nadive decoder
    })

    await audioContext.audioWorklet.addModule('pcm-processor.js')

    const workletNode = new AudioWorkletNode(audioContext, 'pcm-processor', {
      outputChannelCount: [2],
    })

    // channel splitter
    const splitter = audioContext.createChannelSplitter(2)

    // L/R analysers
    const analyserL = audioContext.createAnalyser()
    const analyserR = audioContext.createAnalyser()

    analyserL.fftSize = 8192
    analyserR.fftSize = 8192

    // connect chain:
    // worklet → splitter
    // splitter → analyserL (channel 0), analyserR (channel 1)
    workletNode.connect(splitter)

    splitter.connect(analyserL, 0)
    splitter.connect(analyserR, 1)

    // user-controlled volume control
    const gainNode = audioContext.createGain()
    gainNode.gain.value = this.volume

    // Fade in/out control
    const gainFadeNode = audioContext.createGain()
    gainFadeNode.gain.setValueAtTime(0.0, audioContext.currentTime)

    workletNode.connect(gainNode)
    gainNode.connect(gainFadeNode)

    // underruns / dropped buffers / buffer level, reported by the worklet
    workletNode.port.addEventListener('message', (e: MessageEvent) => {
      if (e.data?.type === 'stats') {
        const s = this.playbackStats.value
        s.underruns = e.data.underruns
        s.dropped = e.data.dropped
        s.bufferedMs = e.data.bufferedMs
      }
    })
    workletNode.port.start()

    if (this.outputElement) {
      const streamDestination = audioContext.createMediaStreamDestination()
      gainFadeNode.connect(streamDestination)
      this.outputElement.srcObject = streamDestination.stream
    } else {
      gainFadeNode.connect(audioContext.destination)
    }

    // iOS: the context gets suspended / "interrupted" (lock screen, calls, other
    // apps). try to resume it whenever it stops while a service is playing.
    audioContext.addEventListener('statechange', () => {
      console.debug('EDInbark: audio context state', audioContext.state)
      if (audioContext.state !== 'running' && audioContext.state !== 'closed' && this.decodeAudio) {
        audioContext.resume().catch(() => {})
      }
    })

    let decoder: FAAD2Decoder | AudioDecoder | null = null

    if (this.useFAAD2Decoder) {
      decoder = new FAAD2Decoder({
        output: (audioData) => {
          this.playDecodedAudio(audioData)
        },
        error: (e) => {
          this.playbackStats.value.decodeErrors++
          console.error('Decoder error:', e)
        },
      })
    } else {
      decoder = new AudioDecoder({
        output: (audioData) => {
          this.playDecodedAudio(audioData)
        },
        error: (e) => {
          this.playbackStats.value.decodeErrors++
          console.error('Decoder error:', e)
        },
      })
    }

    this.audioContext = audioContext
    this.workletNode = workletNode
    this.gainNode = gainNode
    this.gainFadeNode = gainFadeNode
    this.decoder = decoder
    this.analyser = {
      l: analyserL,
      r: analyserR,
    }
  }
  async resetAudioDecoder(audioFormat: Types.AudioFormat): Promise<void> {
    console.log('EDInbark: resetAudioDecoder', audioFormat)

    if (!this.decoder) {
      console.info('EDInbark: decoder not initialized')
      return
    }

    if (!this.workletNode) {
      console.info('EDInbark: worklet node not initialized')
      return
    }

    this.setPlayerState('stopped')

    this.decoder.reset()

    // DAB (MP2): decoded in WASM - nothing to configure on the AAC decoder
    if (audioFormat?.kind === 'mp2') {
      this.mp2Decoder?.reset()
      this.mp2Upsamplers?.forEach((u) => u.reset())
    } else {
      const codec = 'mp4a.40.5'
      const asc = new Uint8Array(audioFormat?.asc ?? [])

      await this.decoder.configure({
        codec,
        sampleRate: 48_000,
        numberOfChannels: 2,
        description: asc.buffer,
      })
    }

    /* oxlint-disable unicorn/require-post-message-target-origin */
    this.workletNode.port.postMessage({
      type: 'reset',
    })
    /* oxlint-enable unicorn/require-post-message-target-origin */

    this.playbackStats.value = {
      decodeErrors: 0,
      underruns: 0,
      dropped: 0,
      bufferedMs: 0,
    }

    // NOTE: is this a good idea?
    await new Promise<void>((resolve) => {
      // eslint-disable-next-line @typescript-eslint/no-unused-vars
      const timeout = setTimeout(() => {
        resolve()
      }, 10)
    })
  }

  async processAACSegment(frame: Uint8Array): Promise<void> {
    if (!this.decoder) {
      console.info('decoder not initialized')
      return
    }

    if (!this.audioContext) {
      console.info('context not initialized')
      return
    }

    if (!this.decodeAudio) {
      console.info('decodeAudio disabled')
      return
    }

    const chunk = new EncodedAudioChunk({
      type: 'key',
      timestamp: this.audioContext.currentTime * 1e6,
      data: frame,
    })

    try {
      this.decoder.decode(chunk)
    } catch (err) {
      this.playbackStats.value.decodeErrors++
      console.warn('Decoder error:', err)
      // await this.resetAudioDecoder()
    }
  }

  processMP2Frame(frame: Uint8Array): void {
    if (!this.audioContext) {
      console.info('context not initialized')
      return
    }

    if (!this.decodeAudio) {
      return
    }

    if (!this.mp2Decoder) {
      this.mp2Decoder = new Mp2Decoder()
    }

    let interleaved: Float32Array
    try {
      interleaved = this.mp2Decoder.decode(frame)
    } catch (err) {
      this.playbackStats.value.decodeErrors++
      console.warn('MP2 decoder error:', err)
      return
    }

    const channels = this.mp2Decoder.channels
    const sampleRate = this.mp2Decoder.samplerate
    if (!channels || !interleaved.length) {
      return
    }

    // deinterleave (mono is duplicated to L/R)
    const numFrames = interleaved.length / channels
    const rightOffset = channels > 1 ? 1 : 0
    let left = new Float32Array(numFrames)
    let right = new Float32Array(numFrames)
    for (let i = 0; i < numFrames; i++) {
      left[i] = interleaved[i * channels]
      right[i] = interleaved[i * channels + rightOffset]
    }

    // integer ratio (24 kHz LSF -> 48 kHz): resample synchronously, keeping frame order
    // and continuity across frames. other ratios fall back to playPCM's resampler.
    const targetRate = this.audioContext.sampleRate
    const ratio = targetRate / sampleRate
    if (ratio > 1 && Number.isInteger(ratio)) {
      let upsamplers = this.mp2Upsamplers
      if (!upsamplers || upsamplers[0].ratio !== ratio) {
        upsamplers = [new Upsampler(ratio), new Upsampler(ratio)]
        this.mp2Upsamplers = upsamplers
      }
      const [upL, upR] = upsamplers
      left = upL.process(left)
      right = upR.process(right)
      this.playPCM([left, right], targetRate)
    } else {
      this.playPCM([left, right], sampleRate)
    }
  }

  async playDecodedAudio(audioData): Promise<void> {
    if (!this.workletNode) {
      console.info('worklet not initialized')
      return
    }

    // console.debug('EDInbark: AD', audioData)

    const numChannels = audioData.numberOfChannels
    const numFrames = audioData.numberOfFrames

    const pcmData = [new Float32Array(numFrames), new Float32Array(numFrames)]

    for (let channel = 0; channel < numChannels; channel++) {
      audioData.copyTo(pcmData[channel], { planeIndex: channel })
      if (numChannels === 1) {
        // If mono, duplicate the channel to both L and R
        pcmData[1] = pcmData[0]
      }
    }

    await this.playPCM(pcmData, audioData.sampleRate)
  }

  async playPCM(pcmData: Float32Array[], sampleRate: number): Promise<void> {
    if (!this.workletNode || !this.audioContext) {
      return
    }

    if (sampleRate !== this.audioContext.sampleRate) {
      // console.warn('EDInbark: sample rate mismatch', audioData.sampleRate, this.audioContext.sampleRate)

      pcmData[0] = await resample(pcmData[0], sampleRate, this.audioContext.sampleRate)

      pcmData[1] = await resample(pcmData[1], sampleRate, this.audioContext.sampleRate)
    }

    // console.debug("pcmData", pcmData)

    this.setPlayerState('playing')

    /* oxlint-disable unicorn/require-post-message-target-origin */
    this.workletNode.port.postMessage({
      type: 'audio',
      samples: pcmData,
    })
    /* oxlint-enable unicorn/require-post-message-target-origin */
  }

  async fadeTo(value: number = 1.0, time: number = 1.0): Promise<void> {
    if (!this.decoder || !this.gainFadeNode || !this.audioContext) {
      return
    }

    console.debug('EDInbark: fade in', time)

    const startTime = this.audioContext.currentTime
    const endTime = startTime + time

    this.gainFadeNode.gain.cancelScheduledValues(startTime)
    this.gainFadeNode.gain.setValueAtTime(this.gainFadeNode.gain.value, startTime)
    this.gainFadeNode.gain.linearRampToValueAtTime(value, endTime)

    // Wait until the fade completes using wall clock
    const now = this.audioContext.currentTime
    const remaining = Math.max(0, endTime - now)
    await new Promise<void>((resolve) => {
      setTimeout(resolve, remaining * 1000)
    })
  }

  async fadeIn(time: number = 0.5): Promise<void> {
    return await this.fadeTo(1.0, time)
  }

  async fadeOut(time: number = 0.5): Promise<void> {
    return await this.fadeTo(0.0, time)
  }

  // `scid`: sub-channel of the service component (service list row) to play -
  // a primary or secondary component
  async playService(scid: number): Promise<void> {
    console.debug('EDInbark: play service component', scid)

    // called from a user gesture (or media session action): the context may be
    // suspended (autoplay policy, or iOS after locking the phone)
    this.resumeAudio()

    if (this.decodeAudio && scid === this.selectedService.value?.scid) {
      console.info('EDInbark: already playing service component', scid)
      return
    }

    if (this.decodeAudio) {
      await this.fadeOut(0.1)
    }
    this.selectService(scid)
    this.decodeAudio = true
  }

  resumeAudio(): void {
    if (this.audioContext && this.audioContext.state !== 'running') {
      this.audioContext.resume().catch((e) => console.debug('EDInbark: resume failed', e))
    }
    if (this.outputElement?.srcObject && this.outputElement.paused) {
      this.outputElement.play().catch((e) => console.debug('EDInbark: output play failed', e))
    }
  }

  async stopService(): Promise<void> {
    console.debug('EDInbark: stop service')
    this.decodeAudio = false
    this.setPlayerState('stopped')
    // the worklet plays out its buffer - not an underrun
    /* oxlint-disable unicorn/require-post-message-target-origin */
    this.workletNode?.port.postMessage({ type: 'stop' })
    /* oxlint-enable unicorn/require-post-message-target-origin */
  }

  // reception statistics snapshot (EDI / AF layer and audio subchannels)
  async stats(): Promise<Types.SourceStats | null> {
    if (!this.edi) return null
    try {
      return (await this.edi.stats()) as Types.SourceStats
    } catch (e) {
      console.debug('EDInbark: stats failed', e)
      return null
    }
  }

  async startAnalyser(): Promise<void> {
    if (!this.analyser) {
      console.info('analyser not initialized')
      return
    }

    if (this.analyserReading) {
      console.info('analyser already reading')
      return
    }

    this.analyserReading = true
    this.analyserLoop()
  }

  analyserLoop = () => {
    if (!this.analyser || !this.analyserReading) {
      return
    }

    const { l, r } = this.analyser

    const bufferL = new Float32Array(l.fftSize)
    const bufferR = new Float32Array(r.fftSize)

    l.getFloatTimeDomainData(bufferL)
    r.getFloatTimeDomainData(bufferR)

    const rmsLength = 2048 // You can adjust this value

    const sliceL = bufferL.slice(bufferL.length - rmsLength)
    const sliceR = bufferR.slice(bufferR.length - rmsLength)

    const rmsL = Math.hypot(...sliceL) / Math.sqrt(rmsLength)
    const rmsR = Math.hypot(...sliceR) / Math.sqrt(rmsLength)

    this.level.value = {
      l: rmsL,
      r: rmsR,
    }

    requestAnimationFrame(this.analyserLoop)
  }
}

const ediStore = useEDIStore()

const playerStore = usePlayerStore()

const {
  updateEnsemble,
  updateDL,
  updateSLS,
  selectService,
  setAudioFormat,
  reset: resetStore,
} = ediStore

const { setState: setPlayerState } = playerStore

const { connected, selectedService } = storeToRefs(ediStore)

const { volume: playerVolume } = storeToRefs(playerStore)

const edinbark = new EDInbark({
  updateEnsemble,
  updateDL,
  updateSLS,
  selectService,
  setAudioFormat,
  setPlayerState,
  //
  connected,
  selectedService,
  playerVolume,
})

// lock screen / notification / media key controls
const { services, ensemble } = storeToRefs(ediStore)
const { state: playerState } = storeToRefs(playerStore)

const mediaSession = useMediaSession({
  service: selectedService,
  services,
  state: playerState,
  ensembleLabel: computed(() => ensemble.value?.label),
  play: (scid) => edinbark.playService(scid),
  stop: () => edinbark.stopService(),
  // iOS: the element that plays the actual audio
  mediaElement: edinbark.outputElement,
})

// back in the foreground (e.g. phone unlocked): restart audio if it was stopped
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible' && edinbark.decodeAudio) {
    edinbark.resumeAudio()
  }
})

// UI play / stop go through the media session, so it is started from the user gesture
const playService = (scid: number) => mediaSession.play(scid)
const stopService = () => mediaSession.stop()

/*
const connect = async (conn: { host: string, port: number }) => {
  await edinbark.connect(conn)
}
*/

const connect = edinbark.connect.bind(edinbark)

// const reset = edinbark.reset.bind(edinbark)

const reset = async () => {
  await edinbark.reset()
  await resetStore()
}

const { ediHost, ediPort } = storeToRefs(useEDIStore())

const selectEnsemble = async (conn: { host: string; port: number }) => {
  await edinbark.reset()
  await resetStore()
  ediHost.value = conn.host
  ediPort.value = conn.port
  await connect(conn)
}

// ui states - maybe place somewhere else ;)

// const { system, store } = useColorMode()

// const colorMode = computed(() => store.value === 'auto' ? system.value : store.value)

const serviceTableExpanded = useStorage('edi/ensemble/service-table/expanded', false)
const ensembleDiscoveryExpanded = useStorage('edi/ensemble/ensemble-discovery/expanded', false)

const statisticsExpanded = useStorage('edi/ensemble/statistics/expanded', false)

const toggleServiceTable = () => {
  ensembleDiscoveryExpanded.value = false
  statisticsExpanded.value = false
  serviceTableExpanded.value = !serviceTableExpanded.value
}
const toggleEnsembleDiscovery = () => {
  serviceTableExpanded.value = false
  statisticsExpanded.value = false
  ensembleDiscoveryExpanded.value = !ensembleDiscoveryExpanded.value
}
const toggleStatistics = () => {
  serviceTableExpanded.value = false
  ensembleDiscoveryExpanded.value = false
  statisticsExpanded.value = !statisticsExpanded.value
}
</script>

<template>
  <main>
    <Panel v-if="!browser.isSupported" class="browser-support" variant="warning">
      <BrowserSupport :browser="browser" />
    </Panel>
    <Panel class="header">
      <template #header>
        <Settings />
      </template>
      <Ensemble />
      <div>
        <Connection @connect="connect" @reset="reset" />
      </div>
      <template #sub-navigation>
        <div class="sub-navigation">
          <div @click.prevent="toggleServiceTable()" class="toggle">
            <span class="label">Service Table</span>
            <span v-if="serviceTableExpanded" class="icon icon--close">⌃</span>
            <span v-else class="icon icon--open">⌄</span>
          </div>
          <div @click.prevent="toggleEnsembleDiscovery()" class="toggle">
            <span class="label">Ensemble Discovery</span>
            <span v-if="ensembleDiscoveryExpanded" class="icon icon--close">⌃</span>
            <span v-else class="icon icon--open">⌄</span>
          </div>
          <div @click.prevent="toggleStatistics()" class="toggle">
            <span class="label">Statistics</span>
            <span v-if="statisticsExpanded" class="icon icon--close">⌃</span>
            <span v-else class="icon icon--open">⌄</span>
          </div>
        </div>
      </template>
      <template #sub-content>
        <ServiceTable v-if="serviceTableExpanded" @select="(scid) => playService(scid)" />
        <EnsembleDiscovery v-if="ensembleDiscoveryExpanded" @select="selectEnsemble" />
        <Statistics
          v-if="statisticsExpanded"
          :get-stats="() => edinbark.stats()"
          :playback="edinbark.playbackStats.value"
        />
      </template>
    </Panel>

    <Panel class="service-detail">
      <ServiceDetail :level="edinbark.level.value" />
    </Panel>

    <Panel class="service-list">
      <ServiceList
        @play="(scid) => playService(scid)"
        @select="(scid) => playService(scid)"
        @stop="() => stopService()"
      />
    </Panel>

    <Panel class="footer" variant="transparent">
      <Footer />
    </Panel>
  </main>
</template>

<style lang="scss" scoped>
main {
  width: 100%;
  height: 100vh;
  max-width: calc(1024px + 2rem);
  padding-left: 1rem;
  padding-right: 1rem;
  margin-inline: auto;
  display: flex;
  flex-direction: column;

  > .browser-support {
    margin-top: 20px;
  }

  > .header {
    display: grid;
    grid-template-columns: 1fr 324px;
    gap: 12px;

    margin-top: 20px;
    margin-bottom: 20px;
    padding: 8px;
    padding-bottom: 0;

    .settings {
      margin-top: -8px;
      border-bottom: 1px solid hsl(var(--c-fg));
    }

    .sub-navigation {
      display: flex;
      gap: 8px;
      padding: 0 8px;
      border-top: 1px solid hsl(var(--c-fg));
      justify-content: space-between;
      .toggle {
        display: flex;
        align-items: center;
        gap: 4px;
        height: 24px;
        cursor: pointer;

        > .label {
          font-family: var(--t-family-mono);
          font-size: var(--t-fs-s);
        }

        > .icon {
          font-family: var(--t-family-mono);
          &--open {
            margin-top: -9px;
          }
          &--close {
            margin-top: 5px;
          }
        }
      }
    }
  }

  .service-detail {
    margin-bottom: 20px;
    padding: 8px;
  }

  .service-list {
    flex-grow: 1;
    overflow-y: auto;
    margin-bottom: 16px;

    /* scrollbar */
    &::-webkit-scrollbar {
      width: 4px;
      background: hsl(var(--c-fg) / 0.5);
    }

    &::-webkit-scrollbar-thumb {
      background: hsl(var(--c-fg));
      border-radius: 0;
    }
  }

  > .footer {
    margin-bottom: 0.5rem;
  }
}

button {
  margin: 5px;
  padding: 8px 12px;
  cursor: pointer;
}
</style>
