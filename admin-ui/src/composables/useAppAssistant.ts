import { inject, provide, ref, shallowRef, watch, type InjectionKey } from 'vue'
import { useRoute } from 'vue-router'

import { assistantClient } from '@/api/client'
import { useAuthStore } from '@/stores/auth'

const key: InjectionKey<ReturnType<typeof provideAppAssistant>> = Symbol('app assistant')

export function provideAppAssistant() {
  const auth = useAuthStore()
  const route = useRoute()
  const available = ref(false)
  const openEditor = shallowRef<() => void>()
  const revision = ref(0)
  watch([
    () => auth.user?.id, () => auth.user?.tenantId, () => auth.editor,
    () => auth.needsTenantSelection || auth.tenantContextStale || !!route.meta.public,
    revision,
  ], async ([user, tenant, editor, blocked], _, cleanup) => {
    available.value = false
    if (!user || !tenant || !editor || blocked) return
    const controller = new AbortController()
    cleanup(() => controller.abort())
    try {
      const { settings } = await assistantClient.getAssistantSettings({}, { signal: controller.signal })
      if (!controller.signal.aborted) available.value = settings?.enabled === true
    } catch {
      // Hide assistant actions when the setting cannot be verified.
    }
  }, { immediate: true })
  const assistant = { available, openEditor, refresh: () => { revision.value++ } }
  provide(key, assistant)
  return assistant
}

export function useAppAssistant() {
  const assistant = inject(key)
  if (!assistant) throw new Error('Missing app assistant provider')
  return assistant
}
