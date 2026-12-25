import { create, toBinary } from '@bufbuild/protobuf'
import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'

import { presets } from '../src/appearance/presets'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService, ListNodeTypesResponseSchema, NodeTypeSchema } from '../src/gen/wormation/v1/flow_pb'
import {
  AppearanceDefaultsSchema, ColorSchemeMode, CustomColorSchemeSchema, CustomColorSchemeTokensSchema,
  GetAppearanceDefaultsResponseSchema,
} from '../src/gen/wormation/v1/system_pb'
import { grpcSuccess } from './grpc'
import { createTestTransport } from './transport'

const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }

/** 28 plugins with 91 nodes: Forge has 35, two have 10 and 11, and the others one or two. */
const counts = [35, 11, 10, ...Array.from({ length: 25 }, (_, i) => i < 10 ? 2 : 1)]
const plugins = counts.flatMap((count, p) => {
  const name = p ? `Service ${String.fromCharCode(64 + p)}` : 'Forge'
  return Array.from({ length: count }, (_, i) => create(NodeTypeSchema, {
    type: `tenantpkg.plugin-${p}.plugin.node-${i}@1.2.3:${'a'.repeat(64)}`,
    displayName: `${name}${i ? ` · Action ${i} with a rather long name` : ''} · 1.2.3`,
    description: 'Choose an action and check its result before connecting a write.',
    category: 'Integrations', icon: p ? 'globe' : 'brand:forgejo', inputs: ['main'], outputs: ['main'],
    configSchemaJson: '{"fields":[]}', trigger: p === 1 && i === 1,
  }))
})

