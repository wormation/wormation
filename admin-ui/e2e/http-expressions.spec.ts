import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { createTestTransport } from './transport'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const example = [
  { filter: 'city', term: 'A&B', region: 'EU', id: 42 },
  { filter: 'country', term: 'DE', region: 'US', id: 7 },
]

async function open(page: Page, id: string, email = account.email) {
  await page.goto(`/flows/${id}`)
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('.rm-node').filter({ hasText: 'HTTP Request' }).locator('.node-tile').dblclick()
}

for (const method of ['keyboard', 'drag']) {
  test(`HTTP Request maps query and header cells by ${method}`, async ({ page, browser, baseURL }) => {
    test.setTimeout(60000)
    if (!baseURL) throw Error('Missing fixture URL')
    await page.setViewportSize({ width: 1440, height: 1000 })
    const transport = createTestTransport(baseURL)
    const { token } = await createClient(AuthService, transport).login(account)
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const flows = createClient(FlowService, transport)
    const config = {
      url: 'https://example.invalid/',
      query: [{ name: 'old', value: '{{ $json.id }}' }],
      headers: [{ name: '', value: '' }],
    }
    const { flow } = await flows.saveFlow({ flow: {
      name: `HTTP pairs ${method}`,
      nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'sample', type: 'core.noop', x: 220, pinDataJson: JSON.stringify({ main: example }) },
        { id: 'http', type: 'core.http', x: 440, configJson: JSON.stringify(config) },
      ],
      edges: [{ from: 'start', to: 'sample' }, { from: 'sample', to: 'http' }],
    } }, caller)
    if (!flow) throw Error('Missing flow')
    let runs = 0
    page.on('request', request => { if (request.url().endsWith('/StartRun')) runs++ })
    await open(page, flow.id)
    const cell = (name: string) => page.getByRole('group', { name, exact: true })
    const expression = (name: string) => cell(name).locator('.cm-content')
    await expect(expression('Query parameters 1 Value')).toHaveText('{{ $json.id }}')
    await page.getByRole('button', { name: 'Add Query parameters' }).click()
    for (const [name, field, prefix] of [
      ['Query parameters 2 Name', 'filter', ''], ['Query parameters 2 Value', 'term', ''],
      ['Headers 1 Name', 'region', 'X-Region-'], ['Headers 1 Value', 'id', 'order-'],
    ] as const) {
      const target = cell(name).getByRole('textbox')
      await target.fill(prefix)
      const input = page.getByTitle(`Insert, drag or copy $json.${field}`, { exact: true })
      if (method === 'drag') await input.dragTo(target)
      else await input.press('Enter')
      await expect(expression(name)).toHaveText(`${prefix}{{ $json.${field} }}`)
    }
    await page.getByRole('button', { name: 'Remove Query parameters 1' }).click()
    await expect(expression('Query parameters 1 Name')).toHaveText('{{ $json.filter }}')
    const headers = cell('Headers')
    for (const [index, result] of ['order-42', 'order-7'].entries()) {
      if (index) {
        await headers.getByRole('combobox').click()
        await page.getByRole('option', { name: 'Item 2' }).click()
      }
      await cell('Headers 1 Value').getByRole('button', { name: 'Expand expression and preview' }).click()
      const dialog = page.getByRole('dialog', { name: 'Edit expression' })
      await expect(dialog).toContainText(result)
      await dialog.getByRole('button', { name: 'Apply expression', exact: true }).click()
    }
    expect(runs).toBe(0)
    for (const label of ['Headers', 'Query parameters']) {
      const mode = cell(`${label} value mode`)
      await mode.getByRole('button', { name: 'Expression', exact: true }).click()
      await expect(cell(label)).toHaveCount(0)
      const array = page.locator(`.cm-content[aria-label="${label}"]`)
      await array.fill('{{ $json.rows }}')
      await expect(array).toHaveText('{{ $json.rows }}')
      await mode.getByRole('button', { name: 'Plain', exact: true }).click()
      await expect(expression(`${label} 1 Value`)).toBeVisible()
    }
    await page.getByRole('button', { name: 'Add Headers' }).click()
    await cell('Headers 2 Name').getByRole('textbox').fill('X-Literal')
    await cell('Headers 2 Value').getByRole('textbox').fill('{{ $json.id }}')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    const { flow: saved } = await flows.getFlow({ id: flow.id }, caller)
    const json = saved?.nodes.find(n => n.id === 'http')?.configJson
    expect(JSON.parse(json ?? '{}')).toEqual({
      url: config.url,
      query: [{ name: '{{ $json.filter }}', value: '{{ $json.term }}' }],
      headers: [
        { name: 'X-Region-{{ $json.region }}', value: 'order-{{ $json.id }}' },
        { name: 'X-Literal', value: '{{ ("{{ $json.id }}") }}' },
      ],
    })
    await page.reload()
    await page.locator('.rm-node').filter({ hasText: 'HTTP Request' }).locator('.node-tile').dblclick()
    await expect(expression('Headers 1 Value')).toHaveText('order-{{ $json.id }}')
    await expect(cell('Headers 2 Value').getByRole('textbox')).toHaveValue('{{ $json.id }}')
    await page.getByRole('button', { name: 'Expand node details' }).click()
    await page.setViewportSize({ width: 390, height: 844 })
    await expect(headers).toBeVisible()
    await expect.poll(() => headers.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1)
    if (method === 'drag') return
    const team = createClient(TeamService, transport)
    const email = 'http-pairs-viewer@example.test'
    const invite = await team.invite({ email, role: 'viewer' }, caller)
    await team.redeemInvitation({ token: invite.token, displayName: 'HTTP viewer', password: account.password })
    const viewer = await browser.newPage()
    try {
      await open(viewer, flow.id, email)
      const group = viewer.getByRole('group', { name: 'Headers', exact: true })
      await expect(group).toContainText('order-{{ $json.id }}')
      await expect(group.getByRole('button')).toHaveCount(0)
      await expect(group.getByRole('textbox').first()).not.toBeEditable()
    } finally {
      await viewer.close()
    }
  })
}
