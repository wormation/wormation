<script setup lang="ts">
import { ChevronLeft, ChevronRight, Maximize2 } from '@lucide/vue'
import { computed, onUnmounted, ref, watch } from 'vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import CuratedImage from './CuratedImage.vue'
import type { CuratedImages } from '@/composables/useCuratedPlugins'
import type { CuratedPlugin } from '@/gen/wormation/v1/plugin_pb'

const props = defineProps<{ plugin: CuratedPlugin; images: CuratedImages }>()
const index = ref(0)
const enlarged = ref(false)
watch(() => props.plugin.package, () => { index.value = 0 })
const shots = computed(() => props.plugin.screenshots)
const shot = computed(() => shots.value[index.value])
const label = computed(() => shot.value && (shot.value.caption || shot.value.alt))
function move(step: number) {
  index.value = (index.value + step + shots.value.length) % shots.value.length
}
// The viewer opens outside this section, so it needs its own arrow keys.
function key(event: KeyboardEvent) {
  const step = event.key === 'ArrowLeft' ? -1 : event.key === 'ArrowRight' ? 1 : 0
  if (!step) return
  event.preventDefault()
  move(step)
}
watch(enlarged, open => {
  if (open) document.addEventListener('keydown', key)
  else document.removeEventListener('keydown', key)
})
onUnmounted(() => document.removeEventListener('keydown', key))
</script>

<template>
  <section
    v-if="shot"
    aria-label="Screenshots"
    class="space-y-3"
    @keydown.left.prevent="move(-1)"
    @keydown.right.prevent="move(1)"
  >
    <div class="group relative">
      <button
        type="button"
        class="block w-full overflow-hidden rounded-xl border shadow-sm focus-visible:ring-2 focus-visible:ring-ring"
        :aria-label="`Enlarge screenshot ${index + 1} of ${shots.length}: ${shot.alt}`"
        @click="enlarged = true"
      >
        <CuratedImage
          :images="images"
          :package="plugin.package"
          :sha256="shot.sha256"
          :alt="shot.alt"
          class="aspect-[16/10] w-full"
        />
        <Maximize2
          class="absolute top-3 right-3 size-7 rounded-md bg-background/85 p-1.5 shadow"
          aria-hidden="true"
        />
      </button>
      <template v-if="shots.length > 1">
        <Button
          size="icon-sm"
          variant="outline"
          class="absolute top-1/2 left-3 -translate-y-1/2 rounded-full"
          aria-label="Previous screenshot"
          @click="move(-1)"
        >
          <ChevronLeft />
        </Button>
        <Button
          size="icon-sm"
          variant="outline"
          class="absolute top-1/2 right-3 -translate-y-1/2 rounded-full"
          aria-label="Next screenshot"
          @click="move(1)"
        >
          <ChevronRight />
        </Button>
      </template>
    </div>
    <p
      class="text-sm text-muted-foreground"
      aria-live="polite"
    >
      {{ label }}
      <span v-if="shots.length > 1">· {{ index + 1 }} of {{ shots.length }}</span>
      <span v-if="shot.release !== plugin.tag"> · Shows {{ shot.release }}</span>
    </p>
    <ul
      v-if="shots.length > 1"
      class="flex gap-2 overflow-x-auto p-0.5"
      aria-label="Choose a screenshot"
    >
      <li
        v-for="(item, i) in shots"
        :key="item.sha256"
      >
        <button
          type="button"
          class="block w-28 overflow-hidden rounded-md border focus-visible:ring-2 focus-visible:ring-ring"
          :class="i === index ? 'ring-2 ring-primary' : 'opacity-70 hover:opacity-100'"
          :aria-label="`Show screenshot ${i + 1}: ${item.caption || item.alt}`"
          :aria-current="i === index ? 'true' : undefined"
          @click="index = i"
        >
          <CuratedImage
            :images="images"
            :package="plugin.package"
            :sha256="item.thumbnailSha256"
            alt=""
            class="aspect-[16/10] w-full"
          />
        </button>
      </li>
    </ul>
    <Dialog v-model:open="enlarged">
      <DialogContent
        class="grid max-h-[96dvh] w-[96vw] gap-3 p-4 pt-12 sm:max-w-[min(96vw,100rem)]"
      >
        <DialogTitle class="sr-only">
          {{ plugin.name }} screenshot {{ index + 1 }} of {{ shots.length }}
        </DialogTitle>
        <CuratedImage
          :images="images"
          :package="plugin.package"
          :sha256="shot.sha256"
          :alt="shot.alt"
          class="h-[78dvh] w-full rounded-lg bg-transparent"
        />
        <div class="flex items-center justify-between gap-3">
          <Button
            v-if="shots.length > 1"
            variant="outline"
            @click="move(-1)"
          >
            <ChevronLeft /> Previous
          </Button>
          <DialogDescription class="flex-1 text-center">
            {{ label }}
          </DialogDescription>
          <Button
            v-if="shots.length > 1"
            variant="outline"
            @click="move(1)"
          >
            Next <ChevronRight />
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  </section>
</template>
