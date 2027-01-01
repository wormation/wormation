import { create, toBinary } from '@bufbuild/protobuf'
import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'

import { presets } from '../src/appearance/presets'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import {
  AppearanceDefaultsSchema, ColorSchemeMode, CustomColorSchemeSchema, CustomColorSchemeTokensSchema,
  GetAppearanceDefaultsResponseSchema, GetUpdateStatusResponseSchema, InstanceLogoSchema, UpdateCheckState,
} from '../src/gen/wormation/v1/system_pb'
import { ListTenantsResponseSchema } from '../src/gen/wormation/v1/team_pb'
import { grpcSuccess } from './grpc'
import { createTestTransport } from './transport'

const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const storageKey = 'rustmation.appearance'
const customId = { light: '11111111-1111-4111-8111-111111111111', dark: '22222222-2222-4222-8222-222222222222' }

function customScheme(mode: 'light' | 'dark') {
  const preset = presets[`default-${mode}`]
  if (!preset) throw Error('Missing palette')
  // The header has the opposite brightness of the page; the grays stay readable on the header.
  const header = mode === 'light' ? '#1c1c1c' : '#f4f4f4'
  const page = mode === 'light' ? '#fdfdfd' : '#101010'
  return create(CustomColorSchemeSchema, {
    id: customId[mode], name: `Contrast ${mode}`,
    mode: mode === 'light' ? ColorSchemeMode.LIGHT : ColorSchemeMode.DARK,
    tokens: create(CustomColorSchemeTokensSchema, {
      ...preset, background: page, appHeader: header,
      foreground: mode === 'light' ? '#8a8a8a' : '#6b6b6b',
      mutedForeground: mode === 'light' ? '#8f8f8f' : '#707070',
    }),
  })
}

/** Appearance changes from another tab apply without a reload. */
async function setAppearance(page: Page, preferences: object) {
  await page.evaluate(([key, value]) => {
    localStorage.setItem(key, value)
    window.dispatchEvent(new StorageEvent('storage', { key, newValue: value, storageArea: localStorage }))
  }, [storageKey, JSON.stringify(preferences)] as const)
}

function measure(page: Page) {
  return page.evaluate(() => {
    const header = document.querySelector('header')
    const nav = header?.querySelector('nav')
    const controls = header?.querySelector('#account-menu-button')?.closest('.ml-auto')
    if (!header || !nav || !controls) throw Error('Missing header')
    const links = [...nav.querySelectorAll('a')].map((link) => link.getBoundingClientRect())
    const active = nav.querySelector('a[aria-current=page]')?.getBoundingClientRect()
    const underline = nav.lastElementChild?.getBoundingClientRect()
    const shown = nav.offsetWidth > 0
    return {
      height: header.getBoundingClientRect().height,
      pageOverflow: document.documentElement.scrollWidth - window.innerWidth,
      controlsOverflow: Math.max(0, controls.getBoundingClientRect().right - window.innerWidth),
      layout: !shown ? 'menu' : (nav.querySelector<SVGElement>('a svg')?.getBoundingClientRect().width ?? 0) > 0 ? 'icons' : 'labels',
      expected: !shown ? 'menu' : nav.clientWidth >= 944 ? 'icons' : 'labels',
      overlap: shown && links.some((link, i) => link.right > (links[i + 1]?.left ?? controls.getBoundingClientRect().left)),
      // The underline uses whole pixels; links can start between them.
      underlineOffset: shown && active && underline
        ? Math.floor(Math.max(Math.abs(active.left - underline.left), Math.abs(active.width - underline.width))) : 0,
    }
  })
}

