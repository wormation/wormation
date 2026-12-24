import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { chooseFlowAction } from './flowActions'
import { createTestTransport } from './transport'

const credentials = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const tile = (page: Page, id: string) => page.locator(`.vue-flow__node[data-id="${id}"]`)
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })

test('change a node ID with its references, undo it and run the draft', async ({ page, baseURL }) => {
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(credentials)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Node IDs',
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'http1', type: 'core.noop', x: 260 },
      { id: 'set1', type: 'core.set', x: 530, configJson: JSON.stringify({ assignments: [
        { name: 'copy', value: "{{ $('http1').item.value }}" },
        { name: 'broken', value: 'http1' },
      ] }) },
    ],
    edges: [{ from: 'start', to: 'http1' }, { from: 'http1', to: 'set1' }],
  } }, caller)
  if (!flow) throw Error('Missing flow')

  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(credentials.email)
  await page.getByLabel('Password', { exact: true }).fill(credentials.password)
  await button(page, 'Sign in').click()
  await expect(tile(page, 'http1')).toBeVisible()
  await tile(page, 'http1').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Set breakpoint' }).click()
  await tile(page, 'http1').dblclick()
  await button(page, 'Expand node details').click()

  await button(page, 'Change node ID…').press('Enter')
  const dialog = page.getByRole('dialog', { name: 'Change node ID' })
  const field = dialog.getByLabel('New ID')
  await expect(field).toBeFocused()
  await field.fill('set1')
  await expect(dialog.getByRole('alert')).toHaveText('Another node already uses set1.')
  await expect(dialog.getByRole('button', { name: 'Change ID' })).toBeDisabled()
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
  await expect(button(page, 'Restore sidebar')).toBeVisible()
  await expect(button(page, 'Change node ID…')).toBeFocused()

  await page.keyboard.press('Enter')
  await field.fill('createCampaign')
  await expect(dialog).toContainText('Updates 2 connections and 1 field.')
  await expect(dialog).toContainText('Check these yourself')
  await expect(dialog).toContainText('set1 · assignments.1.value')
  await field.press('Enter')
  await expect(dialog).toBeHidden()
  await expect(button(page, 'Restore sidebar')).toBeVisible()
  await expect(page.getByRole('group', { name: 'Node ID' })).toContainText('createCampaign')
  await button(page, 'Restore sidebar').click()
  await expect(tile(page, 'createCampaign')).toBeVisible()
  await expect(tile(page, 'http1')).toHaveCount(0)
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)

  const marked = async (id: string) => {
    await tile(page, id).click({ button: 'right' })
    await expect(page.getByRole('menuitem', { name: 'Remove breakpoint' })).toBeVisible()
    await page.keyboard.press('Escape')
  }
  await marked('createCampaign')
  await button(page, 'Undo').click()
  await expect(tile(page, 'http1')).toBeVisible()
  await expect(page.getByRole('group', { name: 'Node ID' })).toContainText('http1')
  await expect(button(page, 'Undo')).toBeDisabled()
  await marked('http1')
  await button(page, 'Redo').click()
  await expect(page.getByRole('group', { name: 'Node ID' })).toContainText('createCampaign')
  await marked('createCampaign')
  await tile(page, 'createCampaign').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Remove breakpoint' }).click()

  // Another node can take over the old ID without sharing the open details.
  await page.getByRole('tab', { name: 'Settings', exact: true }).click()
  await tile(page, 'set1').click()
  await button(page, 'Change node ID…').click()
  await field.fill('http1')
  await dialog.getByRole('button', { name: 'Change ID' }).click()
  await expect(dialog).toBeHidden()
  await tile(page, 'createCampaign').click()
  await page.getByRole('tab', { name: 'Settings', exact: true }).click()
  await tile(page, 'http1').click()
  await expect(page.getByRole('tab', { name: 'Parameters', exact: true })).toHaveAttribute('aria-selected', 'true')
  await button(page, 'Undo').click()
  await expect(tile(page, 'set1')).toBeVisible()

  await chooseFlowAction(page, 'Run input…')
  const input = page.getByRole('dialog', { name: 'Run input' })
  await input.getByLabel('Run input JSON').fill('{"value":"kept"}')
  await input.getByRole('button', { name: 'Execute', exact: true }).click()
  await expect(tile(page, 'set1').getByRole('img', { name: 'succeeded' })).toBeVisible()
  await button(page, 'Save draft*').click()
  await expect(button(page, 'Save draft')).toBeVisible()
  const { flow: saved } = await flows.getFlow({ id: flow.id }, caller)
  expect(saved?.nodes.map(node => node.id)).toEqual(['start', 'createCampaign', 'set1'])
  expect(JSON.parse(saved?.nodes[2]?.configJson ?? '{}').assignments[0].value).toBe("{{ $('createCampaign').item.value }}")
  expect(saved?.edges.map(edge => [edge.from, edge.to])).toEqual([['start', 'createCampaign'], ['createCampaign', 'set1']])
})
