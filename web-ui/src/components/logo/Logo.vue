<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'

// custom logo, stored on the server (see vite.config.logo.ts) and shared by all clients
const LOGO_URL = '/logo'

// before the logo was stored on the server, it was kept in localStorage
const LEGACY_STORAGE_KEY = 'ui/logo'

const hasLogo = ref(false)
// changed after an upload, so the browser fetches the new image
const version = ref(Date.now())
const logoSrc = computed(() => `${LOGO_URL}?v=${version.value}`)

const fileInput = ref<HTMLInputElement | null>(null)
const error = ref<string | null>(null)

// raster images are scaled down: the header shows them at most 240 x 32 px
const MAX_WIDTH = 640
const MAX_HEIGHT = 160

const readAsDataURL = (file: File): Promise<string> =>
  new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(reader.result as string)
    reader.onerror = () => reject(reader.error)
    reader.readAsDataURL(file)
  })

const loadImage = (src: string): Promise<HTMLImageElement> =>
  new Promise((resolve, reject) => {
    const img = new Image()
    img.onload = () => resolve(img)
    img.onerror = () => reject(new Error('could not read image'))
    img.src = src
  })

const toLogoBlob = async (file: File): Promise<Blob> => {
  // vector images scale anyway: keep them as they are
  if (file.type === 'image/svg+xml') {
    return file
  }

  const img = await loadImage(await readAsDataURL(file))
  const scale = Math.min(1, MAX_WIDTH / img.naturalWidth, MAX_HEIGHT / img.naturalHeight)
  const canvas = document.createElement('canvas')
  canvas.width = Math.max(1, Math.round(img.naturalWidth * scale))
  canvas.height = Math.max(1, Math.round(img.naturalHeight * scale))
  canvas.getContext('2d')?.drawImage(img, 0, 0, canvas.width, canvas.height)
  return new Promise((resolve, reject) =>
    canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error('could not encode image'))), 'image/png'),
  )
}

const uploadLogo = async (blob: Blob) => {
  const res = await fetch(LOGO_URL, {
    method: 'PUT',
    headers: { 'Content-Type': blob.type },
    body: blob,
  })
  if (!res.ok) {
    throw new Error(`server answered ${res.status}: ${await res.text()}`)
  }
  version.value = Date.now()
  hasLogo.value = true
}

// move a logo saved by an older version (in this browser only) to the server, once
const migrateLegacyLogo = async () => {
  const dataURL = localStorage.getItem(LEGACY_STORAGE_KEY)
  if (!dataURL) return
  try {
    const blob = await (await fetch(dataURL)).blob()
    await uploadLogo(blob)
    localStorage.removeItem(LEGACY_STORAGE_KEY)
  } catch (e) {
    console.warn('could not move the saved logo to the server', e)
  }
}

onMounted(async () => {
  try {
    const res = await fetch(LOGO_URL, { method: 'HEAD', cache: 'no-store' })
    hasLogo.value = res.ok
    if (res.ok) {
      // the server's logo wins over one left in this browser
      localStorage.removeItem(LEGACY_STORAGE_KEY)
    } else if (res.status === 404) {
      await migrateLegacyLogo()
    }
  } catch (e) {
    console.warn('could not load the logo', e)
  }
})

const pickFile = () => {
  fileInput.value?.click()
}

const onFileChange = async (event: Event) => {
  const input = event.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = '' // allow picking the same file again
  if (!file) return

  error.value = null
  try {
    await uploadLogo(await toLogoBlob(file))
  } catch (e) {
    console.error('logo upload failed', e)
    error.value = 'Could not save this image'
  }
}

// right-click restores the placeholder (for every client)
const resetLogo = async () => {
  if (!hasLogo.value || !confirm('Restore the default logo for everyone?')) return
  error.value = null
  try {
    const res = await fetch(LOGO_URL, { method: 'DELETE' })
    if (!res.ok) throw new Error(`server answered ${res.status}`)
    hasLogo.value = false
  } catch (e) {
    console.error('logo reset failed', e)
    error.value = 'Could not restore the default logo'
  }
}
</script>

<template>
  <div
    class="logo"
    role="button"
    tabindex="0"
    :title="error ?? 'Click to change the logo (right-click to restore the default)'"
    @click="pickFile"
    @keydown.enter.prevent="pickFile"
    @keydown.space.prevent="pickFile"
    @contextmenu.prevent="resetLogo"
  >
    <img v-if="hasLogo" :src="logoSrc" alt="Logo" @error="hasLogo = false" />
    <svg
      v-else
      class="placeholder"
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 120 32"
      aria-label="Logo placeholder"
    >
      <rect x="1" y="1" width="118" height="30" rx="3" fill="none" stroke-dasharray="4 3" />
      <g transform="translate(10 7)">
        <rect x="0" y="0" width="22" height="18" rx="2" fill="none" />
        <circle cx="7" cy="6" r="2" class="fill" />
        <path d="M2 16 L9 9 L13 13 L16 10 L20 16 Z" class="fill" />
      </g>
      <text x="40" y="21" class="fill">YOUR LOGO</text>
    </svg>
    <input
      ref="fileInput"
      type="file"
      accept="image/*"
      class="file-input"
      @change="onFileChange"
      @click.stop
    />
  </div>
</template>

<style lang="scss" scoped>
.logo {
  display: flex;
  align-items: center;
  justify-content: center;
  height: 40px;
  padding: 4px;
  cursor: pointer;
  border-radius: var(--b-r-s);

  &:hover,
  &:focus-visible {
    outline: 1px dashed hsl(var(--c-fg) / 0.5);
  }

  > img {
    max-height: 100%;
    max-width: 240px;
    object-fit: contain;
  }

  > .placeholder {
    height: 100%;
    stroke: hsl(var(--c-fg) / 0.6);
    stroke-width: 1.5;

    .fill {
      fill: hsl(var(--c-fg) / 0.6);
      stroke: none;
    }

    text {
      font-family: var(--t-family-mono);
      font-size: 11px;
      letter-spacing: 1px;
    }
  }

  > .file-input {
    display: none;
  }
}
</style>
