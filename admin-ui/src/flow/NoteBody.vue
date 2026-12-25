<script setup lang="ts">
import { useResizeObserver } from '@vueuse/core'
import { ref, useTemplateRef } from 'vue'
import RichTextBody from '@/components/RichTextBody.vue'

const props = defineProps<{ text: string; selected: boolean; fontSize: string }>()
const body = useTemplateRef('body')
const content = useTemplateRef('content')
const overflow = ref(false)
useResizeObserver([body, content], () => {
  const el = body.value
  overflow.value = !!el && el.scrollHeight > el.clientHeight + 1
})
function click(event: MouseEvent) {
  if (event.target instanceof Element && event.target.closest('a')) event.stopPropagation()
}
</script>

<template>
  <div
    ref="body"
    class="min-h-0 w-full wrap-anywhere"
    :data-font="fontSize"
    :class="selected && overflow ? 'nowheel overflow-y-auto' : ['overflow-hidden', { fade: overflow }]"
    @click="click"
  >
    <div ref="content">
      <RichTextBody :text="props.text" />
    </div>
  </div>
</template>

<style scoped>
[data-font] { line-height: 1.45; font-size: 12px; }
[data-font=md] { font-size: 15px; }
[data-font=lg] { font-size: 19px; }
.fade { mask-image: linear-gradient(black 68%, transparent); }
</style>
