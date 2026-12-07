# Stream Server

Decodes DAB+ and DAB (MP2) services on the server and serves them as plain
AAC streams, with Dynamic Label (DL) and slideshow (SLS) metadata, over HTTP.

Clients need no DAB knowledge and no decoders: any player that plays an
HTTP AAC stream works (`AVPlayer`, Safari, VLC, ...). This is the API for
the iOS / CarPlay client, which lives in its own repository. The client only
talks to this API, so it is not a derivative of this (GPL) code base.

- One EDI connection per `host:port`, shared by all clients. Connected on first
  request, closed after `--idle-timeout` seconds without clients.
- One decoder + encoder per service, shared by all listeners, running only while
  someone listens.
- Audio is re-encoded: levels and error counters (`stats`) come from the
  original broadcast, not the AAC stream.

## Requirements

- `ffmpeg` (with its native `aac` encoder, included in every build), or pass
  its path with `--ffmpeg`.

## Usage

```shell
cargo run -- --help

cargo run -- --allow 10.3.75.10 --allow edi-ch.digris.net
```

| Option | Default | |
|---|---|---|
| `--host` | `127.0.0.1` | listening address |
| `--port` | `9002` | listening port |
| `--allow <host>` | *(any)* | EDI hosts clients may use, repeatable. **Set this before exposing the server**: without it, clients can make the server connect to any host. |
| `--ffmpeg` | `ffmpeg` | ffmpeg binary |
| `--bitrate` | `128` | AAC bitrate, kbit/s |
| `--idle-timeout` | `30` | seconds an EDI source stays connected without clients |

The web UI's dev server proxies `/api` to port 9002, so the API is also
reachable on the web UI's HTTP / HTTPS ports.

## API (v1)

`{host}` / `{port}`: the EDI source, as listed by the ensemble directory
(`/ensembles`). `{sid}`: service ID, decimal (`19919`) or hex (`0x4DCF`).

Errors are JSON: `{"error": "..."}`, with status 400 (bad parameter), 403
(host not allowed), 404 (service / image not found), 504 (no ensemble received
in time).

### `GET /api/v1/health`

`ok`

### `GET /api/v1/sources/{host}/{port}/ensemble`

The ensemble: label, services, subchannels, audio formats. Same structure as
the ensemble directory's `ensemble`. Waits up to 10s for a newly connected
source.

### `GET /api/v1/sources/{host}/{port}/services/{sid}/stream.aac`

Live audio: `audio/aac` (AAC-LC, ADTS, 48 kHz stereo), endless. Starts on a
frame boundary. Latency is roughly 1–3s, mostly client buffering.

```shell
ffplay http://127.0.0.1:9002/api/v1/sources/edi-ch.digris.net/8855/services/0x4DCF/stream.aac
```

### `GET /api/v1/sources/{host}/{port}/services/{sid}/sls`

The latest slideshow image of the service (`image/jpeg` or `image/png`),
`ETag` is its MD5. 404 until one was received.

### `GET /api/v1/sources/{host}/{port}/services/{sid}/events`

Server-sent events (`text/event-stream`). On connect the current state is
sent, then updates. Every `data` is JSON:

| event | data | |
|---|---|---|
| `status` | `{"state": "connecting" \| "connected" \| "disconnected", "reason"?: "..."}` | EDI connection |
| `ensemble` | ensemble, as above | on changes |
| `dl` | `{"scid": 3, "label": "Artist - Title", "dl_plus": [{"kind": "ITEM_TITLE", "value": "Title"}, ...]}` | on changes |
| `sls` | `{"scid": 3, "mimetype": "image/jpeg", "md5": "…", "len": 12345}` | new image: fetch `.../sls` |
| `stats` | `{"edi": {...}, "subchannels": [...]}` | every second |

`scid` is the subchannel ID. `dl` / `sls` are for the requested service only.

```shell
curl -N http://127.0.0.1:9002/api/v1/sources/edi-ch.digris.net/8855/services/0x4DCF/events
```

### `GET /api/v1/sources/{host}/{port}/events`

Like the service events, with `dl` / `sls` of all services.

## Not yet done

- HLS (more robust on mobile networks, for CarPlay), next to the ADTS stream.
- DL as in-stream metadata (HLS ID3 / ICY), for third-party radio apps.
- Audio level meters from the original decode, in `stats`.
- A short backlog for new listeners, so playback starts faster.
- Authentication, for exposure beyond a VPN.
