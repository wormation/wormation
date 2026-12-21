import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService, OnError } from '../src/gen/wormation/v1/flow_pb'
import { TableService } from '../src/gen/wormation/v1/table_pb'
import { createTestTransport } from './transport'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const legacy = process.env.E2E_VERSIONED === '0'

for (const pinnedOnly of [false, true]) {
  test(`Internal Table pagination upgrade and undo, pin only: ${pinnedOnly}`, async ({ page, baseURL }) => {
    const transport = createTestTransport(baseURL ?? '')
    const { token } = await createClient(AuthService, transport).login(account)
    const auth = { headers: { Authorization: `Bearer ${token}` } }
    const flows = createClient(FlowService, transport)
    const { schema } = await createClient(TableService, transport).editTable({
      change: { case: 'createName', value: `Cursor source ${pinnedOnly}` },
    }, auth)
    const cursor = pinnedOnly ? undefined : '{{ $json.nextCursor }}'
    const { flow } = await flows.saveFlow({ flow: {
      name: `Cursor fixture ${pinnedOnly}`,
      nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'read', type: 'core.internal_table', x: 260, configJson: JSON.stringify({ tableId: schema?.table?.id, cursor }),
          pinDataJson: JSON.stringify({ page: [{ hasMore: false }], main: [{ id: 1 }] }) },
        { id: 'next', type: 'core.noop', x: 540 },
      ],
      edges: [{ from: 'start', to: 'read' }, { from: 'read', fromPort: pinnedOnly ? 'main' : 'page', to: 'next' }],
    } }, auth)
    if (!flow) throw Error('Missing fixture')
    await page.goto(`/flows/${flow.id}`)
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const tile = page.locator('.rm-node').filter({ hasText: 'Internal Table' }).locator('.node-tile')
    await tile.dblclick()
    const toggle = page.getByRole('switch', { name: 'Paginate results' })
    await expect(toggle).toBeChecked()
    await expect(toggle).toBeDisabled()
    const upgrade = page.getByText('Preview upgrade to v3')
    if (legacy) {
      await expect(upgrade).toHaveCount(0)
      await expect(page.getByText(/only legacy operations/)).toBeVisible()
      return
    }
    const cancel = page.getByRole('button', { name: 'Cancel', exact: true })
    await upgrade.click()
    await expect(page.getByText(/Enable Paginate results to preserve/)).toBeVisible()
    await cancel.click()
    await expect(toggle).toBeDisabled()
    await upgrade.click()
    await page.getByRole('button', { name: 'Upgrade draft' }).click()
    await expect(toggle).toBeEnabled()
    await toggle.click()
    await expect(page.getByText(/Pinned output: page/)).toBeVisible()
    if (!pinnedOnly) await expect(page.getByText(/page → next/)).toBeVisible()
    await cancel.click()
    await expect(toggle).toBeChecked()
    await toggle.click()
    await page.getByRole('button', { name: 'Apply change' }).click()
    await expect(toggle).not.toBeChecked()
    await expect(page.getByLabel('Page cursor or expression')).toHaveCount(0)
    await page.getByRole('region', { name: 'Flow canvas' }).press('ControlOrMeta+z')
    await expect(toggle).toBeChecked()
    await expect(page.getByLabel('Page cursor or expression')).toHaveValue(cursor ?? '')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    const saved = (await flows.getFlow({ id: flow.id }, auth)).flow
    const read = saved?.nodes.find(n => n.id === 'read')
    expect(read?.behaviorVersion).toBe(3)
    expect(JSON.parse(read?.pinDataJson ?? '{}')).toHaveProperty('page')
    expect(saved?.edges).toHaveLength(2)
    await page.reload()
    await tile.dblclick()
    await expect(toggle).toBeChecked()
    const chooseExists = async () => {
      await page.getByRole('combobox', { name: 'Internal table operation' }).click()
      await page.getByRole('option', { name: 'Row Exists', exact: true }).click()
    }
    await chooseExists()
    await expect(page.getByText(/Pinned output: main/)).toBeVisible()
    await cancel.click()
    await expect(toggle).toBeChecked()
    await chooseExists()
    await page.getByRole('button', { name: 'Apply change' }).click()
    await expect(toggle).toHaveCount(0)
    await expect(page.getByLabel('Limit', { exact: true })).toHaveCount(0)
    await page.getByRole('region', { name: 'Flow canvas' }).press('ControlOrMeta+z')
    await expect(toggle).toBeChecked()
    if (pinnedOnly) {
      const endpoint = '**/wormation.v1.FlowService/InspectNodePorts'
      await page.route(endpoint, async route => {
        if (route.request().postData()?.includes('false')) await route.abort()
        else await route.continue()
      })
      await toggle.click()
      await expect(page.getByText('Could not inspect node ports', { exact: true })).toBeVisible()
      await expect(toggle).toBeChecked()
      await page.unroute(endpoint)
      let release = () => {}
      const blocked = new Promise<void>(resolve => { release = resolve })
      const pending = page.waitForRequest(request => request.url().endsWith('/InspectNodePorts')
        && !!request.postData()?.includes('false'))
      await page.route(endpoint, async route => {
        if (route.request().postData()?.includes('false')) {
          await blocked
        }
        await route.continue()
      })
      await toggle.click()
      await pending
      await page.getByLabel('Limit', { exact: true }).fill('15')
      const completed = page.waitForResponse(response => response.url().endsWith('/InspectNodePorts')
        && !!response.request().postData()?.includes('false'))
      release()
      await completed
      await expect(toggle).toBeChecked()
      await expect(page.getByRole('alertdialog')).toHaveCount(0)
    }
  })
}

