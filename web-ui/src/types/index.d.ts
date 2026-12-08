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
  // P/S flag of FIG 0/2
  primary: boolean
  // SCIdS (FIG 0/8): component within the service, 0 = primary
  scids?: number
  // service component label (FIG 1/4) - secondary components only
  label?: string
  short_label?: string
}

// only set if the service has secondary components: a single component
// service carries no marker
export type ComponentRole = 'primary' | 'secondary'

export interface Service {
  sid: number
  // service list row: sub-channel of the component - identifies the row
  scid?: number
  // the service label - for a secondary component its component label
  label?: string
  short_label?: string
  // label of the service (station) the component belongs to
  serviceLabel?: string
  role?: ComponentRole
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

// reception statistics (wasm `EDI.stats()`), counters since the last reset
export interface EdiStats {
  rx_bytes: number
  rx_frames: number
  // AF frames that could not be decoded / with CRC mismatch / missing (sequence gaps)
  af_errors: number
  af_crc_errors: number
  af_seq_gaps: number
  // FIBs received / discarded due to CRC mismatch
  fib_count: number
  fib_crc_errors: number
}

export interface SubchannelStats {
  scid: number
  codec?: AudioCodec
  in_sync: boolean
  // DAB+ AUs / MP2 frames passed on
  frames: number
  // DAB+: AUs discarded (CRC, invalid position)
  frame_errors: number
  // DAB+: superframes failing the Fire code check
  superframe_errors: number
  sync_losses: number
  // MP2: bytes skipped while re-syncing
  skipped_bytes: number
}

export interface SourceStats {
  edi: EdiStats
  subchannels: SubchannelStats[]
}

// browser side playback of the selected service
export interface PlaybackStats {
  decodeErrors: number
  underruns: number
  dropped: number
  bufferedMs: number
}
