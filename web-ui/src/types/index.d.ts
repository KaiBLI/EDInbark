export interface Ensemble {
  eid: number
  label?: string
  short_label?: string
  services: Service[]
  subchannels: Subchannel[]
}

export interface Subchannel {
  id: number
  start: number
  size: number
  bitrate: number
  pl: string
}

export interface ServiceComponent {
  scid: number
  subchannel_id?: number
  language?: string
  user_apps?: string[] // or Types.UserApplication if enum-based
  audio_codec?: AudioCodec // signalled in FIG 0/2 (ASCTy)
}

export interface Service {
  sid: number
  label?: string
  short_label?: string
  subchannel?: Subchannel
  components: ServiceComponent[]
  audioFormat?: AudioFormat
  audioCodec?: AudioCodec
  isPlaying: boolean
  dl?: DL
  sls?: SLS
}

interface DlPlusTag {
  kind: string
  value: string
}

export interface DL {
  scid: number
  label?: string
  dl_plus?: DlPlusTag[]
}

export interface SLS {
  scid: number
  mimetype?: string
  data?: Byte[]
  md5?: string
  len?: number
  url?: string
  width?: number
  height?: number
  // restored from the SLS cache, not (yet) received in this session
  cached?: boolean
}

// DAB+ AUs (kind 'aac') or DAB MPEG Audio Layer II frames (kind 'mp2')
export interface AudioSegment {
  scid: number
  audio_format?: AudioFormat
  frames: ArrayBuffer[]
}

/** @deprecated use AudioSegment */
export type AACSegment = AudioSegment

export type AudioCodec = 'aac' | 'mp2'

export interface AudioFormat {
  kind: AudioCodec
  sbr: boolean
  ps: boolean
  codec: string
  au_count: number
  samplerate: number
  bitrate: number
  channels: number
  asc: ArrayBuffer | Uint8Array
}

//
export interface Level {
  l: number
  r: number
}

//
export type PlayerState = 'stopped' | 'playing' | 'paused'

//
export interface Browser {
  isSupported: boolean
  os: string
  platform: string
  name: string
  version: string
  missing: Array<string>
}
