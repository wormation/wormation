import { useEventListener, useResizeObserver } from '@vueuse/core'
import { computed, ref, type Ref } from 'vue'

/**
 * Counts how many rows of a list fit in its dialog without scrolling. The dialog's
 * max-height is the limit. All rows must have the same height; `max` caps the result
 * and applies until the list has been laid out.
 */
export function useFittingRows(list: Ref<HTMLElement | undefined>, max: () => number) {
  const fitting = ref(Infinity)
  const dialog = computed(() => list.value?.closest<HTMLElement>('[data-slot="dialog-content"]'))
  const body = computed(() => list.value?.closest<HTMLElement>('[data-fit-body]'))

  function measure() {
    if (!list.value || !dialog.value || !body.value) return
    const row = Math.max(0, ...Array.from(list.value.children, (child) => child instanceof HTMLElement ? child.offsetHeight : 0))
    const limit = Number.parseFloat(getComputedStyle(dialog.value).maxHeight)
    if (!row || !limit) return
    const overflow = body.value.scrollHeight - body.value.clientHeight
    const surroundings = dialog.value.offsetHeight + overflow - list.value.offsetHeight
    fitting.value = Math.max(1, Math.floor((limit - surroundings) / row))
  }

  useResizeObserver(computed(() => [list.value, dialog.value, body.value].filter((element) => !!element)), measure)
  useEventListener('resize', measure)
  return computed(() => Math.min(max(), fitting.value))
}
