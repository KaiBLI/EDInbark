# EDInburgh Web-UI

## Running

### Run UI

```shell
bun install
bun dev # listens on 3001 (HTTP) and 3443 (HTTPS)
```

#### HTTPS

The dev server also serves the UI over HTTPS on port `3443`. Mobile browsers need
HTTPS for some features, such as lock-screen media controls. It uses a self-signed
certificate that is generated with `openssl` on first start in `.certs/` (gitignored),
covering `localhost`, the host name and all of the host's IP addresses.

- Set `HTTPS_PORT` to change the port, or `HTTPS_PORT=0` to disable HTTPS.
- Delete `.certs/` to generate a new certificate. This happens automatically when the
  host's IP addresses change.
- Browsers will warn about the certificate. Accept it once per device, or install
  `.certs/cert.pem` as a trusted certificate on the device.

```shell
# chrome wit separate profile (likely macOS only...)
open -na 'Google Chrome' --args --user-data-dir="${PWD}/tmp/chrome-profile" 'http://localhost:3001'
```

### Frame Forwarder

We can not connect to raw TCP streams from the browser (security reasons), so we need to run a AF frame forwarder that will listen on a TCP port and send the frames to the browser via WebSocket.

```shell
# assuming repository root:
cd frame-forwarder
cargo run
```

### Ensemble Directory (optional)

Provide discovered ensembles to the UI by running the directory service:

```shell
# assuming repository root:
cd ensemble-directory
cargo run -- --scan edi-uk.digris.net:8851-8860 --scan edi-fr.digris.net:8851-8860
```

## WASM Integration

```mermaid
graph TD
  EDI["EDI TCP Source"]
  subgraph ffwd["Frame Forwarder"]
    direction TB
    FE["AF Extractor"] 
  end
  subgraph browser["Browser"]
    direction TB
    JS[JavaScript]
    WASM["WASM"] 
    AD["Audio Decoder"] 
    AW["Audio Worklet"]
    ID["Image Decoder"] 
  end
  EDI  -- EDI        --> FE
  FE   -- AF         --> JS
  WASM -- AU / X-PAD --> JS
  JS   -- AF         --> WASM
  JS   -- AU         --> AD
  AD   -- PCM        --> AW
  JS   -- X-PAD MOT  --> ID
```

## Screens

![Web UI - Main](../docs/screens/web-ui.png)
