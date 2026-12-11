import { readFileSync } from 'node:fs'
import { URL, fileURLToPath } from 'node:url'

import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import vueJsx from '@vitejs/plugin-vue-jsx'
import wasm from "vite-plugin-wasm"
import httpsMirror from './vite.config.https'
import logoStore from './vite.config.logo'
// import vueDevTools from 'vite-plugin-vue-devtools'

// Default ports: 80 / 443 when they can be bound, otherwise 3001 / 3443.
//
// On Linux, ports below `net.ipv4.ip_unprivileged_port_start` (default 1024) need
// root. 80 / 443 are used if that was lowered to 80 or less, e.g. with
// `sudo sysctl -w net.ipv4.ip_unprivileged_port_start=80`, or when running as
// root. Other systems (Windows, macOS) do not restrict these ports.
// HTTP_PORT / HTTPS_PORT override the defaults.
const privilegedPortsAllowed = (): { allowed: boolean; reason: string } => {
  if (process.platform !== 'linux') {
    return { allowed: true, reason: `${process.platform}: no port restriction` }
  }
  if (process.getuid?.() === 0) {
    return { allowed: true, reason: 'running as root' }
  }
  try {
    const start = Number(
      readFileSync('/proc/sys/net/ipv4/ip_unprivileged_port_start', 'utf8').trim(),
    )
    return {
      allowed: start <= 80,
      reason: `net.ipv4.ip_unprivileged_port_start = ${start}`,
    }
  } catch {
    return { allowed: false, reason: 'net.ipv4.ip_unprivileged_port_start not readable' }
  }
}

const portCheck = privilegedPortsAllowed()
const httpPort = Number(process.env.HTTP_PORT ?? (portCheck.allowed ? 80 : 3001))
const httpsPort = Number(process.env.HTTPS_PORT ?? (portCheck.allowed ? 443 : 3443))

console.info(
  `[ports] HTTP ${httpPort}, HTTPS ${httpsPort || 'off'}` +
    (process.env.HTTP_PORT || process.env.HTTPS_PORT ? ' (from environment)' : '') +
    ` - ${portCheck.reason}`,
)

// https://vite.dev/config/
export default defineConfig({
  plugins: [
    vue(),
    vueJsx(),
    wasm(),
    // dev server: HTTPS (self-signed) in addition to HTTP
    httpsMirror({ port: httpsPort }),
    // custom header logo, shared by all clients (/logo)
    logoStore(),
    // vueDevTools(),
  ],
  assetsInclude: ['**/*.wasm'],
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url))
    },
  },
  build: {
    target: 'esnext',
  },
  server: {
    // see the port defaults above.
    // strictPort: fail if the port is taken, instead of silently using the next one
    port: httpPort,
    strictPort: true,
    // dev proxy
    proxy: {
      '/ws': {
        target: 'http://localhost:9000',
        ws: true,
        changeOrigin: true,
      },
      '/ensembles': {
        target: 'http://localhost:9001',
        changeOrigin: true,
      },
      // stream server (server-side decoding, for iOS / CarPlay clients)
      '/api': {
        target: 'http://localhost:9002',
        changeOrigin: true,
      },
    },
  },
})
