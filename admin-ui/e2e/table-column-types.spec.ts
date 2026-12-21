import { createClient } from '@connectrpc/connect'
import { expect, test, type Locator, type Page } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { ColorSchemeMode, SystemService } from '../src/gen/wormation/v1/system_pb'
import { InternalColumnKind as Kind, TableService } from '../src/gen/wormation/v1/table_pb'
import { presets } from '../src/appearance/presets'
import { columnCategories, choiceLabel } from '../src/tables/columnTypes'
import { chooseColumnType } from './columns'
import { createTestTransport } from './transport'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }

async function setup(page: Page, baseURL: string | undefined, name: string) {
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const api = createClient(TableService, transport)
  const { schema } = await api.editTable({ change: { case: 'createName', value: name } }, auth)
  const table = schema?.table
  if (!table) throw new Error('Missing fixture')
  await page.goto(`/tables/${table.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const add = page.getByRole('button', { name: 'Add column', exact: true })
  const dialog = page.getByRole('dialog', { name: 'Add column' })
  const button = (label: string) => dialog.getByRole('button', { name: label, exact: true })
  const columns = async () => (await api.getTable({ tableId: table.id }, auth)).schema?.columns.map(({ spec }) => spec)
  return { transport, api, auth, table, add, dialog, button, columns }
}

/** Fails when the dialog, a panel or any control is clipped or needs scrolling. */
async function expectFits(page: Page, dialog: Locator) {
  await expect.poll(() => dialog.evaluate((root) => {
    const problems: string[] = []
    const frame = root.getBoundingClientRect()
    if (frame.top < 0 || frame.left < 0 || frame.bottom > innerHeight || frame.right > innerWidth) problems.push('dialog outside the viewport')
    for (const element of [root, ...root.querySelectorAll('*')]) {
      const style = getComputedStyle(element)
      const scrolls = element === root || /auto|scroll/.test(style.overflowX + style.overflowY)
      if (scrolls && !element.matches('input') && (element.scrollHeight > element.clientHeight + 1 || element.scrollWidth > element.clientWidth + 1)) {
        problems.push(`overflow in ${element.className.toString().slice(0, 60)} ${element.scrollWidth}x${element.scrollHeight} > ${element.clientWidth}x${element.clientHeight}`)
      }
      if (!element.matches('button, input')) continue
      const box = element.getBoundingClientRect()
      if (!box.width) continue
      if (box.top < frame.top || box.bottom > frame.bottom || box.left < frame.left || box.right > frame.right) problems.push(`clipped ${element.textContent || element.getAttribute('aria-label')}`)
      if (element.matches('button') && (element.scrollHeight > element.clientHeight + 1 || element.scrollWidth > element.clientWidth + 1)) problems.push(`text overflow in ${element.textContent}`)
    }
    return problems
  })).toEqual([])
}

test('finds column types by tab, alias and keyboard', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { api, auth, table, add, dialog, button, columns } = await setup(page, baseURL, 'Column types')

  await add.click()
  await expect(dialog.getByLabel('Name', { exact: true })).toBeFocused()
  await dialog.getByLabel('Name', { exact: true }).fill('Title')
  await page.keyboard.press('Enter')
  await expect(dialog).toHaveCount(0)
  await expect.poll(columns).toMatchObject([{ name: 'Title', kind: Kind.VARCHAR, length: 255 }])

  await add.click()
  await dialog.getByLabel('Name', { exact: true }).fill('Elapsed')
  await button('Change type').click()
  await expect(dialog.getByText('Choose a type for “Elapsed”.')).toBeVisible()
  await expect(button('Save')).toHaveCount(0)
  await dialog.getByRole('tab', { name: 'Date & time' }).click()
  await expect(dialog.getByRole('tabpanel', { name: 'Date & time' }).getByRole('button')).toHaveCount(5)
  await button('Duration').click()
  await expect(button('Change type')).toBeFocused()
  await button('Save').click()
  await expect(dialog).toHaveCount(0)

  // Keyboard only: search by alias, pick with Space, then save from the settings.
  await add.focus()
  await page.keyboard.press('Enter')
  await page.keyboard.type('Price')
  await page.keyboard.press('Tab')
  await expect(button('Change type')).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(dialog.getByLabel('Search all types')).toBeFocused()
  await page.keyboard.type(' EXACT ')
  await expect(dialog.getByRole('status')).toHaveText('1 matching type')
  await page.keyboard.press('Enter')
  await expect(dialog.getByLabel('Search all types')).toBeFocused()
  await page.keyboard.press('Tab')
  await page.keyboard.press('Tab')
  await expect(button('Decimal')).toBeFocused()
  await expect(button('Decimal')).toHaveAccessibleDescription(/Fixed precision and scale.*123456789012345\.6789/)
  await page.keyboard.press('Space')
  await expect(dialog.getByLabel('Precision')).toBeFocused()
  await dialog.getByLabel('Precision').fill('8')
  await dialog.getByLabel('Scale').fill('9')
  await page.keyboard.press('Enter')
  await expect(dialog.getByRole('alert')).toContainText('Scale must be a whole number from 0 to 8.')
  await expect(dialog.getByLabel('Scale')).toBeFocused()
  await dialog.getByLabel('Scale').fill('2')
  await page.keyboard.press('Enter')
  await expect.poll(columns).toMatchObject([
    { name: 'Title' }, { name: 'Elapsed', kind: Kind.DURATION },
    { name: 'Price', kind: Kind.DECIMAL, settings: { presentation: { case: 'decimal', value: { precision: 8, scale: 2 } } } },
  ])
  await expect(dialog).toHaveCount(0)

  // Escape backs out one level at a time and cancelling starts fresh next time.
  await add.click()
  await dialog.getByLabel('Name', { exact: true }).fill('Draft')
  await button('Change type').click()
  await dialog.getByRole('tab', { name: 'Links & data' }).click()
  await dialog.getByLabel('Search all types').fill('no such type')
  await expect(dialog.getByRole('status')).toHaveText('No matching types')
  await button('Clear search').click()
  await expect(dialog.getByRole('tab', { name: 'Links & data' })).toHaveAttribute('aria-selected', 'true')
  await page.keyboard.press('Escape')
  await expect(button('Change type')).toBeFocused()
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Draft')
  await expect(dialog.getByLabel('Maximum characters')).toHaveValue('255')
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await expect(add).toBeFocused()
  await add.click()
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('')

  // Yes / No and Checkbox stay in sync with the presentation setting.
  const typeCard = dialog.getByRole('group', { name: 'Column type' })
  await dialog.getByLabel('Name', { exact: true }).fill('Done')
  await chooseColumnType(dialog, 'Yes / No')
  await expect(typeCard).toContainText('Yes / No')
  await expect(typeCard.locator('svg')).toHaveClass(/toggle-left/)
  await dialog.getByRole('combobox', { name: 'Boolean presentation' }).click()
  await page.getByRole('option', { name: 'Checkbox' }).click()
  await expect(typeCard).toContainText('Checkbox')
  await expect(typeCard.locator('svg')).toHaveClass(/square-check/)
  await dialog.getByRole('button', { name: 'Choose color for Checkbox color' }).click()
  await expect(page.getByLabel('Custom color')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByLabel('Custom color')).toHaveCount(0)
  await expect(dialog.getByLabel('Checkbox color', { exact: true })).toBeVisible()

  // A failed table lookup stays inside the link settings and can be retried.
  await page.route('**/wormation.v1.TableService/ListTables', (route) => route.abort())
  await chooseColumnType(dialog, 'Link to table')
  await expect(dialog.getByRole('alert')).toContainText('Could not load tables')
  await expect(button('Save')).toBeDisabled()
  await page.unroute('**/wormation.v1.TableService/ListTables')
  await api.editTable({ change: { case: 'createName', value: 'Link target' } }, auth)
  await button('Retry').click()
  await dialog.getByRole('combobox', { name: 'Target table' }).click()
  await page.getByRole('option', { name: 'Link target' }).click()
  await expect(button('Save')).toBeEnabled()

  // Another editor changed the table: keep the draft and offer to reload.
  const { schema } = await api.getTable({ tableId: table.id }, auth)
  await api.editTable({ tableId: table.id, revision: schema?.table?.revision, change: { case: 'updateTable', value: { name: 'Renamed' } } }, auth)
  await button('Save').click()
  await expect(dialog.getByRole('alert')).toBeVisible()
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Done')
  await button('Reload table').click()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Renamed' })).toBeVisible()
})

for (const size of [{ width: 1280, height: 720 }, { width: 1024, height: 600 }, { width: 375, height: 667 }]) {
  test(`fits column creation in ${size.width}×${size.height}`, async ({ page, baseURL }) => {
    test.setTimeout(150_000)
    await page.setViewportSize(size)
    const wide = size.width >= 640
    const { add, dialog, button, columns } = await setup(page, baseURL, `Fit ${size.width}`)
    await add.click()
    await dialog.getByLabel('Name', { exact: true }).fill('A long column name that still leaves room for the type')
    await expectFits(page, dialog)

    await button('Change type').click()
    const next = button('Next page')
    for (const { label, types } of columnCategories) {
      if (wide) await dialog.getByRole('tab', { name: label }).click()
      else {
        await dialog.getByRole('combobox', { name: 'Type category' }).click()
        await page.getByRole('option', { name: label }).click()
      }
      await expectFits(page, dialog)
      for (const { choice } of types) {
        const option = button(choiceLabel(choice))
        while (!await option.count()) await next.click()
        await expect(option.locator('svg').first()).toBeVisible()
      }
      await expectFits(page, dialog)
    }
    await dialog.getByLabel('Search all types').fill('e')
    await expectFits(page, dialog)
    while (await next.isEnabled()) await next.click()
    await expectFits(page, dialog)

    // Icons survive the way from a search result into the details.
    for (const { choice } of columnCategories.flatMap(({ types }) => types)) {
      const label = choiceLabel(choice)
      if (await button('Change type').count()) await button('Change type').click()
      await dialog.getByLabel('Search all types').fill(label)
      const icon = await button(label).locator('svg').first().getAttribute('class')
      await button(label).click()
      await expectFits(page, dialog)
      if (!await button('Change type').count()) await button('Back').click()
      const card = dialog.getByRole('group', { name: 'Column type' })
      await expect(card).toContainText(label)
      expect(await card.locator('svg').getAttribute('class')).toBe(icon)
      await expectFits(page, dialog)
    }

    await chooseColumnType(dialog, 'Color')
    for (let i = 1; i <= 24; i++) {
      await button('Add swatch').click()
      await expect(dialog.getByLabel(`Swatch ${i} name`)).toBeFocused()
    }
    await expect(button('Add swatch')).toBeDisabled()
    await expectFits(page, dialog)

    if (!await button('Change type').count()) await button('Back').click()
    await chooseColumnType(dialog, 'Single select')
    for (let i = 1; i <= 100; i++) {
      await button('Add option').click()
      await expect(dialog.getByLabel(`Option ${i} label`)).toBeFocused()
      if (i !== 7) await page.keyboard.type(`Step ${i}`)
    }
    await expectFits(page, dialog)
    // Moving across a page boundary follows the option.
    const visible = dialog.getByLabel(/^Option \d+ label$/)
    const firstVisible = Number((await visible.first().getAttribute('aria-label'))?.match(/\d+/)?.[0])
    await button(`Move option ${firstVisible} up`).click()
    await expect(dialog.getByLabel(`Option ${firstVisible - 1} label`)).toHaveValue(`Step ${firstVisible}`)
    await expect(button(`Move option ${firstVisible - 1} up`)).toBeFocused()

    await button('Save').click()
    await expect(dialog.getByLabel('Option 7 label')).toBeFocused()
    await expect(dialog.getByRole('alert')).toContainText('Option 7: Enter a label.')
    await expectFits(page, dialog)
    await page.keyboard.type('Step 7')
    await button('Save').click()
    await expect(dialog).toHaveCount(0)
    const settings = (await columns())?.at(-1)?.settings?.presentation
    if (settings?.case !== 'singleSelect') throw new Error('Expected select options')
    expect(settings.value.options).toHaveLength(100)
    expect(settings.value.options[firstVisible - 2]).toMatchObject({ label: `Step ${firstVisible}`, key: `step_${firstVisible}` })
    expect(settings.value.options[6]).toMatchObject({ label: 'Step 7', key: 'step_7' })
  })
}

test('stays reachable at 200% zoom', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  // 1280×720 at 200% zoom.
  await page.setViewportSize({ width: 640, height: 360 })
  const { add, dialog, button } = await setup(page, baseURL, 'Zoomed')
  await add.click()
  await dialog.getByLabel('Name', { exact: true }).fill('Zoomed')
  for (const type of ['Rating', 'Checkbox', 'Decimal', 'Color', 'Single select']) {
    if (!await button('Change type').count()) await button('Back').click()
    await button('Change type').click()
    await expect(button('Back')).toBeInViewport({ ratio: 1 })
    await dialog.getByLabel('Search all types').fill(type)
    await button(type).click()
    await expect(button('Save')).toBeInViewport({ ratio: 1 })
  }
  await button('Add option').click()
  await dialog.getByLabel('Option 1 label').fill('Reachable')
  await expect(button('Save')).toBeInViewport({ ratio: 1 })
  await button('Save').click()
  await expect(dialog).toHaveCount(0)
})

test('keeps the edited option focused on resize and shows focus in every theme', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  await page.setViewportSize({ width: 1280, height: 720 })
  const { transport, auth, add, dialog, button } = await setup(page, baseURL, 'Themes')
  await add.click()
  await chooseColumnType(dialog, 'Multi-select')
  for (let i = 1; i <= 9; i++) await button('Add option').click()
  await page.keyboard.type('Kept')
  for (const size of [{ width: 375, height: 667 }, { width: 1024, height: 600 }, { width: 1280, height: 720 }]) {
    await page.setViewportSize(size)
    await expectFits(page, dialog)
    await expect(dialog.getByLabel('Option 9 label')).toBeFocused()
    await expect(dialog.getByLabel('Option 9 label')).toHaveValue('Kept')
  }

  async function expectVisibleFocus() {
    if (!await dialog.count()) await add.click()
    await button('Change type').click()
    await page.keyboard.press('Tab')
    await page.keyboard.press('Tab')
    await page.keyboard.press('Tab')
    const focused = dialog.locator('button:focus-visible')
    await expect(focused).toHaveCSS('outline-style', 'solid')
    const [outline, background] = await focused.evaluate((element) => [
      getComputedStyle(element).outlineColor, getComputedStyle(element.closest('[role=dialog]') ?? element).backgroundColor,
    ])
    expect(outline).not.toBe(background)
    const current = dialog.locator('[aria-current=true]')
    await expect(current).toHaveCount(1)
    expect(await current.evaluate((element) => getComputedStyle(element).borderColor)).not.toBe('rgba(0, 0, 0, 0)')
    await button('Back').click()
    return outline
  }
  await page.emulateMedia({ colorScheme: 'light' })
  const light = await expectVisibleFocus()
  await page.emulateMedia({ colorScheme: 'dark' })
  expect(await expectVisibleFocus()).not.toBe(light)
  const system = createClient(SystemService, transport)
  const { scheme } = await system.createCustomColorScheme({
    name: 'Column types', mode: ColorSchemeMode.DARK, tokens: { ...presets['default-dark'], ring: '#ffac61' },
  }, auth)
  if (!scheme) throw new Error('Missing custom color scheme')
  await page.evaluate((id) => localStorage.setItem('rustmation.appearance', JSON.stringify({
    mode: 'dark', darkScheme: `custom-${id}`,
  })), scheme.id)
  await page.reload()
  await expect(page.locator('html')).toHaveAttribute('data-scheme', `custom-${scheme.id}`)
  expect(await expectVisibleFocus()).toBe('rgb(255, 172, 97)')
  await system.deleteCustomColorScheme({ id: scheme.id }, auth)
})
