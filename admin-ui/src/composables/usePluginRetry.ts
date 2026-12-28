import { computed, onUnmounted, ref } from 'vue'

/** Respect worker retry deadlines without blocking a different source. */
export function usePluginRetry(source: () => string = () => 'github') {
  const deadlines = ref(new Map<string, number>())
  const now = ref(Date.now())
  let timer: ReturnType<typeof setInterval> | undefined
  const retry = computed(() => Math.max(0, Math.ceil(((deadlines.value.get(source()) ?? 0) - now.value) / 1000)))
  function delay(seconds?: number) {
    if (!seconds) return
    now.value = Date.now()
    deadlines.value.set(source(), now.value + seconds * 1000)
    if (timer !== undefined) return
    timer = setInterval(() => {
      now.value = Date.now()
      for (const [key, until] of deadlines.value) if (until <= now.value) deadlines.value.delete(key)
      if (!deadlines.value.size) {
        clearInterval(timer)
        timer = undefined
      }
    }, 1000)
  }
  onUnmounted(() => clearInterval(timer))
  return { retry, delay }
}
