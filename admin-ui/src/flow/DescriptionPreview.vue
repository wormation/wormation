<script setup lang="ts">
import { useEventListener } from '@vueuse/core'
import { HoverCardContent, HoverCardPortal, HoverCardRoot } from 'reka-ui'
import { computed, onUnmounted, ref, useId, useTemplateRef, watch } from 'vue'
import { markdownPreview } from '@/lib/markdown'

const props = defineProps<{ text: string }>()
const marker = useTemplateRef('marker')
const owner = computed(() => marker.value?.closest<HTMLElement>('.vue-flow__node'))
const id = useId()
const open = ref(false)
const preview = computed(() => markdownPreview(props.text))
let timer: ReturnType<typeof setTimeout> | undefined
function show() {
  clearTimeout(timer)
  open.value = true
}
function leave() {
  // Allow the pointer to cross the gap between the node and the preview.
  clearTimeout(timer)
  timer = setTimeout(() => { open.value = false }, 180)
}
onUnmounted(() => clearTimeout(timer))
useEventListener(owner, 'pointerenter', event => { if (event.pointerType !== 'touch') show() })
useEventListener(owner, 'pointerleave', leave)
useEventListener(owner, 'focus', show)
useEventListener(owner, 'blur', leave)
watch(open, (visible, _, cleanup) => {
  const element = owner.value
  if (!visible || !element) return
  const previous = element.getAttribute('aria-describedby')
  element.setAttribute('aria-describedby', [previous, id].filter(Boolean).join(' '))
  function dismiss(event: KeyboardEvent) {
    if (event.key !== 'Escape') return
    event.preventDefault()
    event.stopPropagation()
    open.value = false
  }
  document.addEventListener('keydown', dismiss, true)
  cleanup(() => {
    document.removeEventListener('keydown', dismiss, true)
    if (previous) element.setAttribute('aria-describedby', previous)
    else element.removeAttribute('aria-describedby')
  })
})
</script>

<template>
  <span
    ref="marker"
    hidden
  />
  <HoverCardRoot
    v-if="open && owner"
    open
  >
    <HoverCardPortal>
      <HoverCardContent
        :id="id"
        :reference="owner"
        role="tooltip"
        side="top"
        :side-offset="8"
        :collision-padding="8"
        class="z-50 max-w-[min(20rem,90vw)] rounded-md border bg-popover px-3 py-2 text-sm wrap-anywhere text-popover-foreground shadow-md"
        @pointerenter="show"
        @pointerleave="leave"
      >
        <p class="line-clamp-5">
          {{ preview }}
        </p>
      </HoverCardContent>
    </HoverCardPortal>
  </HoverCardRoot>
</template>
