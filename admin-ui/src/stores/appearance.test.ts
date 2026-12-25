import { createPinia, setActivePinia } from 'pinia'
import { beforeEach, expect, test, vi } from 'vitest'

import { appearanceStorageKey, parsePreferences } from '@/appearance/preferences'

import { useAppearanceStore } from './appearance'

vi.mock('@/api/client', () => ({ systemClient: {} }))

beforeEach(() => {
  localStorage.clear()
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }))
  setActivePinia(createPinia())
})
const shown = () => document.documentElement.dataset.nodeDensity

test('accepts only known densities', () => {
  expect(parsePreferences('{"mode":"dark","nodeDensity":"compact"}').nodeDensity).toBe('compact')
  for (const value of ['"dense"', '1', 'null']) {
    expect(parsePreferences(`{"mode":"dark","nodeDensity":${value}}`)).toMatchObject({ mode: 'dark', nodeDensity: undefined })
  }
})

test('stores density, and removes the entry once everything is at its default', () => {
  const store = useAppearanceStore()
  expect(shown()).toBe('comfortable')
  store.setPreferences({ mode: 'system', nodeDensity: 'compact' })
  expect(shown()).toBe('compact')
  expect(parsePreferences(localStorage.getItem(appearanceStorageKey)).nodeDensity).toBe('compact')
  store.setPreferences({ mode: 'system', nodeDensity: 'comfortable' })
  expect(shown()).toBe('comfortable')
  expect(localStorage.getItem(appearanceStorageKey)).toBeNull()
})

test('a personal preview shows its density and a platform preview keeps the saved one', () => {
  const store = useAppearanceStore()
  store.setPreferences({ mode: 'system', nodeDensity: 'compact' })
  store.platformPreview = { mode: 'dark' }
  expect(shown()).toBe('compact')
  store.personalPreview = { mode: 'system' }
  expect(shown()).toBe('comfortable')
  store.personalPreview = undefined
  expect(shown()).toBe('compact')
})
