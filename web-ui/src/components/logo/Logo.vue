<script setup lang="ts">
import { ref } from 'vue'
import { useStorage } from '@vueuse/core'

// custom logo, stored as a data URL in localStorage (empty = placeholder)
const logo = useStorage<string>('ui/logo', '')

const fileInput = ref<HTMLInputElement | null>(null)
const error = ref<string | null>(null)

// raster images are scaled down so they fit comfortably in localStorage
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

const toLogoDataURL = async (file: File): Promise<string> => {
  const dataURL = await readAsDataURL(file)

  // vector images scale anyway: keep them as they are
  if (file.type === 'image/svg+xml') {
    return dataURL
  }

  const img = await loadImage(dataURL)
  const scale = Math.min(1, MAX_WIDTH / img.naturalWidth, MAX_HEIGHT / img.naturalHeight)
  const canvas = document.createElement('canvas')
  canvas.width = Math.max(1, Math.round(img.naturalWidth * scale))
  canvas.height = Math.max(1, Math.round(img.naturalHeight * scale))
  canvas.getContext('2d')?.drawImage(img, 0, 0, canvas.width, canvas.height)
  return canvas.toDataURL('image/png')
}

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
    logo.value = await toLogoDataURL(file)
  } catch (e) {
    console.error('logo upload failed', e)
    error.value = 'Could not use this image'
  }
}

// right-click restores the placeholder
const resetLogo = () => {
  if (logo.value && confirm('Restore the default logo?')) {
    logo.value = ''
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
    <img v-if="logo" :src="logo" alt="Logo" />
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
