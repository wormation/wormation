import { inject, ref, type InjectionKey, type Ref } from 'vue'

export function flowZone(preference: string | undefined, tenant: string) {
  const choice = preference ?? 'UTC'
  return {
    preference: choice,
    effective: choice === 'tenant' ? tenant : choice,
    source: choice === 'tenant' ? 'Tenant default' : 'Flow default',
  }
}

export const editorTimezone: InjectionKey<Readonly<Ref<ReturnType<typeof flowZone>>>> = Symbol('editorTimezone')

export function useEditorTimezone() {
  return inject(editorTimezone, () => ref(flowZone(undefined, 'UTC')), true)
}
