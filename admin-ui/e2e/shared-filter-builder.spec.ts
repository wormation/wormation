import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { createClient } from '@connectrpc/connect'
import { chooseFlowAction } from './flowActions'
import { createTestTransport } from './transport'
import { expect, test, type Page, type Route } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import {
  BeginDatabaseCatalogRequestSchema, BeginDatabaseCatalogResponseSchema, CredentialService, GetDatabaseCatalogResponseSchema,
} from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const start = { id: 'start', type: 'trigger.start', configJson: '{}', x: 0, y: 0 }

async function openFlow(page: Page, id: string) {
  await page.goto(`/flows/${id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
}

function node(page: Page, name: string) {
  return page.getByRole('region', { name: 'Flow canvas' }).locator('.rm-node')
    .filter({ has: page.getByText(name, { exact: true }) }).locator('.node-tile')
}

async function setOperator(page: Page, label: string, value: string) {
  await page.getByRole('combobox', { name: `${label} operator`, exact: true }).click()
  await page.getByRole('option', { name: value, exact: true }).click()
}

function catalogResponse(route: Route, message: Uint8Array) {
  const header = Buffer.alloc(5)
  header.writeUInt32BE(message.length, 1)
  const trailers = Buffer.from('grpc-status: 0\r\n')
  const trailerHeader = Buffer.alloc(5, 0)
  trailerHeader[0] = 128
  trailerHeader.writeUInt32BE(trailers.length, 1)
  return route.fulfill({
    contentType: 'application/grpc-web+proto',
    body: Buffer.concat([header, message, trailerHeader, trailers]),
  })
}

test('choose typed operations and preserve selection and conversion across reload', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser stack URL')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const config = { conditions: { combinator: 'and', conditions: [
    { left: '{{ $json.line_count }}', operator: 'stringEquals', right: '4' },
  ] } }
  const { flow } = await createClient(FlowService, transport).saveFlow({
    flow: { name: 'Typed conditions', nodes: [start, { id: 'filter', type: 'core.filter', x: 290, configJson: JSON.stringify(config) }],
      edges: [{ from: 'start', to: 'filter' }] },
  }, { headers: { Authorization: `Bearer ${token}` } })
  if (!flow) throw new Error('Missing filter')
  await openFlow(page, flow.id)
  await node(page, 'Filter').dblclick()
  await page.getByRole('button', { name: 'String, is equal to' }).click()
  const search = page.getByLabel('Search types and operations')
  await search.fill('number is greater than')
  await search.press('Enter')
  await page.getByRole('switch', { name: /Convert types/ }).click()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node(page, 'Filter').dblclick()
  await expect(page.getByRole('switch', { name: /Convert types/ })).toBeChecked()
  const picker = page.getByRole('button', { name: 'Number, is greater than', exact: true })
  await picker.click()
  await expect(page.getByRole('button', { name: 'Number', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await search.press('ArrowDown')
  await expect(page.getByRole('option', { selected: true })).toHaveText('is greater than')
  await search.press('Escape')
  await expect(picker).toBeFocused()
  await page.setViewportSize({ width: 390, height: 720 })
  await picker.click()
  await page.getByRole('button', { name: 'Number', exact: true }).click()
  await page.getByRole('button', { name: 'Object', exact: true }).click()
  await expect(page.getByRole('option')).toHaveCount(4)
  await page.getByRole('option', { name: 'is empty', exact: true }).click()
  await expect(page.getByLabel('Condition 1 right value', { exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Object, is empty' }).click()
  await search.fill('length greater')
  await search.press('Enter')
  await expect(page.getByLabel('Condition 1 right value', { exact: true })).toHaveValue('4')
})

test('build and run a grouped Filter, and inspect If and Switch conditions', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser stack URL')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const flat = { combinator: 'and', conditions: [{ left: '{{ $json.priority }}', operator: 'gt', right: '2' }] }
  const { flow } = await flows.saveFlow({
    flow: {
      name: 'Grouped workflow filter',
      nodes: [
        start,
        { id: 'filter', type: 'core.filter', configJson: JSON.stringify({ conditions: flat }), x: 260, y: 0 },
        { id: 'if', type: 'core.if', configJson: JSON.stringify({ conditions: flat }), x: 260, y: 145 },
        { id: 'switch', type: 'core.switch', configJson: JSON.stringify({ rules: [{ name: 'Priority rule', conditions: flat }] }), x: 550, y: 0 },
      ],
      edges: [{ from: 'start', to: 'filter' }, { from: 'start', to: 'if' }, { from: 'filter', to: 'switch' }],
    },
  }, auth)
  if (!flow) throw new Error('Expected the saved flow')
  await openFlow(page, flow.id)
  await node(page, 'If').dblclick()
  await expect(page.getByRole('group', { name: 'Conditions', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save draft*', exact: true })).toHaveCount(0)
  await node(page, 'Switch').dblclick()
  await expect(page.getByPlaceholder('Rule 1', { exact: true })).toHaveValue('Priority rule')
  await expect(page.getByRole('group', { name: 'Rule 1 conditions', exact: true })).toBeVisible()

  await node(page, 'Filter').dblclick()
  await page.getByRole('button', { name: 'Add group', exact: true }).press('Enter')
  const group = page.getByRole('group', { name: 'Filter group 2', exact: true })
  await group.getByText('Any (OR)', { exact: true }).press('Enter')
  for (const [label, operator, value] of [['Condition 2.1', 'starts with', 'open'], ['Condition 2.2', 'ends with', 'review']]) {
    await group.getByRole('button', { name: 'Add condition', exact: true }).press('Enter')
    await group.getByRole('textbox', { name: `${label} left value`, exact: true }).fill('{{ $json.status }}')
    await group.getByRole('button', { name: 'String, is equal to' }).click()
    const search = page.getByLabel('Search types and operations')
    await search.fill(`string ${operator}`)
    await search.press('Enter')
    await group.getByRole('textbox', { name: `${label} right value`, exact: true }).fill(value)
  }
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node(page, 'Filter').dblclick()
  await expect(group.getByRole('textbox', { name: 'Condition 2.2 right value' })).toHaveValue('review')
  await expect(page.getByRole('button', { name: 'Automatic (legacy): >' })).toBeVisible()

  await chooseFlowAction(page, 'Run input…')
  const input = page.getByRole('dialog', { name: 'Run input' })
  await input.getByLabel('Run input JSON').fill(JSON.stringify([
    { status: 'open incident', priority: 4 }, { status: 'needs review', priority: 3 },
    { status: 'open low', priority: 1 }, { status: 'closed', priority: 5 },
  ]))
  await input.getByRole('button', { name: 'Execute', exact: true }).click()
  await page.getByRole('tab', { name: 'Output', exact: true }).click()
  const output = page.getByRole('tabpanel', { name: 'Output', exact: true })
  await expect(output.getByRole('cell', { name: 'open incident', exact: true })).toBeVisible()
  await expect(output.getByRole('cell', { name: 'needs review', exact: true })).toBeVisible()
  await expect(output.getByRole('cell', { name: 'open low', exact: true })).toHaveCount(0)
  await expect(output.getByRole('cell', { name: 'closed', exact: true })).toHaveCount(0)
})

for (const [kind, name, credentialType] of [
  ['postgres', 'PostgreSQL', 'postgres'],
  ['mariadb', 'MariaDB', 'mysql'],
  ['mysql', 'MySQL', 'mysql'],
]) {
  test(`save and reopen nested Select Rows filters in ${name}`, async ({ page, baseURL }) => {
    if (!baseURL) throw new Error('Expected the browser stack URL')
    const transport = createTestTransport(baseURL)
    const { token } = await createClient(AuthService, transport).login(account)
    const auth = { headers: { Authorization: `Bearer ${token}` } }
    const credentials = createClient(CredentialService, transport)
    const flows = createClient(FlowService, transport)
    const { credential } = await credentials.createCredential({
      name: `${name} filter editor`,
      type: credentialType,
      fields: { host: '127.0.0.1', username: 'fixture', password: 'fixture', database: 'orders' },
    }, auth)
    if (!credential) throw new Error('Expected the test credential')
    const namespace = kind === 'postgres' ? 'public' : 'orders'
    const { flow } = await flows.saveFlow({
      flow: {
        name: `${name} grouped Select Rows`,
        nodes: [
          start,
          { id: 'select', type: `integration.${kind}`, x: 260, y: 0, configJson: JSON.stringify({
            operation: 'select', credential: credential.id, namespace,
            relation: 'requests', filters: [{ column: 'archived_at', operator: 'isNull' }],
          }) },
        ],
        edges: [{ from: 'start', to: 'select' }],
      },
    }, auth)
    if (!flow) throw new Error('Expected the saved flow')
    await openFlow(page, flow.id)
    await node(page, name).dblclick()
    const filters = page.getByRole('group', { name: 'Filters', exact: true })
    await expect(filters.getByRole('button', { name: 'Condition 1 column', exact: true })).toHaveText('archived_at')
    await expect(page.getByRole('button', { name: 'Save draft*', exact: true })).toHaveCount(0)
    let catalogAvailable = true
    await page.route('**/wormation.v1.CredentialService/BeginDatabaseCatalog', (route) => {
      const request = route.request().postDataBuffer()
      if (!request) throw new Error('Expected a database catalog request')
      expect(fromBinary(BeginDatabaseCatalogRequestSchema, request.subarray(5))).toMatchObject({
        credentialId: credential.id, namespace, relation: 'requests',
      })
      return catalogResponse(route, toBinary(BeginDatabaseCatalogResponseSchema, create(BeginDatabaseCatalogResponseSchema, {
        jobId: 'column-fixture',
      })))
    })
    await page.route('**/wormation.v1.CredentialService/GetDatabaseCatalog', (route) => {
      const result = catalogAvailable
        ? { status: 'succeeded', names: ['archived_at', 'status'] }
        : { status: 'failed', error: 'Catalog unavailable' }
      return catalogResponse(route, toBinary(GetDatabaseCatalogResponseSchema, create(GetDatabaseCatalogResponseSchema, result)))
    })
    await filters.getByRole('button', { name: 'Add group', exact: true }).press('Enter')
    const group = filters.getByRole('group', { name: 'Filter group 2', exact: true })
    await group.getByText('Any (OR)', { exact: true }).press('Enter')
    for (const [label, operator] of [['Condition 2.1', 'Equals'], ['Condition 2.2', 'In list']]) {
      await group.getByRole('button', { name: 'Add condition', exact: true }).click()
      const column = group.getByRole('button', { name: `${label} column`, exact: true })
      await column.press('Enter')
      const picker = page.getByRole('dialog', { name: `${label} column`, exact: true })
      await expect(picker).toBeVisible()
      if (catalogAvailable) {
        await picker.getByRole('button', { name: 'status', exact: true }).click()
        catalogAvailable = false
      } else {
        await expect(picker.getByRole('status')).toHaveText('Catalog unavailable')
        await picker.getByText('Enter column name manually', { exact: true }).click()
        const manual = picker.getByRole('textbox', { name: `${label} column`, exact: true })
        await manual.fill('status')
        await manual.press('Enter')
      }
      await expect(column).toHaveText('status')
      await setOperator(page, label, operator)
    }
    const firstValue = group.getByRole('textbox', { name: 'Condition 2.1 value', exact: true })
    await expect(firstValue).toHaveValue('')
    await firstValue.fill("O'Reilly")
    await firstValue.press('Tab')
    await expect(firstValue).toHaveValue("O'Reilly")
    await group.getByRole('group', { name: 'Condition 2.1 value value mode' })
      .getByRole('button', { name: 'Expression', exact: true }).click()
    await firstValue.fill('{{ $json.status }}')
    const list = group.getByRole('textbox', { name: 'Condition 2.2 value', exact: true })
    await list.fill('["review","queued"]')
    await list.press('Tab')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    await page.reload()
    await node(page, name).dblclick()
    await expect(firstValue).toHaveText('{{ $json.status }}')
    await expect(list).toHaveValue('["review","queued"]')
    const mode = page.getByRole('group', { name: 'Filters value mode', exact: true })
    await mode.getByRole('button', { name: 'Expression', exact: true }).click()
    await page.getByRole('textbox', { name: 'Filters', exact: true }).fill('{{ $json.filters }}')
    await expect(group).toHaveCount(0)
    await mode.getByRole('button', { name: 'Plain', exact: true }).click()
    await expect(list).toHaveValue('["review","queued"]')
  })
}
