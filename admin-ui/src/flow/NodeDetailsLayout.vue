<script setup lang="ts">
import { onElementRemoval, useElementSize } from '@vueuse/core'
import { computed, ref, useTemplateRef, watch } from 'vue'
import NodeEditorDialog from '@/components/NodeEditorDialog.vue'

const props = defineProps<{ title: string; width: number; horizontal: boolean; compact: boolean }>()
const emit = defineEmits<{ close: [] }>()
const target = useTemplateRef('target')
const panes = useTemplateRef('panes')
// Opening another modal would hide an active field editor from assistive
// technology. Let it close and return focus before moving the inspector.
const autoExpand = ref(props.compact)
watch(() => props.compact, (compact, _, cleanup) => {
  const fieldDialog = Array.from(document.querySelectorAll('[role="dialog"], [role="alertdialog"]'))
    .find(dialog => !dialog.contains(target.value))
  if (!(fieldDialog instanceof HTMLElement)) {
    autoExpand.value = compact
    return
  }
  const stop = onElementRemoval(fieldDialog, () => {
    stop()
    autoExpand.value = compact
  })
  cleanup(stop)
})
// A narrow canvas has no usable sidebar to restore. Remember a manual
// expansion independently so rotating the device preserves that choice.
const manuallyExpanded = ref(false)
const expanded = computed({
  get: () => autoExpand.value || manuallyExpanded.value,
  set(open: boolean) {
    if (props.compact && !open) emit('close')
    else manuallyExpanded.value = open
  },
})
const { width: dialogWidth } = useElementSize(target)

// Keep the sidebar's footprint on the canvas. Move its actual controls only
// once the dialog portal exists, then focus the same button in its new home.
function focusToggle() {
  const selector = props.compact ? '[data-close-details]' : '[data-toggle-details]'
  panes.value?.querySelector<HTMLElement>(selector)?.focus({ preventScroll: true })
}
let focusedField: HTMLElement | undefined
watch(target, element => {
  if (!element || !expanded.value) return
  if (focusedField) focusedField.focus({ preventScroll: true })
  else focusToggle()
  focusedField = undefined
}, { flush: 'post' })
watch(expanded, open => {
  const active = document.activeElement
  if (open && props.compact && active instanceof HTMLElement && panes.value?.contains(active)) focusedField = active
  // Escape can move a focused textarea. Give blur the same destination as a click.
  if (!open) focusToggle()
}, { flush: 'sync' })
</script>

<template>
  <div
    class="relative flex min-h-0 min-w-0"
    :style="{ width: compact ? '0px' : `${width}px` }"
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
