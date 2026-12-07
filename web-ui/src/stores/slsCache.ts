// Slideshow (SLS) cache: keeps the last image of each service in IndexedDB, so it
// can be shown immediately when the ensemble is opened again - instead of waiting
// for the next image in the MOT carousel.
//
// Keyed by ensemble + service id: SIds are only unique within a country (and the
// UI connects to ensembles from several), and the subchannel (scid) of a service
// can change on reconfiguration.

import { createStore, get, set, entries, delMany } from 'idb-keyval'

export interface CachedSLS {
  eid: number
  sid: number
  mimetype: string
  md5?: string
  len?: number
  width?: number
  height?: number
  blob: Blob
  // last time the image was received, ms since epoch
  ts: number
}

// entries not refreshed within this time are removed
const MAX_AGE_MS = 30 * 24 * 60 * 60 * 1000

const store = createStore('edinbark-sls', 'images')

// cache database from before the rename (EDInburgh): remove it
try {
  indexedDB.deleteDatabase('edinburgh-sls')
} catch {
  // IndexedDB not available
}

const keyFor = (eid: number, sid: number) => `${eid}:${sid}`

export async function loadSLS(eid: number, sid: number): Promise<CachedSLS | undefined> {
  try {
    return await get<CachedSLS>(keyFor(eid, sid), store)
  } catch (e) {
    console.debug('SLS cache: load failed', e)
    return undefined
  }
}

export async function saveSLS(entry: CachedSLS): Promise<void> {
  try {
    await set(keyFor(entry.eid, entry.sid), entry, store)
  } catch (e) {
    console.debug('SLS cache: save failed', e)
  }
}

export async function pruneSLS(maxAge: number = MAX_AGE_MS): Promise<void> {
  try {
    const now = Date.now()
    const expired = (await entries<string, CachedSLS>(store))
      .filter(([, v]) => !v?.ts || now - v.ts > maxAge)
      .map(([k]) => k)
    if (expired.length) {
      await delMany(expired, store)
      console.debug(`SLS cache: removed ${expired.length} expired images`)
    }
  } catch (e) {
    console.debug('SLS cache: prune failed', e)
  }
}
