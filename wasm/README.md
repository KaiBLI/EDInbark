# EDInburgh WASM Module

WASM build of the shared [EDI library](../shared).

Used by the [Web UI](../web-ui/) to process EDI in the browser.

## Build UI

```shell
# build dependencies / tooling
cargo install wasm-pack
rustup target add wasm32-unknown-unknown
```

```shell
make build
```

## Usage

See [Web UI](../web-ui/src/App.vue) for an implementation example.

```javascript
import { EDI } from '<path-to>/pkg'

const edi = new EDI()

// feeding frames
const ws = new WebSocket('<frame-forwarder-url>')

ws.binaryType = 'arraybuffer'

ws.addEventListener('message', (e) => {
    edi.feed(new Uint8Array(e.data))
})

// event listeners
edi.addEventListener('ensemble_updated', async (e) => {
    console.debug('ensemble_updated', e.detail)
})

edi.addEventListener('mot_image', async (e) => {
    console.debug('mot_image', e.detail)
})

edi.addEventListener('dl_object', async (e) => {
    console.debug('dl_object', e.detail)
})

// DAB+ AUs or DAB MP2 frames - see `e.detail.audio_format.kind` ('aac' | 'mp2')
edi.addEventListener('audio_segment', async (e) => {
    console.debug('audio_segment', e.detail)
})

// MP2 frames can be decoded with the bundled decoder (interleaved f32 samples)
const mp2 = new Mp2Decoder()
const samples = mp2.decode(frame) // + mp2.samplerate, mp2.channels

// reception statistics (cumulative since the last reset) - poll as needed
const { edi: ediStats, subchannels } = await edi.stats()
// ediStats: rx_frames, rx_bytes, af_errors, af_crc_errors, af_seq_gaps, fib_count, fib_crc_errors
// subchannels: [{ scid, codec, in_sync, frames, frame_errors, superframe_errors, sync_losses, skipped_bytes }]
```
