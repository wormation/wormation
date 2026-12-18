import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import {
  BeginDatabaseCatalogRequestSchema, BeginDatabaseCatalogResponseSchema, CredentialService,
  GetDatabaseCatalogRequestSchema, GetDatabaseCatalogResponseSchema,
} from '../src/gen/wormation/v1/credential_pb'
import { grpcSuccess } from './grpc'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'

for (const [kind, name] of [['postgres', 'PostgreSQL'], ['mysql', 'MySQL'], ['mariadb', 'MariaDB']] as const) {
  test(`write and bind SQL in ${name}`, async ({ page, baseURL }) => {
    if (!baseURL) throw new Error('Missing fixture URL')
    const transport = createTestTransport(baseURL)
    const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
    const { token } = await createClient(AuthService, transport).login(account)
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const flows = createClient(FlowService, transport)
    const runs = createClient(RunService, transport)
    const port = process.env[`E2E_${kind.toUpperCase()}_PORT`]
    const pg = kind === 'postgres'
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: `${name} SQL test`, type: pg ? 'postgres' : 'mysql',
      fields: { host: '127.0.0.1', port: port || '12345', database: 'orders', username: 'fixture', password: 'fixture', tls: 'disable' },
    }, caller)
    const config = { credential: credential?.id, operation: 'query', sql: 'SELECT 1', sqlVersion: 1, sqlMode: 'once', parameters: ['{{ $json.value }}'], extra: 'preserve' }
    const { flow } = await flows.saveFlow({ flow: {
      name: `Edit SQL ${name}`, nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' },
        { id: 'db', type: `integration.${kind}`, x: 290, configJson: JSON.stringify(config) }], edges: [{ from: 'start', to: 'db' }],
    } }, caller)
    if (!flow) throw new Error('Missing test flow')
    await page.emulateMedia({ colorScheme: pg ? 'dark' : 'light' })
    await page.goto(`/flows/${flow.id}`)
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.locator('.rm-node').filter({ hasText: name }).locator('.node-tile').dblclick()
    const opener = page.getByRole('button', { name: 'Expand editor' })
    await page.route('**/wormation.v1.CredentialService/BeginDatabaseCatalog', route => {
      const request = fromBinary(BeginDatabaseCatalogRequestSchema, route.request().postDataBuffer()?.subarray(5) ?? new Uint8Array())
      const jobId = request.relation ? 'columns' : request.namespace ? 'tables' : 'schemas'
      return grpcSuccess(route, toBinary(BeginDatabaseCatalogResponseSchema, create(BeginDatabaseCatalogResponseSchema, { jobId })))
    })
    await page.route('**/wormation.v1.CredentialService/GetDatabaseCatalog', route => {
      const { jobId } = fromBinary(GetDatabaseCatalogRequestSchema, route.request().postDataBuffer()?.subarray(5) ?? new Uint8Array())
      return grpcSuccess(route, toBinary(GetDatabaseCatalogResponseSchema, create(GetDatabaseCatalogResponseSchema, {
        status: 'succeeded', names: jobId === 'columns' ? ['customer_id'] : jobId === 'tables' ? ['or"`der']
          : pg ? ['odd.name'] : ['archive', 'orders'],
      })))
    })
    await opener.press('Enter')
    const dialog = page.getByRole('dialog', { name: `${name} SQL` })
    const sql = dialog.locator('.cm-content')
    const relation = dialog.getByRole('treeitem').filter({ hasText: 'or"`der' })
    const browse = dialog.getByText('Browse schema')
    await expect(relation).toBeVisible()
    await expect(sql).toBeFocused()
    await expect(dialog.getByRole('textbox', { name: /^Search/ })).toHaveCount(0)
    await dialog.getByRole('button', { name: /^Search tables in/ }).click()
    const search = dialog.getByRole('textbox', { name: /^Search tables in/ })
    await expect(search).toBeFocused()
    await search.press('Escape')
    await expect(search).toHaveCount(0)
    await expect(dialog).toBeVisible()
    await browse.click()
    await dialog.getByText('Cancel', { exact: true }).click()
    await opener.press('Enter')
    await expect(browse).toHaveAttribute('aria-expanded', 'false')
    await browse.click()
    await expect(relation).toBeVisible()
    await dialog.getByText('Cancel', { exact: true }).click()
    await page.setViewportSize({ width: 390, height: 844 })
    await opener.press('Enter')
    await expect(browse).toHaveAttribute('aria-expanded', 'false')
    await sql.press('ControlOrMeta+a')
    await page.keyboard.insertText('SEL')
    await sql.press('Control+Space')
    await expect(dialog.getByRole('option').first()).toBeVisible()
    await sql.press('Escape')
    await expect(dialog).toBeVisible()
    await browse.press('Enter')
    await expect(dialog.getByText('Apply to node')).toBeInViewport()
    await relation.click()
    await sql.press('ControlOrMeta+a')
    await dialog.getByRole('button', { name: 'Insert', exact: true }).click()
    const quoted = pg ? '"odd.name"."or""`der"' : '`orders`.`or"``der`'
    await expect(sql).toHaveText(quoted)
    await sql.press('ControlOrMeta+z')
    await expect(sql).toHaveText('SEL')
    await page.setViewportSize({ width: 1100, height: 650 })
    await relation.press('ArrowRight')
    const column = dialog.getByRole('treeitem').filter({ hasText: 'customer_id' })
    await expect(column).toBeVisible()
    await browse.click()
    await browse.click()
    await expect(column).toBeVisible()
    await dialog.getByRole('button', { name: 'Refresh schema browser' }).click()
    await expect(column).toBeVisible()
    await expect(sql).toHaveText('SEL')
    await sql.press('ControlOrMeta+a')
    await page.keyboard.insertText('-- long wrapped comment '.repeat(400) + '\nSELECT  FROM ')
    await sql.press('Shift+ArrowLeft')
    const line = sql.locator('.cm-line').last()
    await relation.hover()
    await page.mouse.down()
    await line.hover({ position: { x: 180, y: 8 } })
    await line.hover({ position: { x: 200, y: 8 } })
    const marker = dialog.locator('.cm-dropCursor')
    await expect(marker).toBeInViewport()
    await expect(marker).toHaveCSS('width', '3px')
    await page.mouse.up()
    await expect(marker).toHaveCount(0)
    await expect(line).toHaveText(`SELECT  FROM ${quoted}`)
    await sql.press('ControlOrMeta+z')
    await expect(line).toHaveText('SELECT  FROM ')
    await sql.press(process.platform === 'darwin' ? 'Meta+Shift+z' : 'Control+y')
    await expect(line).toHaveText(`SELECT  FROM ${quoted}`)
    const gap = await line.evaluate(element => {
      const range = document.createRange()
      const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT)
      let offset = 7
      while (walker.nextNode()) {
        const node = walker.currentNode
        const length = node.textContent?.length ?? 0
        if (offset <= length) {
          range.setStart(node, offset)
          range.collapse(true)
          return range.getBoundingClientRect().left - element.getBoundingClientRect().left
        }
        offset -= length
      }
      throw new Error('Missing SELECT gap')
    })
    await column.dragTo(line, { targetPosition: { x: gap, y: 8 } })
    const statement = `SELECT ${pg ? '"customer_id"' : '`customer_id`'} FROM ${quoted}`
    await expect(line).toHaveText(statement)
    await column.dragTo(dialog.getByText('Browse schema'))
    await expect(line).toHaveText(statement)
    await line.evaluate(element => {
      const dataTransfer = new DataTransfer()
      dataTransfer.setData('text/plain', ' LIMIT 1')
      const { right, top } = element.getBoundingClientRect()
      element.dispatchEvent(new DragEvent('drop', {
        bubbles: true, cancelable: true, dataTransfer, clientX: right - 10, clientY: top + 8,
      }))
    })
    await expect(line).toHaveText(`${statement} LIMIT 1`)
    await dialog.getByText('Cancel', { exact: true }).click()
    await opener.press('Enter')
    await expect(sql).toHaveText('SELECT 1')
    const example = pg ? 'SELECT $1::text AS value' : 'SELECT ? AS value'
    await sql.press('ControlOrMeta+a')
    await page.keyboard.insertText(example)
    const execute = dialog.getByRole('button', { name: 'Execute', exact: true })
    const input = dialog.getByLabel('Test input', { exact: true })
    await input.fill('[]')
    await expect(execute).toBeDisabled()
    await input.fill('{"value":"editor sample"}')
    await execute.click()
    const results = dialog.getByRole('region', { name: 'SQL results' })
    if (port) {
      await expect(results.getByText('editor sample', { exact: true })).toBeVisible({ timeout: 15000 })
      await input.fill('{"value":"second sample"}')
      await expect(results).toContainText('changed since execution')
      await execute.click()
      await expect(results.getByText('second sample', { exact: true })).toBeVisible({ timeout: 15000 })
    } else {
      await expect(results.getByRole('alert')).toBeVisible({ timeout: 15000 })
    }
    await expect(execute).toBeEnabled()
    await dialog.getByText('Cancel', { exact: true }).click()
    await opener.press('Enter')
    await expect(sql).toHaveText('SELECT 1')
    await sql.press('ControlOrMeta+a')
    await page.keyboard.insertText(example)
    await dialog.getByText('Apply to node').press('Enter')
    await expect(opener).toBeFocused()
    await page.setViewportSize({ width: 1440, height: 900 })
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    const { flow: saved } = await flows.getFlow({ id: flow.id }, caller)
    const db = saved?.nodes.find(n => n.id === 'db')
    if (!saved || !db) throw new Error('Missing SQL node')
    expect(JSON.parse(db.configJson)).toMatchObject({ ...config, sql: example })
    if (!port) return
    async function run() {
      const { runId } = await runs.startRun({ flowId: flow?.id, draft: saved, inputJson: '{"value":"sample"}' }, caller)
      await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 10000 }).toBe('succeeded')
      return JSON.parse((await runs.getNodeData({ runId, nodeId: 'db', side: DataSide.OUTPUT }, caller)).itemsJson)
    }
    expect(await run()).toEqual([{ value: 'sample' }])
    db.configJson = JSON.stringify({ ...config, operation: 'execute', sql: `INSERT INTO sample_rows (label) VALUES (${pg ? '$1' : '?'})` })
    expect(await run()).toEqual([{ rowsAffected: 1 }])
  })
}
