import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { readFile } from 'node:fs/promises'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { createTestTransport } from './transport'

// Needs the disposable LDAP server of smoke flow 70.
test('search an LDAP directory', async ({ page, baseURL }) => {
  const port = process.env.E2E_LDAP_PORT
  test.skip(!port)
  if (!baseURL || !port) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const name = 'Node Smoke Tests · LDAP fixture'

  await page.goto('/credentials')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'New credential' }).first().click()
  const dialog = page.getByRole('dialog', { name: 'New credential' })
  await dialog.getByLabel('Name', { exact: true }).fill(name)
  await dialog.getByRole('combobox', { name: 'Type' }).click()
  await page.getByRole('option', { name: 'LDAP', exact: true }).click()
  await dialog.getByLabel('Host', { exact: true }).fill('127.0.0.1')
  await dialog.getByLabel('Port').fill(port)
  await dialog.getByLabel('Bind DN').fill('cn=reader,dc=example,dc=test')
  await dialog.getByLabel('Base DN').fill('dc=example,dc=test')
  await expect(dialog.getByRole('combobox', { name: 'Security' })).toContainText('LDAPS (default)')
  await dialog.getByRole('combobox', { name: 'Security' }).click()
  await page.getByRole('option', { name: 'None (unencrypted)' }).click()
  await expect(dialog.getByText('The password and results can be read in transit.', { exact: false })).toBeVisible()
  // A name without a password could sign in anonymously.
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog.getByText('`password` is required', { exact: false })).toBeVisible()
  await dialog.getByLabel('Password', { exact: true }).fill('fixture-password')
  await dialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(dialog.getByRole('status')).toContainText('Connection test passed')
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog).toHaveCount(0)
  const { credentials } = await createClient(CredentialService, transport).listCredentials({}, caller)
  const credential = credentials.find(entry => entry.name === name)
  if (!credential) throw new Error('Expected an LDAP credential')

  const file = new URL('../../examples/node-smoke-tests/70-ldap.json', import.meta.url)
  const bundle = JSON.parse(await readFile(file, 'utf8')) as { flows: { definition: { edges: { from: string, to: string }[], nodes: { id: string, name: string, type: string, config: object }[] } }[] }
  const definition = bundle.flows[0]?.definition
  if (!definition) throw new Error('Expected smoke flow 70')
  const bound = JSON.parse(JSON.stringify(definition.nodes).replaceAll('rustmation:credential:0', credential.id)) as typeof definition.nodes
  const { flow } = await flows.saveFlow({ flow: {
    name: 'LDAP search', settings: { dataPolicy: DataPolicy.FULL }, edges: definition.edges,
    nodes: bound.map((node, index) => ({
      id: node.id, name: node.name, type: node.type, x: index * 300, y: 0, configJson: JSON.stringify(node.config),
    })),
  } }, caller)
  if (!flow) throw new Error('Expected a flow')
  const { runId } = await runs.startRun({ flowId: flow.id, inputJson: '{}' }, caller)
  await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toMatch(/succeeded|failed/)
  const output = async (nodeId: string) => JSON.parse((await runs.getNodeData({ runId, nodeId, side: DataSide.OUTPUT }, caller)).itemsJson) as unknown
  expect(await output('person')).toEqual([{ dn: 'uid=zoe,dc=example,dc=test', attributes: { cn: ['Zoë Müller'], mail: ['zoe@example.test'] } }])
  expect(await output('groups')).toEqual([{ dn: 'cn=approvers,dc=example,dc=test', attributes: { cn: ['approvers'] } }])

  await page.goto(`/flows/${flow.id}`)
  const node = page.locator('.rm-node').filter({ hasText: 'Find their groups' }).locator('.node-tile')
  await node.dblclick()
  await expect(page.getByText('Values match literally.', { exact: false })).toBeVisible()
  await expect(page.getByLabel('Value 1')).toHaveValue('{{ $json.dn }}')
  await page.getByRole('textbox', { name: 'Filter', exact: true }).fill('(&(objectClass=groupOfNames)(member=:person))')
  await page.getByRole('button', { name: 'Remove', exact: true }).click()
  await page.getByRole('button', { name: 'Add Filter values' }).click()
  await page.getByLabel('Name 1').fill('person')
  await page.getByLabel('Value 1').fill('{{ $json.dn }}')
  await page.getByRole('textbox', { name: 'Attributes' }).fill('cn, description')
  await page.getByRole('combobox', { name: 'Scope' }).click()
  await page.getByRole('option', { name: 'One level below the base' }).click()
  await page.screenshot({ path: '../target/browser-smoke/ldap-node.png' })
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node.dblclick()
  await expect(page.getByRole('textbox', { name: 'Attributes' })).toHaveValue('cn, description')
  const saved = (await flows.getFlow({ id: flow.id }, caller)).flow
  expect(JSON.parse(saved?.nodes.find(entry => entry.id === 'groups')?.configJson ?? '{}')).toMatchObject({
    scope: 'oneLevel', attributes: 'cn, description', filter: '(&(objectClass=groupOfNames)(member=:person))', filterValues: [{ name: 'person', value: '{{ $json.dn }}' }],
  })
  // Run what the form saved.
  const again = await runs.startRun({ flowId: flow.id, inputJson: '{}' }, caller)
  await expect.poll(async () => (await runs.getRun({ runId: again.runId }, caller)).state?.run?.status).toBe('succeeded')
  const groups = await runs.getNodeData({ runId: again.runId, nodeId: 'groups', side: DataSide.OUTPUT }, caller)
  expect(JSON.parse(groups.itemsJson)).toEqual([{ dn: 'cn=approvers,dc=example,dc=test', attributes: { cn: ['approvers'] } }])
})
