<script setup lang="ts">
import { useElementSize } from '@vueuse/core'
import { ref, useTemplateRef, watch } from 'vue'
import NodeEditorDialog from '@/components/NodeEditorDialog.vue'

defineProps<{ title: string; width: number; horizontal: boolean }>()
const expanded = ref(false)
const target = useTemplateRef('target')
const { width: dialogWidth } = useElementSize(target)
const panes = useTemplateRef('panes')

// Keep the sidebar's footprint on the canvas. Move its actual controls only
// once the dialog portal exists, then focus the same button in its new home.
function focusToggle() {
  panes.value?.querySelector<HTMLElement>('[data-toggle-details]')?.focus({ preventScroll: true })
}
watch(target, element => {
  if (element && expanded.value) focusToggle()
}, { flush: 'post' })
watch(expanded, open => {
  // Escape can move a focused textarea. Give blur the same destination as a click.
  if (!open) focusToggle()
}, { flush: 'sync' })
</script>

<template>
  <div
    class="relative flex min-h-0 min-w-0"
    :style="{ width: `${width}px` }"
  >
    <NodeEditorDialog
      v-model:open="expanded"
      :title="title"
      description="Node details"
      own-header
    >
      <div
        ref="target"
        class="flex min-h-0 flex-1"
      />
    </NodeEditorDialog>
    <Teleport
      :to="target ?? 'body'"
      :disabled="!expanded || !target"
    >
      <div
        ref="panes"
        class="relative flex min-h-0 min-w-0 flex-1"
        :class="expanded ? 'flex-col sm:flex-row' : horizontal ? 'flex-row' : 'flex-col'"
      >
        <slot
          :expanded="expanded"
          :dialog-width="Math.floor(dialogWidth)"
          :toggle="() => expanded = !expanded"
        />
      </div>
    </Teleport>
  </div>
</template>
