# EDInbark Web-UI

## Running

### Run UI

```shell
bun install
bun dev # HTTP and HTTPS: 80 and 443 if allowed, otherwise 3001 and 3443
```

The ports are chosen on start (and printed as `[ports] ...`):

- **80 / 443** if they can be bound: on Linux when `net.ipv4.ip_unprivileged_port_start`
  is 80 or lower (see below) or when running as root, and always on Windows / macOS
- **3001 / 3443** otherwise

Set `HTTP_PORT` / `HTTPS_PORT` to use specific ports, e.g.
`HTTP_PORT=8080 HTTPS_PORT=8443 bun dev`.

The dev server fails to start if a port is already in use (instead of moving to
the next free one), so a leftover instance is noticed right away.

#### Ports below 1024 (Linux)

Ports 80 and 443 are privileged on Linux, so by default the dev server uses 3001 and
3443. To use 80 and 443 as a normal user, either:

- allow unprivileged users to bind from port 80 upwards (system-wide):

  ```shell
  sudo sysctl -w net.ipv4.ip_unprivileged_port_start=80
  # persist across reboots
  echo 'net.ipv4.ip_unprivileged_port_start=80' | sudo tee /etc/sysctl.d/50-unprivileged-ports.conf
  ```

- or give the JavaScript runtime that runs Vite the capability to bind them (has to be
  repeated after updating it). This is not detected automatically, so set the ports
  explicitly as well:

  ```shell
  sudo setcap 'cap_net_bind_service=+ep' "$(readlink -f "$(which node)")"
  HTTP_PORT=80 HTTPS_PORT=443 bun dev
  ```

#### HTTPS

The dev server also serves the UI over HTTPS (port 443 or 3443, see above). Mobile browsers need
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
open -na 'Google Chrome' --args --user-data-dir="${PWD}/tmp/chrome-profile" 'http://localhost/'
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
