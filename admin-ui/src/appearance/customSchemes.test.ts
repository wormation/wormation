import { readdirSync, readFileSync } from 'node:fs'
import { create } from '@bufbuild/protobuf'
import { expect, it } from 'vitest'
import { ColorSchemeMode, CustomColorSchemeSchema, CustomColorSchemeTokensSchema } from '@/gen/wormation/v1/system_pb'
import { buildCustomSchemesCss, customSchemeDomId, exportSchemeJson, normalizeTokens, parseSchemeJson, tokenStyles } from './customSchemes'
import { parsePreferences, resolveAppearance } from './preferences'
import { contrastRatio, evaluateSchemeContrast, presets, suggestContrastingForeground } from './presets'
import { catalog, darkSchemes, lightSchemes, platformSchemes } from './schemes'

const id = 'bf97f839-9301-401a-8d66-e8791a986da0'
const scheme = create(CustomColorSchemeSchema, {
  id, name: "']}body{color:red}", mode: ColorSchemeMode.LIGHT, tokens: presets['default-light'],
})

it('matches built-in styles including variable aliases', () => {
  const styles = readdirSync('src/appearance').filter(f => f.endsWith('.css')).map(f => readFileSync(`src/appearance/${f}`, 'utf8')).join('\n')
  for (const { id } of [...lightSchemes, ...darkSchemes]) {
    const tokens = normalizeTokens(presets[id])
    if (!tokens) throw new Error(id)
    if (id.startsWith('default-')) continue
    const body = styles.split(`[data-scheme='${id}'] {`)[1]?.split('}')[0]
    if (!body) throw new Error(id)
    const expected = Object.fromEntries([...body.matchAll(/(--[\w-]+): ([^;]+);/g)].map(m => [m[1], m[2]]))
    for (const [k,v] of Object.entries(expected)) {
      if (k === '--nav-indicator' || !v) continue
      expect(tokenStyles(tokens)).toHaveProperty(k, (v.startsWith('var(') ? expected[v.slice(4,-1)] : v)?.toLowerCase())
    }
  }
})

it('never interpolates names, malformed IDs or invalid tokens', () => {
  expect(buildCustomSchemesCss([scheme])).toContain(customSchemeDomId(id))
  expect(buildCustomSchemesCss([scheme])).not.toContain('body')
  expect(buildCustomSchemesCss([{ ...scheme, id: scheme.name }])).toBe('')
  if (!scheme.tokens) throw new Error('Missing fixture colors')
  for (const ring of ['#fff', 'red', '#123456;color:red']) {
    expect(buildCustomSchemesCss([create(CustomColorSchemeSchema, { ...scheme, tokens: { ...scheme.tokens, ring } })])).toBe('')
  }
})

it('keeps preferences while the server catalog loads, then handles deletion', () => {
  const lightScheme = customSchemeDomId(id)
  const prefs = parsePreferences(JSON.stringify({ lightScheme, darkScheme: 'wormatia-dark' }))
  const defaults = platformSchemes()
  expect(prefs.lightScheme).toBe(lightScheme)
  expect(resolveAppearance(prefs, defaults, false, catalog('light', [scheme])).scheme.id).toBe(lightScheme)
  expect(resolveAppearance(prefs, defaults, false).scheme.id).toBe('default-light')
  expect(resolveAppearance(prefs, defaults, true).scheme.id).toBe('wormatia-dark')
})

it('round trips a portable palette and computes WCAG contrast', () => {
  const tokens = presets['wormatia-light']
  if (!tokens) throw new Error('Missing palette')
  const draft = { name: 'Team', mode: 'light', tokens } as const
  const text = exportSchemeJson(draft)
  expect(parseSchemeJson(text)).toEqual(draft)
  expect(() => parseSchemeJson(text.replace(tokens.primary, 'red'))).toThrow()
  expect(() => parseSchemeJson('{')).toThrow()
  expect(contrastRatio('#000000', '#ffffff')).toBe(21)
  expect(suggestContrastingForeground('#fafafa')).toBe('#000000')
})

it('checks text on the header bar and falls back to the page background', () => {
  const tokens = presets['default-light']
  if (!tokens) throw new Error('Missing palette')
  const ratios = (appHeader?: string) => Object.fromEntries(
    evaluateSchemeContrast(create(CustomColorSchemeTokensSchema, { ...tokens, appHeader })).map(({ label, ratio }) => [label, ratio]),
  )
  const plain = ratios()
  expect(plain['Text / Header bar']).toBe(plain['Text / Background'])
  expect(plain['Muted / Header bar']).toBe(plain['Muted / Background'])
  const custom = ratios(tokens.foreground)
  expect(custom['Text / Header bar']).toBe(1)
  expect(custom['Muted / Header bar']).toBe(contrastRatio(tokens.mutedForeground, tokens.foreground))
})
