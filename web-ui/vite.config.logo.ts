// Custom header logo, stored on the server.
//
// Adds a `/logo` endpoint to the dev (and preview) server, so every client shows
// the same logo:
//
// - GET / HEAD /logo: the stored image, or 404 when none was uploaded
// - PUT /logo:        store the request body (an image, see ALLOWED_TYPES)
// - DELETE /logo:     remove it, so clients show the placeholder again
//
// The image is kept in `.data/` (gitignored) next to this file. There is no
// authentication: anyone who can open the UI can change the logo.

import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import type { IncomingMessage, ServerResponse } from 'node:http'
import path from 'node:path'
import type { Connect, Plugin } from 'vite'

const ROUTE = '/logo'
const MAX_BYTES = 2 * 1024 * 1024

const ALLOWED_TYPES = new Set([
  'image/png',
  'image/jpeg',
  'image/gif',
  'image/webp',
  'image/svg+xml',
])

interface Options {
  dataDir?: string
}

const readBody = (req: IncomingMessage, limit: number): Promise<Buffer> =>
  new Promise((resolve, reject) => {
    const chunks: Buffer[] = []
    let size = 0
    req.on('data', (chunk: Buffer) => {
      size += chunk.length
      if (size > limit) {
        reject(new Error('too large'))
        req.destroy()
        return
      }
      chunks.push(chunk)
    })
    req.on('end', () => resolve(Buffer.concat(chunks)))
    req.on('error', reject)
  })

const send = (res: ServerResponse, status: number, text = '') => {
  res.statusCode = status
  res.setHeader('Content-Type', 'text/plain; charset=utf-8')
  res.setHeader('Cache-Control', 'no-store')
  res.end(text)
}

function logoMiddleware(dataDir: string): Connect.NextHandleFunction {
  const imageFile = path.join(dataDir, 'logo')
  const typeFile = path.join(dataDir, 'logo.type')

  // write to a temporary file first, so a failed write never leaves half an image
  const writeAtomic = (file: string, data: Buffer | string) => {
    const tmp = `${file}.tmp`
    writeFileSync(tmp, data)
    renameSync(tmp, file)
  }

  return async (req, res, next) => {
    const url = new URL(req.url ?? '/', 'http://localhost')
    if (url.pathname !== ROUTE) return next()

    try {
      switch (req.method) {
        case 'GET':
        case 'HEAD': {
          if (!existsSync(imageFile) || !existsSync(typeFile)) return send(res, 404, 'no logo')
          const image = readFileSync(imageFile)
          res.statusCode = 200
          res.setHeader('Content-Type', readFileSync(typeFile, 'utf8'))
          res.setHeader('Content-Length', image.length)
          // clients add ?v=... after an upload, but still check for changes made elsewhere
          res.setHeader('Cache-Control', 'no-cache')
          // an uploaded SVG can contain scripts: never run them when /logo is opened directly
          res.setHeader('Content-Security-Policy', "default-src 'none'; style-src 'unsafe-inline'; sandbox")
          res.setHeader('X-Content-Type-Options', 'nosniff')
          res.end(req.method === 'HEAD' ? undefined : image)
          return
        }

        case 'PUT': {
          const type = (req.headers['content-type'] ?? '').split(';')[0].trim().toLowerCase()
          if (!ALLOWED_TYPES.has(type)) return send(res, 415, `unsupported type: ${type || 'none'}`)

          let body: Buffer
          try {
            body = await readBody(req, MAX_BYTES)
          } catch {
            return send(res, 413, `logo must be at most ${MAX_BYTES / 1024 / 1024} MB`)
          }
          if (body.length === 0) return send(res, 400, 'empty body')

          mkdirSync(dataDir, { recursive: true })
          writeAtomic(imageFile, body)
          writeAtomic(typeFile, type)
          return send(res, 204)
        }

        case 'DELETE':
          rmSync(imageFile, { force: true })
          rmSync(typeFile, { force: true })
          return send(res, 204)

        default:
          res.setHeader('Allow', 'GET, HEAD, PUT, DELETE')
          return send(res, 405, 'method not allowed')
      }
    } catch (e) {
      console.error('[logo]', e)
      return send(res, 500, 'could not store the logo')
    }
  }
}

export default function logoStore(options: Options = {}): Plugin {
  let dataDir = ''
  return {
    name: 'edinbark-logo-store',
    configResolved(config) {
      dataDir = options.dataDir ?? path.resolve(config.root, '.data')
    },
    configureServer(server) {
      server.middlewares.use(logoMiddleware(dataDir))
    },
    configurePreviewServer(server) {
      server.middlewares.use(logoMiddleware(dataDir))
    },
  }
}
