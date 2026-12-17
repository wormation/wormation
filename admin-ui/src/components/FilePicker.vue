<script setup lang="ts">
import { computed, nextTick, ref, shallowRef, watch } from 'vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import DirectoryBrowser from './DirectoryBrowser.vue'
import type { FileEntry, FileProvider, Listing } from './directoryProvider'

const props = defineProps<{
  provider: FileProvider, mode: 'existing' | 'destination', inputId: string, label: string,
  disabled?: boolean, browseDisabled?: boolean
}>()
const value = defineModel<string>({ required: true })
const panel = ref<HTMLElement>()
const open = ref(false)
const listing = shallowRef<Listing>()
const filename = ref('')
const selected = shallowRef<FileEntry>()
const match = computed(() => listing.value?.children.find(entry => entry.name === filename.value))
const candidate = computed(() => {
  if (!listing.value?.current || !filename.value) return
  if (props.mode === 'existing') return selected.value?.value
  const resolved = props.provider.destination(listing.value.current, filename.value)
  if (!resolved || match.value?.kind === 'directory') return
  return match.value?.value ?? resolved
})
function select(entry?: FileEntry) {
  selected.value = entry
  filename.value = entry?.name ?? ''
}
function navigate(page?: Listing) {
  listing.value = page
  select()
}
function close(confirm = false) {
  if (!open.value) return
  if (confirm && candidate.value) value.value = candidate.value
  open.value = false
  navigate()
  void nextTick(() => panel.value?.querySelector<HTMLElement>(confirm ? 'input' : 'button')?.focus())
}
watch(() => [props.provider, props.mode, props.disabled, props.browseDisabled], () => close())
</script>
<template>
  <div
    ref="panel"
    class="min-w-0 space-y-2"
    @keydown.esc="open && ($event.stopPropagation(), close())"
  >
    <div class="flex gap-2">
      <Input
        :id="inputId"
        v-model="value"
        :aria-label="label"
        :disabled="disabled || open"
      />
      <Button
        type="button"
        variant="outline"
        :disabled="disabled || browseDisabled || open"
        @click="open = true"
      >
        Browse…
      </Button>
    </div>
    <div
      v-if="open"
      class="space-y-3 rounded-lg border p-3"
    >
      <DirectoryBrowser
        files
        :initial="provider.start(value)"
        :provider="provider"
        @navigate="navigate"
        @candidate="select"
      />
      <label v-if="mode === 'destination' && listing">
        Destination filename
        <Input v-model="filename" />
      </label>
      <p
        class="break-all text-sm"
        role="status"
      >
        {{ candidate || (filename ? 'Choose a valid filename.' : 'Select a file.') }}
        <span v-if="mode === 'destination' && match?.kind === 'file'">Existing file. Upload may overwrite it at runtime.</span>
      </p>
      <div class="flex justify-end gap-2">
        <Button
          type="button"
          variant="ghost"
          @click="close()"
        >
          Cancel
        </Button>
        <Button
          type="button"
          :disabled="!candidate"
          @click="close(true)"
        >
          Use this file
        </Button>
      </div>
    </div>
  </div>
</template>
