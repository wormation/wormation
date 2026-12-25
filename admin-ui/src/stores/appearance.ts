import { base64Encode } from '@bufbuild/protobuf/wire'
import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref, watch } from 'vue'

import { systemClient } from '@/api/client'
import { appearanceStorageKey, cornerRadius, parsePreferences, radiusRem, resolveAppearance, type CornerRadius, type Preferences } from '@/appearance/preferences'
import { catalog, platformSchemes, type PlatformSchemes } from '@/appearance/schemes'
import { buildCustomSchemesCss, syncCustomSchemesStyleSheet, validScheme, type SchemePreview } from '@/appearance/customSchemes'
import type { AppearanceDefaults, CustomColorScheme, InstanceLogo } from '@/gen/wormation/v1/system_pb'

const defaultRadius = 6

export const useAppearanceStore = defineStore('appearance', () => {
  const media = window.matchMedia('(prefers-color-scheme: dark)')
  const prefersDark = ref(media.matches)
  const preferences = ref<Preferences>(readPreferences())
  const customSchemes = ref<CustomColorScheme[]>([])
  const preview = ref<SchemePreview | null>(null)
  const lightSchemes = computed(() => catalog('light', customSchemes.value))
  const darkSchemes = computed(() => catalog('dark', customSchemes.value))
  function setPreview(next: SchemePreview | null) { preview.value = next }
  function upsertCustomScheme(next: CustomColorScheme) {
    if (!validScheme(next)) throw new Error('Invalid color scheme.')
    customSchemes.value = [...customSchemes.value.filter(s => s.id !== next.id), next]
      .sort((a, b) => a.mode - b.mode || a.name.localeCompare(b.name))
    for (const mode of ['light', 'dark'] as const) {
      if (defaults.value[mode].customId === next.id) defaults.value[mode].label = next.name
    }
  }
  function removeCustomScheme(id: string, next: AppearanceDefaults) {
    customSchemes.value = customSchemes.value.filter(s => s.id !== id)
    setDefaults(next)
  }
  const defaults = ref<PlatformSchemes & { radius: CornerRadius }>({ ...platformSchemes(), radius: defaultRadius })
  const lightLogoSrc = ref<string>()
  const darkLogoSrc = ref<string>()
  const hasCustomLogo = computed(() => Boolean(lightLogoSrc.value || darkLogoSrc.value))
  // The account dialog can open on top of a pending platform preview.
  const platformPreview = ref<Preferences>()
  const personalPreview = ref<Preferences>()
  const resolved = computed(() => {
    const active = personalPreview.value ?? platformPreview.value ?? preferences.value
    return {
      ...resolveAppearance(active, defaults.value, prefersDark.value, lightSchemes.value, darkSchemes.value),
      radius: active.radius ?? defaults.value.radius,
      // A platform preview has no density, so the saved choice stays.
      nodeDensity: (personalPreview.value ?? preferences.value).nodeDensity ?? 'comfortable',
    }
  })
  const logoSrc = computed(() => (preview.value?.mode ?? resolved.value.mode) === 'dark' ? darkLogoSrc.value : lightLogoSrc.value)

  watch([customSchemes, preview, resolved], ([schemes, draft, { mode, scheme, radius, nodeDensity }]) => {
    syncCustomSchemesStyleSheet(buildCustomSchemesCss(schemes, draft))
    const root = document.documentElement
    root.classList.toggle('dark', (draft?.mode ?? mode) === 'dark')
    root.dataset.scheme = draft ? 'custom-preview' : scheme.id
    root.dataset.nodeDensity = nodeDensity
    root.style.setProperty('--radius', radiusRem(radius))
    const color = getComputedStyle(root).getPropertyValue('--theme-color').trim()
    if (color) document.querySelector('meta[name="theme-color"]')?.setAttribute('content', color)
  }, { immediate: true, flush: 'sync' })

  function onSystemChange(event: MediaQueryListEvent) {
    prefersDark.value = event.matches
  }

  function onStorageChange(event: StorageEvent) {
    if (event.storageArea === window.localStorage && (event.key === appearanceStorageKey || event.key === null)) {
      preferences.value = parsePreferences(event.newValue)
    }
  }

  media.addEventListener('change', onSystemChange)
  window.addEventListener('storage', onStorageChange)
  onScopeDispose(() => {
    media.removeEventListener('change', onSystemChange)
    window.removeEventListener('storage', onStorageChange)
  })

  function setPreferences(next: Preferences) {
    preferences.value = next
    try {
      if (next.mode === 'system' && !next.lightScheme && !next.darkScheme && next.radius === undefined
        && (next.nodeDensity ?? 'comfortable') === 'comfortable') {
        window.localStorage.removeItem(appearanceStorageKey)
      } else {
        window.localStorage.setItem(appearanceStorageKey, JSON.stringify(next))
      }
    } catch {
      // The preference still applies for this page when storage is disabled.
    }
  }

  function setDefaults(next: AppearanceDefaults) {
    defaults.value = {
      ...platformSchemes(next.lightScheme, next.darkScheme, customSchemes.value, next.lightCustomSchemeId, next.darkCustomSchemeId),
      radius: cornerRadius(next.cornerRadiusPx) ?? defaultRadius,
    }
  }

  function encode(logo: InstanceLogo | undefined) {
    return logo && logo.data.length > 0
      && ['image/png', 'image/jpeg', 'image/webp'].includes(logo.mimeType)
      ? `data:${logo.mimeType};base64,${base64Encode(logo.data)}`
      : undefined
  }

  function setLogos(light: InstanceLogo | undefined, dark: InstanceLogo | undefined) {
    lightLogoSrc.value = encode(light)
    darkLogoSrc.value = encode(dark)
  }

  async function loadDefaults() {
    const result = await systemClient.getAppearanceDefaults({}, { timeoutMs: 2000 })
    if (!result.defaults) throw new Error('The server did not return appearance defaults.')
    customSchemes.value = (result.customSchemes ?? []).filter(validScheme)
    setDefaults(result.defaults)
    setLogos(result.logo, result.darkLogo)
  }

  return {
    preferences, defaults, platformPreview, personalPreview, resolved, setPreferences, loadDefaults, setDefaults, setLogos,
    lightLogoSrc, darkLogoSrc, logoSrc, hasCustomLogo,
    customSchemes, preview, lightSchemes, darkSchemes, setPreview, upsertCustomScheme, removeCustomScheme,
  }
})

function readPreferences(): Preferences {
  try {
    return parsePreferences(window.localStorage.getItem(appearanceStorageKey))
  } catch {
    return { mode: 'system' }
  }
}
