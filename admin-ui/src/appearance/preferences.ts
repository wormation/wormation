import { isCustomSchemeDomId } from './customSchemes'
import { darkSchemes, lightSchemes, type PlatformSchemes, type Scheme } from './schemes'

export const appearanceStorageKey = 'rustmation.appearance'
export const modes = ['system', 'light', 'dark'] as const
export type Mode = (typeof modes)[number]

export const cornerRadii = [0, 2, 4, 6, 8] as const
export type CornerRadius = (typeof cornerRadii)[number]

export function cornerRadius(value: unknown) {
  return cornerRadii.find(radius => radius === value)
}

export const nodeDensities = ['comfortable', 'compact'] as const
export type NodeDensity = (typeof nodeDensities)[number]

export function nodeDensity(value: unknown) {
  return nodeDensities.find(density => density === value)
}

export function radiusRem(radius: CornerRadius) {
  return `${radius / 16}rem`
}

export interface Preferences {
  mode: Mode
  radius?: CornerRadius
  /** Row height in the node palette and quick-add popup. */
  nodeDensity?: NodeDensity
  lightScheme?: PlatformSchemes['light']['id']
  darkScheme?: PlatformSchemes['dark']['id']
}

export function modePreference(value: unknown): Mode {
  return modes.find((mode) => mode === value) ?? 'system'
}

export function parsePreferences(raw: string | null): Preferences {
  if (!raw) return { mode: 'system' }
  try {
    const value: unknown = JSON.parse(raw)
    if (!value || typeof value !== 'object') return { mode: 'system' }
    return {
      mode: modePreference('mode' in value && value.mode),
      radius: cornerRadius('radius' in value && value.radius),
      nodeDensity: nodeDensity('nodeDensity' in value && value.nodeDensity),
      lightScheme: 'lightScheme' in value && isCustomSchemeDomId(value.lightScheme) ? value.lightScheme : lightSchemes.find(({ id }) => 'lightScheme' in value && value.lightScheme === id)?.id,
      darkScheme: 'darkScheme' in value && isCustomSchemeDomId(value.darkScheme) ? value.darkScheme : darkSchemes.find(({ id }) => 'darkScheme' in value && value.darkScheme === id)?.id,
    }
  } catch {
    return { mode: 'system' }
  }
}

export function resolveAppearance(preferences: Preferences, defaults: PlatformSchemes, prefersDark: boolean, availableLight = lightSchemes, availableDark = darkSchemes): {
  mode: 'light' | 'dark'
  scheme: Scheme
} {
  const dark = preferences.mode === 'dark' || (preferences.mode === 'system' && prefersDark)
  if (dark) {
    return { mode: 'dark', scheme: availableDark.find(({ id }) => id === preferences.darkScheme) ?? defaults.dark }
  }
  return { mode: 'light', scheme: availableLight.find(({ id }) => id === preferences.lightScheme) ?? defaults.light }
}