test('the header groups its links, adapts to the space and follows every design setting', async ({ page, baseURL }) => {
  if (!baseURL) throw Error('Missing test URL')
  const { user } = await createClient(AuthService, createTestTransport(baseURL)).login(admin)
  if (!user) throw Error('Missing user')
  await page.route('**/wormation.v1.TeamService/ListTenants', route => grpcSuccess(route, toBinary(
    ListTenantsResponseSchema, create(ListTenantsResponseSchema, { tenants: [
      { id: user.tenantId, name: 'International operations and logistics', slug: 'operations', role: 'owner', canSwitch: true },
      { id: crypto.randomUUID(), name: 'Other', slug: 'other', role: 'owner', canSwitch: true },
    ] }),
  )))
  await page.route('**/GetUpdateStatus', route => grpcSuccess(route, toBinary(
    GetUpdateStatusResponseSchema, create(GetUpdateStatusResponseSchema, {
      state: UpdateCheckState.SECURITY_UPDATE_AVAILABLE, releasesBehind: 12, hasSecurityUpdates: true,
    }),
  )))
  let logos: { logo?: Uint8Array, darkLogo?: Uint8Array } = {}
  const image = (data?: Uint8Array) => data && create(InstanceLogoSchema, { mimeType: 'image/png', data })
  await page.route('**/GetAppearanceDefaults', route => grpcSuccess(route, toBinary(
    GetAppearanceDefaultsResponseSchema, create(GetAppearanceDefaultsResponseSchema, {
      defaults: create(AppearanceDefaultsSchema, { lightScheme: 1, darkScheme: 1, cornerRadiusPx: 6 }),
      customSchemes: [customScheme('light'), customScheme('dark')],
      logo: image(logos.logo), darkLogo: image(logos.darkLogo),
    }),
  )))

  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill(admin.email)
  await page.getByLabel('Password', { exact: true }).fill(admin.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const nav = page.locator('header').getByRole('navigation', { name: 'Main navigation' })
  const labels = ['Flows', 'Library', 'Executions', 'Approvals', 'Chat', 'Tables', 'KV', 'Dashboards', 'AI', 'Credentials', 'Environments']
  await expect(nav.getByRole('link')).toHaveText(labels)
  await expect(nav.locator('[data-nav-separator]')).toHaveCount(3)

  const draw = (color: string) => page.evaluate((fill) => {
    const canvas = document.createElement('canvas')
    canvas.width = 1000
    canvas.height = 100
    const context = canvas.getContext('2d')
    if (!context) throw Error('Missing canvas')
    context.fillStyle = fill
    context.fillRect(0, 0, 1000, 100)
    return canvas.toDataURL().split(',')[1] ?? ''
  }, color).then((data) => new Uint8Array(Buffer.from(data, 'base64')))
  const custom = { logo: await draw('#204e9d'), darkLogo: await draw('#ffd400') }

  for (const variant of [{}, custom]) {
    logos = variant
    await page.reload()
    await expect(page.getByRole('link', { name: /Security update/ })).toBeVisible()
    if (variant === custom) await expect(page.locator('header img').first()).toHaveJSProperty('offsetWidth', 107)
    for (const width of [375, 768, 1024, 1279, 1280, 1440, 1920, 1280]) {
      await page.setViewportSize({ width, height: 800 })
      const layout = width < 1280 ? 'menu' : width === 1280 ? 'labels' : width === 1920 ? 'icons' : undefined
      await expect.poll(async () => {
        const { layout, expected, ...rest } = await measure(page)
        return { ...rest, matches: layout === expected }
      }, { message: `${width}px` }).toEqual({
        height: 48, pageOverflow: 0, controlsOverflow: 0, overlap: false, underlineOffset: 0, matches: true,
      })
      if (layout) expect((await measure(page)).layout, `${width}px`).toBe(layout)
      await expect(page.getByRole('button', { name: 'Open navigation' })).toHaveCount(width < 1280 ? 1 : 0)
      await expect(page.getByRole('button', { name: /Active tenant/ })).toHaveCount(width < 1280 ? 0 : 1)
    }
  }

  // The menu keeps the order, adds the account group and closes after navigation.
  await page.setViewportSize({ width: 1024, height: 800 })
  await page.getByRole('button', { name: 'Open navigation' }).click()
  const menu = page.getByRole('dialog', { name: 'Navigation' })
  await expect(menu.getByRole('link')).toHaveText([...labels, 'My profile', 'Admin settings', 'API tokens', 'MCP connections', 'Open-source licenses'])
  await expect(menu.locator('[data-nav-separator]')).toHaveCount(4)
  await menu.getByRole('link', { name: 'Dashboards', exact: true }).click()
  await expect(menu).toHaveCount(0)
  await expect(page).toHaveURL(/\/dashboards$/)

  await page.setViewportSize({ width: 1920, height: 800 })
  await expect.poll(async () => (await measure(page)).underlineOffset).toBe(0)
  const links = nav.getByRole('link')
  await page.locator('header a').first().focus()
  for (const [index, label] of labels.entries()) {
    await page.keyboard.press('Tab')
    await expect(links.nth(index), label).toBeFocused()
    await expect(links.nth(index), label).not.toHaveCSS('outline-style', 'none')
  }
  await page.keyboard.press('Tab')
  await expect(page.getByRole('link', { name: /Security update/ })).toBeFocused()
  await page.evaluate(() => { if (document.activeElement instanceof HTMLElement) document.activeElement.blur() })

  const header = page.locator('header')
  const logo = header.locator('img').first()
  const help = header.getByRole('link', { name: 'Help', exact: true })
  const lightLogo = await logo.getAttribute('src')
  for (const [mode, ids] of [
    ['light', ['default-light', 'tokyo-night-day', 'catppuccin-latte', 'solarized-light', 'modern-pulse-light', 'wormatia-light', `custom-${customId.light}`]],
    ['dark', ['default-dark', 'tokyo-night-night', 'catppuccin-frappe', 'catppuccin-macchiato', 'catppuccin-mocha', 'solarized-dark', 'modern-pulse-dark', 'wormatia-dark', `custom-${customId.dark}`]],
  ] as const) {
    for (const [index, id] of ids.entries()) {
      const radius = index % 2 ? 0 : 8
      await setAppearance(page, { mode, [`${mode}Scheme`]: id, radius })
      await expect(page.locator('html')).toHaveAttribute('data-scheme', id)
      if (radius) await expect(help).not.toHaveCSS('border-radius', '0px')
      else await expect(help).toHaveCSS('border-radius', '0px')
      for (const link of [links.first(), nav.locator('a[aria-current=page]')]) {
        await expect.poll(() => link.evaluate((element) => {
          const icon = element.querySelector('svg')
          return icon && getComputedStyle(icon).stroke === getComputedStyle(element).color
        }), { message: id }).toBe(true)
      }
      await expect.poll(async () => (await measure(page)).underlineOffset, { message: id }).toBe(0)
      if (process.env.HEADER_SCREENSHOTS) await header.screenshot({ path: `${process.env.HEADER_SCREENSHOTS}/${id}.png`, animations: 'disabled' })
    }
    if (mode === 'dark') expect(await logo.getAttribute('src')).not.toBe(lightLogo)
  }
  await expect(header).toHaveCSS('background-color', 'rgb(244, 244, 244)')
})
