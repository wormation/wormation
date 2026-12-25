<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import RichTextEditor from '@/components/RichTextEditor.vue'
import { Button } from '@/components/ui/button'
import TableColorInput from '@/tables/TableColorInput.vue'
import { normalizeColor } from '@/tables/values'
import NotePalette from '../NotePalette.vue'
import type { Config } from '../schema'
import { NOTE_MIN_WIDTH, NOTE_MIN_HEIGHT, NOTE_MAX_WIDTH, NOTE_MAX_HEIGHT, noteSize, stickyNote } from '../stickyNote'

const props = defineProps<{ config: Config; readonly?: boolean }>()
const emit = defineEmits<{ change: [Config]; flush: [] }>()
const note = computed(() => stickyNote(props.config))
const hex = ref('')
watch(() => note.value.color, color => { hex.value = color.startsWith('#') ? color : '' }, { immediate: true })

function patch(values: Config) {
  if (props.readonly) return
  const config = { ...props.config, ...values }
  for (const key of Object.keys(values)) if (values[key] === undefined) delete config[key]
  emit('change', config)
}

function changeFont(event: Event) {
  if (event.target instanceof HTMLSelectElement) patch({ fontSize: event.target.value })
}

function changeColor(value: string) {
  hex.value = value
  if (!value || normalizeColor(value)) patch({ color: normalizeColor(value) })
}

function dimension(key: 'width' | 'height', event: Event) {
  if (!(event.target instanceof HTMLInputElement)) return
  const size = noteSize({ [key]: event.target.valueAsNumber })[key]
  event.target.value = size?.toString() ?? ''
  patch({ [key]: size })
}
</script>

<template>
  <div class="space-y-3 text-sm">
    <RichTextEditor
      :text="note.text"
      :readonly="readonly"
      label="Note"
      mode-key="wormation.note.mode"
      placeholder="Write a note…"
      @update:text="patch({ text: $event })"
      @flush="emit('flush')"
    />
    <fieldset
      :disabled="readonly"
      class="space-y-3 border-t pt-3"
      @keydown.stop
    >
      <legend class="pr-2 font-medium">
        Styling &amp; size
      </legend>
      <NotePalette
        :config="config"
        @change="emit('change', $event)"
      />
      <TableColorInput
        label="Custom background"
        :model-value="hex"
        :disabled="readonly"
        @update:model-value="changeColor"
      />
      <p
        v-if="hex && !normalizeColor(hex)"
        class="text-destructive"
      >
        Use six hex digits, for example #FACC15.
      </p>
      <div class="flex flex-wrap items-center gap-4">
        <label>Font size
          <select
            class="rounded border bg-card p-1"
            :value="note.fontSize"
            @change="changeFont"
          >
            <option value="sm">Small</option><option value="md">Medium</option><option value="lg">Large</option>
          </select>
        </label>
        <label><input
          type="checkbox"
          :checked="note.showTitle"
          @change="patch({ showTitle: !note.showTitle })"
        > Show title</label>
      </div>
      <div class="flex items-end gap-2">
        <label class="min-w-0">Width<input
          type="number"
          class="w-full rounded border p-1"
          :min="NOTE_MIN_WIDTH"
          :max="NOTE_MAX_WIDTH"
          :value="note.width"
          @change="dimension('width', $event)"
        ></label>
        <label class="min-w-0">Height<input
          type="number"
          class="w-full rounded border p-1"
          :min="NOTE_MIN_HEIGHT"
          :max="NOTE_MAX_HEIGHT"
          placeholder="Auto"
          :value="note.height"
          @change="dimension('height', $event)"
        ></label>
        <Button
          size="sm"
          variant="outline"
          @click="patch({ width: undefined, height: undefined })"
        >
          Reset size
        </Button>
      </div>
    </fieldset>
  </div>
</template>