for (const driver of ['postgres', 'mysql', 'mariadb']) {
  for (const exists of [true, false]) {
    test(`${driver} confirm and undo ${exists ? 'Row Exists' : 'Select Rows'} transition`, async ({ page, baseURL }) => {
      test.skip(legacy, 'Requires v2')
      const transport = createTestTransport(baseURL ?? '')
      const { token } = await createClient(AuthService, transport).login(account)
      const auth = { headers: { Authorization: `Bearer ${token}` } }
      const flows = createClient(FlowService, transport)
      const ports = exists ? ['true', 'false', 'error'] : ['main', 'page', 'error']
      const { credential } = await createClient(CredentialService, transport).createCredential({
        name: `Edit ${driver} ${exists}`, type: driver === 'postgres' ? 'postgres' : 'mysql',
        fields: { host: '127.0.0.1', port: '1', database: 'orders', username: 'fixture', password: 'fixture' },
      }, auth)
      const { flow } = await flows.saveFlow({ flow: {
        name: `Edit ${driver} ${exists}`,
        nodes: [
          { id: 'start', type: 'trigger.start' },
          { id: 'db', name: 'Read records', type: `integration.${driver}`, behaviorVersion: 2, x: 240,
            configJson: JSON.stringify({ credential: credential?.id, operation: exists ? 'exists' : 'select', pagination: true, namespace: 'public', relation: 'orders' }),
            settings: { onError: OnError.ERROR_OUTPUT } },
          ...ports.map((p, i) => ({ id: `out-${p}`, type: 'core.noop', x: 520, y: i * 160 })),
        ],
        edges: [{ from: 'start', to: 'db' }, ...ports.map(p => ({ from: 'db', fromPort: p, to: `out-${p}` }))],
      } }, auth)
      if (!flow) throw Error('Missing fixture')
      await page.goto(`/flows/${flow.id}`)
      await page.getByLabel('Email', { exact: true }).fill(account.email)
      await page.getByLabel('Password', { exact: true }).fill(account.password)
      await page.getByRole('button', { name: 'Sign in', exact: true }).click()
      await page.locator('.rm-node').filter({ hasText: 'Read records' }).locator('.node-tile').dblclick()
      const operation = page.locator('#db-operation')
      const target = exists ? 'Select Rows' : 'Row Exists'
      await operation.click()
      await page.getByRole('option', { name: target, exact: true }).click()
      const dialog = page.getByRole('alertdialog')
      for (const p of ports.slice(0, 2)) await expect(dialog).toContainText(`${p} → out-${p}`)
      await expect(dialog).not.toContainText('out-error')
      await page.getByRole('button', { name: 'Apply change' }).click()
      await expect(operation).toContainText(target)
      await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
      await page.getByRole('region', { name: 'Flow canvas' }).press('ControlOrMeta+z')
      await expect(operation).toContainText(exists ? 'Row Exists' : 'Select Rows')
      await expect(page.locator('.vue-flow__edge')).toHaveCount(4)
    })
  }
}
