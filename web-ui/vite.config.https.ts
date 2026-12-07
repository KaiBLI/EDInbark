// Dev server HTTPS mirror.
//
// Vite serves either HTTP or HTTPS. This plugin keeps the normal HTTP dev server
// and additionally listens on an HTTPS port, terminating TLS with a self-signed
// certificate and passing the raw connection through to the HTTP server. So the
// app, the /ws + /ensembles proxies, and HMR work on both.
//
// - port: passed in by vite.config.ts (443 or 3443, or HTTPS_PORT). `0` disables HTTPS
// - certificate: `.certs/` (generated with openssl on first start, and again when
//   the host's addresses change). delete the folder to force a new one.

import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import tls from 'node:tls'
import type { Plugin } from 'vite'

interface Options {
  port?: number
  certDir?: string
}

function subjectAltNames(): string[] {
  const names = new Set(['DNS:localhost', 'IP:127.0.0.1', 'IP:::1', `DNS:${os.hostname()}`])
  for (const addrs of Object.values(os.networkInterfaces())) {
    for (const a of addrs ?? []) {
      if (!a.internal) names.add(`IP:${a.address.split('%')[0]}`)
    }
  }
  return [...names].sort()
}

function loadOrCreateCert(dir: string): { key: Buffer; cert: Buffer } | null {
  const keyFile = path.join(dir, 'key.pem')
  const certFile = path.join(dir, 'cert.pem')
  const sanFile = path.join(dir, 'san.txt')
  const san = subjectAltNames().join(',')

  const current =
    existsSync(keyFile) &&
    existsSync(certFile) &&
    existsSync(sanFile) &&
    readFileSync(sanFile, 'utf8') === san

  if (!current) {
    mkdirSync(dir, { recursive: true })
    try {
      // 825 days: maximum accepted by iOS / macOS for TLS server certificates
      execFileSync(
        'openssl',
        [
          'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-sha256',
          '-days', '825',
          '-keyout', keyFile,
          '-out', certFile,
          '-subj', '/CN=EDInbark (dev)',
          '-addext', `subjectAltName=${san}`,
          '-addext', 'extendedKeyUsage=serverAuth',
        ],
        { stdio: 'ignore' },
      )
      writeFileSync(sanFile, san)
    } catch (e) {
      console.warn(`[https] could not create a certificate with openssl: ${e}`)
      return null
    }
  }

  return { key: readFileSync(keyFile), cert: readFileSync(certFile) }
}

export default function httpsMirror(options: Options = {}): Plugin {
  return {
    name: 'edinbark-https-mirror',
    apply: 'serve',
    configureServer(server) {
      const port = options.port ?? Number(process.env.HTTPS_PORT ?? 443)
      const httpServer = server.httpServer
      if (!port || !httpServer) return

      httpServer.once('listening', () => {
        const addr = httpServer.address()
        if (!addr || typeof addr === 'string') return

        const certs = loadOrCreateCert(options.certDir ?? path.resolve(server.config.root, '.certs'))
        if (!certs) return

        // where to reach the HTTP server
        const upstreamHost =
          addr.address === '0.0.0.0' ? '127.0.0.1' : addr.address === '::' ? '::1' : addr.address

        const tlsServer = tls.createServer({ ...certs, ALPNProtocols: ['http/1.1'] }, (client) => {
          const upstream = net.connect(addr.port, upstreamHost)
          const close = () => {
            client.destroy()
            upstream.destroy()
          }
          client.on('error', close)
          upstream.on('error', close)
          client.pipe(upstream).pipe(client)
        })

        tlsServer.on('error', (e) => server.config.logger.warn(`[https] ${e.message}`))

        // same interfaces as the HTTP server (all with --host, otherwise local only)
        const host = server.config.server.host
        const listenHost =
          host === true || host === '0.0.0.0' || host === '::'
            ? undefined
            : typeof host === 'string'
              ? host
              : 'localhost'

        tlsServer.listen(port, listenHost, () => {
          const shown = listenHost ?? '<this-host>'
          server.config.logger.info(`  ➜  HTTPS:   https://${shown}:${port}/ (self-signed)`)
        })

        httpServer.once('close', () => tlsServer.close())
      })
    },
  }
}
