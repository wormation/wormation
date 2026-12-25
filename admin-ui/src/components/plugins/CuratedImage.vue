<script setup lang="ts">
import { ImageOff } from '@lucide/vue'
import { onMounted, onUnmounted, ref, watch } from 'vue'
import type { CuratedImages } from '@/composables/useCuratedPlugins'

const props = defineProps<{ images: CuratedImages; package: string; sha256: string; alt: string }>()
const root = ref<HTMLElement>()
const url = ref('')
const failed = ref(false)
const visible = ref(false)
let observer: IntersectionObserver | undefined
let request = 0

async function load() {
  const current = ++request
  url.value = ''
  failed.value = false
  try {
    const result = await props.images.load(props.package, props.sha256)
    if (current === request) url.value = result
  } catch {
    if (current === request) failed.value = true
  }
}
watch([visible, () => props.sha256], () => {
  if (visible.value) void load()
})
onMounted(() => {
  if (typeof IntersectionObserver === 'undefined' || !root.value) {
    visible.value = true
    return
  }
  observer = new IntersectionObserver(entries => {
    if (!entries.some(entry => entry.isIntersecting)) return
    visible.value = true
    observer?.disconnect()
  }, { rootMargin: '200px' })
  observer.observe(root.value)
})
onUnmounted(() => {
  request++
  observer?.disconnect()
})
</script>

<template>
  <div
    ref="root"
    class="relative overflow-hidden bg-muted"
  >
    <img
      v-if="url"
      :src="url"
      :alt="alt"
      class="size-full object-contain"
      @error="failed = true; url = ''"
    >
    <div
      v-else-if="failed"
      class="grid size-full place-content-center justify-items-center gap-1 p-2 text-center text-xs text-muted-foreground"
    >
      <ImageOff
        class="size-5"
        aria-hidden="true"
      />
      Screenshot unavailable
    </div>
    <div
      v-else
      class="size-full bg-muted-foreground/10 motion-safe:animate-pulse"
    />
  </div>
</template>