async function setup(page: Page, baseURL?: string) {
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(admin)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const catalog = await flows.listNodeTypes({ includeBehaviorVersions: true }, caller)
  await page.route('**/wormation.v1.FlowService/ListNodeTypes', route => grpcSuccess(route, toBinary(
    ListNodeTypesResponseSchema, { ...catalog, types: [...catalog.types, ...plugins] })))
  const ids = await Promise.all(['Palette one', 'Palette two'].map(async (name) => {
    const { flow } = await flows.saveFlow({ flow: { name, nodes: [{ id: 'start', type: 'trigger.start' }] } }, caller)
    if (!flow) throw Error('Missing flow')
    return flow.id
  }))
  const builtins = catalog.types.filter((t) => t.category === 'Integrations' && !t.replacement
    && (t.insertionDefault || t.behaviorVersion === undefined) && !t.configSchemaJson.includes('"hiddenFromPicker":true')).length
  await page.goto(`/flows/${ids[0]}`)
  await page.getByLabel('Email', { exact: true }).fill(admin.email)
  await page.getByLabel('Password', { exact: true }).fill(admin.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  return { ids, builtins }
}

const palette = (page: Page) => page.getByRole('complementary', { name: 'Nodes' })
const integrations = (page: Page) => palette(page).getByRole('button', { name: /^Integrations/ })
const forge = (page: Page) => palette(page).getByRole('button', { name: 'Forge, 35 nodes', exact: true })
const steps = (page: Page) => page.locator('.vue-flow__node')

/** Icon tiles of plugin rows and of nodes beside them, and anything wider than its container. */
const measure = (page: Page) => palette(page).evaluate((root) => {
  const round = (n: number) => Math.round(n * 10) / 10
  const box = (selector: string) => [...root.querySelectorAll(selector)].map((el) => {
    const { left, width, height } = el.getBoundingClientRect()
    return { left: round(left), size: `${round(width)}x${round(height)}` }
  })
  const list = root.querySelector('.list')
  if (!list) throw Error('Missing list')
  const edge = list.getBoundingClientRect().right
  return {
    sizes: [...new Set(box('.tile').map((t) => t.size))],
    glyphs: [...new Set(box('.tile svg').map((t) => t.size))],
    plugins: [...new Set(box('.plugin-toggle .tile').map((t) => t.left))],
    siblings: [...new Set([...root.querySelectorAll('.palette-item')].filter((el) => !el.closest('.plugin-nodes'))
      .map((el) => round(el.querySelector('.tile')!.getBoundingClientRect().left)))],
    overflow: list.scrollWidth - list.clientWidth
      + [...root.querySelectorAll('.count, .badge')].filter((el) => el.getBoundingClientRect().right > edge).length,
    rowHeight: Math.min(...[...root.querySelectorAll('.palette-item, .plugin-toggle')].map((el) => el.getBoundingClientRect().height)),
  }
})

async function setAppearance(page: Page, preferences: object) {
  await page.evaluate((value) => {
    const key = 'rustmation.appearance'
    localStorage.setItem(key, value)
    window.dispatchEvent(new StorageEvent('storage', { key, newValue: value, storageArea: localStorage }))
  }, JSON.stringify(preferences))
}

test('plugins with several nodes collapse into one row that adds nodes by click, drag and keyboard', async ({ page, baseURL }) => {
  const { ids, builtins } = await setup(page, baseURL)
  await integrations(page).click()
  await expect(palette(page).locator('.plugin-toggle')).toHaveCount(13)
  await expect(palette(page).locator('.palette-item')).toHaveCount(15 + builtins)
  await expect(integrations(page)).toContainText(String(91 + builtins))

  await forge(page).focus()
  await page.keyboard.press('Enter')
  await expect(forge(page)).toHaveAttribute('aria-expanded', 'true')
  const action = (n: number) => palette(page).getByRole('button', { name: `Forge · Action ${n} with a rather long name · 1.2.3`, exact: true })
  await expect(action(1)).toContainText('Action 1')
  await expect(action(1)).not.toContainText('Forge')

  await action(1).click()
  await expect(steps(page)).toHaveCount(2)
  await action(2).dragTo(page.locator('.vue-flow__pane'), { targetPosition: { x: 320, y: 420 } })
  await expect(steps(page)).toHaveCount(3)
  await palette(page).getByLabel('Search nodes').fill('Forge Action 3 ')
  await page.keyboard.press('Enter')
  await expect(steps(page)).toHaveCount(4)

  // Navigation away from the edited draft would ask for confirmation.
  page.on('dialog', (dialog) => void dialog.accept())
  await page.goto(`/flows/${ids[1]}`)
  await expect(forge(page)).toHaveAttribute('aria-expanded', 'true')
  await page.reload()
  await expect(action(1)).toBeVisible()
})

test('icons line up at every width, density and theme, and compact shows more rows', async ({ page, baseURL }, info) => {
  const customScheme = '11111111-1111-4111-8111-111111111111'
  await page.route('**/GetAppearanceDefaults', route => grpcSuccess(route, toBinary(
    GetAppearanceDefaultsResponseSchema, create(GetAppearanceDefaultsResponseSchema, {
      defaults: create(AppearanceDefaultsSchema, { lightScheme: 1, darkScheme: 1, cornerRadiusPx: 6 }),
      customSchemes: [create(CustomColorSchemeSchema, {
        id: customScheme, name: 'Sand', mode: ColorSchemeMode.LIGHT,
        tokens: create(CustomColorSchemeTokensSchema, { ...presets['default-light'], background: '#f3e7cf' }),
      })],
    }))))
  await setup(page, baseURL)
  await integrations(page).click()
  await forge(page).click()
  await page.getByRole('button', { name: 'Close', exact: true }).first().click({ timeout: 500 }).catch(() => {})
  const heights: Record<string, number> = {}
  for (const nodeDensity of ['comfortable', 'compact']) {
    for (const [theme, scheme] of Object.entries({
      light: { mode: 'light' },
      dark: { mode: 'dark', darkScheme: 'catppuccin-mocha' },
      custom: { mode: 'light', lightScheme: `custom-${customScheme}` },
    })) {
      await setAppearance(page, { ...scheme, nodeDensity })
      await expect(page.locator('html')).toHaveAttribute('data-scheme', { light: 'default-light', dark: 'catppuccin-mocha', custom: `custom-${customScheme}` }[theme] ?? '')
      for (const width of [200, 264, 480]) {
        await palette(page).evaluate((el, w) => { el.style.width = `${w}px` }, width)
        const shown = await measure(page)
        expect(shown.sizes, 'every icon tile has one size').toEqual([nodeDensity === 'compact' ? '20x20' : '32x32'])
        expect(shown.glyphs).toHaveLength(1)
        expect(shown.plugins, 'plugin icons align with the nodes beside them').toEqual(shown.siblings)
        expect(shown.plugins).toHaveLength(1)
        expect(shown.overflow).toBe(0)
        expect(shown.rowHeight).toBeGreaterThanOrEqual(24)
        heights[nodeDensity] = shown.rowHeight
        await forge(page).evaluate((el) => el.scrollIntoView({ block: 'center' }))
        await palette(page).screenshot({ path: info.outputPath(`${nodeDensity}-${theme}-${width}.png`) })
      }
    }
  }
  expect(heights.compact).toBeLessThan(heights.comfortable ?? 0)
})

test('Appearance previews, cancels, saves and resets the node list density', async ({ page, baseURL }) => {
  await setup(page, baseURL)
  const root = page.locator('html')
  const dialog = page.getByRole('dialog', { name: 'Appearance' })
  const choose = async (option: string) => {
    await page.locator('#account-menu-button').click()
    await page.getByRole('menuitem', { name: 'Appearance', exact: true }).click()
    await dialog.getByLabel('Node list density').click()
    await page.getByRole('option', { name: option, exact: true }).click()
  }
  await choose('Compact')
  await expect(root).toHaveAttribute('data-node-density', 'compact')
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(root).toHaveAttribute('data-node-density', 'comfortable')
  await choose('Compact')
  await dialog.getByRole('button', { name: 'Save changes', exact: true }).click()
  await page.reload()
  await expect(root).toHaveAttribute('data-node-density', 'compact')
  await choose('Compact')
  await dialog.getByRole('button', { name: 'Reset to defaults', exact: true }).click()
  await dialog.getByRole('button', { name: 'Save changes', exact: true }).click()
  await expect(root).toHaveAttribute('data-node-density', 'comfortable')
})
