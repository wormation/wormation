import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'

const benchmark = process.env.PIN_BENCH
const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const rows = Array.from({ length: 100 }, (_, id) => ({ id, order: 'x'.repeat(634) }))
const pin = JSON.stringify({ main: rows })

for (const length of benchmark ? [1, 100] : [1]) {
  for (const mode of benchmark ? ['direct', 'indirect', 'control'] : ['direct', 'indirect']) {
    test(`pinned-load-input ${mode} prefix=${length}`, async ({ page, baseURL }) => {
      test.setTimeout(benchmark ? 600_000 : 60_000)
      const transport = createTestTransport(baseURL ?? '')
      const auth = createClient(AuthService, transport)
      const flows = createClient(FlowService, transport)
      const runs = createClient(RunService, transport)
      const { token } = await auth.login(account)
      const caller = { headers: { Authorization: `Bearer ${token}` } }
      const chain = [
        { id: 'start', type: 'trigger.start' },
        ...Array.from({ length }, (_, i) => ({ id: `upstream${i}`, type: 'core.noop' })),
        { id: 'orders', type: 'core.noop', pinDataJson: mode === 'control' ? '' : pin },
        ...mode === 'indirect' ? [{ id: 'live', type: 'core.noop' }] : [],
        { id: 'target', name: 'Normalize orders', type: 'core.set' },
        { id: 'later', type: 'core.noop' },
      ]
      const { flow } = await flows.saveFlow({ flow: {
        name: `Pinned input ${mode} ${length}`,
        nodes: chain.map((node, i) => ({ ...node, x: Math.max(0, i - chain.length + 5) * 240, y: 120 })),
        edges: chain.slice(1).map((node, i) => ({ from: chain[i]?.id, to: node.id })),
      } }, caller)
      if (!flow) throw Error('Missing fixture')
      await page.goto(`/flows/${flow.id}`)
      await page.getByLabel('Email', { exact: true }).fill(account.email)
      await page.getByLabel('Password', { exact: true }).fill(account.password)
      await page.getByRole('button', { name: 'Sign in', exact: true }).click()
      await page.locator('.rm-node').filter({ hasText: 'Normalize orders' }).locator('.node-tile').dblclick({ force: true })
      const input = page.getByRole('region', { name: 'Input', exact: true })
      const button = input.getByRole('button', { name: /^(Load|Refresh) input$/ })
      let jobs = 0
      let runRequests = 0
      page.on('request', request => {
        if (request.url().endsWith('/StartRun')) jobs++
        if (request.url().includes('/wormation.v1.RunService/')) runRequests++
      })
      const local = mode === 'direct' && benchmark !== 'before'
      const samples: number[] = []
      if (local) {
        // Direct pins supply the input as soon as the node opens.
        await expect(input).toContainText('Pinned')
        await input.getByTitle('Insert, drag or copy $json.order', { exact: true }).waitFor()
        await expect(button).toHaveCount(0)
      }
      for (let i = 0; i < (local ? 0 : benchmark ? 51 : 1); i++) {
        const response = page.waitForResponse('**/GetNodeData')
        await button.waitFor()
        const start = await button.evaluate(element => {
          if (!(element instanceof HTMLButtonElement) || element.disabled) throw Error('Load unavailable')
          const now = performance.now()
          element.click()
          return now
        })
        await response
        if (mode !== 'control') await input.getByTitle('Insert, drag or copy $json.order', { exact: true }).waitFor()
        const end = await page.evaluate(() => new Promise<number>(resolve => requestAnimationFrame(() => resolve(performance.now()))))
        if (i) samples.push(end - start)
        await expect(button).toBeEnabled()
      }
      const history = (await runs.listRuns({ flowId: flow.id }, caller)).runs
      const last = history[0] && (await runs.getRun({ runId: history[0].id }, caller)).state
      const steps = last?.nodes.filter(n => n.status === 'succeeded').map(n => n.nodeId) ?? []
      if (benchmark) {
        samples.sort((a, b) => a - b)
        console.log({ mode, length, bytes: pin.length, p50: samples[24], p95: samples[47], jobsPerLoad: jobs / 51,
          upstream: steps.filter(id => id.startsWith('upstream')).length, live: steps.includes('live') ? 1 : 0 })
        return
      }
      expect(jobs).toBe(local ? 0 : 1)
      if (local) expect(runRequests).toBe(0)
      expect(steps.sort()).toEqual(local ? [] : ['live', 'orders'])
      await input.getByTitle('Insert, drag or copy $json.order', { exact: true })
        .dragTo(page.getByRole('button', { name: 'Add field', exact: true }))
      await expect(page.getByPlaceholder('field.path')).toHaveValue('order')
      await page.getByRole('button', { name: 'Test this node', exact: true }).click()
      await expect.poll(async () => (await runs.listRuns({ flowId: flow.id }, caller)).runs.length).toBe(local ? 1 : 2)
      const [tested] = (await runs.listRuns({ flowId: flow.id }, caller)).runs
      if (!tested) throw Error('Expected a test run')
      await expect.poll(async () => (await runs.getRun({ runId: tested.id }, caller)).state?.run?.status).toBe('succeeded')
      const state = (await runs.getRun({ runId: tested.id }, caller)).state
      expect(state?.nodes.map(n => n.nodeId).sort()).toEqual(local ? ['orders', 'target'] : ['live', 'orders', 'target'])
      expect(state?.nodes.find(n => n.nodeId === 'target')?.itemCounts.main).toBe(100n)
      if (!local) return
      await page.getByRole('tab', { name: 'Output', exact: true }).click()
      await page.getByLabel('Search data').fill('no match')
      await page.getByRole('button', { name: 'Pin output', exact: true }).click()
      const target = page.locator('.rm-node').filter({ hasText: 'Normalize orders' })
      const badge = target.getByRole('button', { name: 'Pinned', exact: true })
      await expect(badge).toHaveCount(1)
      const edit = async () => {
        await page.getByRole('button', { name: 'More pin actions' }).click()
        await page.getByRole('menuitem', { name: 'Edit pinned data' }).click()
      }
      await edit()
      const dialog = page.getByRole('dialog', { name: /Edit pinned data/ })
      await expect(dialog).toContainText('100 items')
      await dialog.getByRole('textbox').fill('[null]')
      await dialog.getByText('Save pinned data').click()
      await expect(dialog.getByRole('alert')).toContainText('array of objects')
      await dialog.getByRole('textbox').fill('[{"order":"sample"}]')
      await dialog.getByText('Save pinned data').click()
      await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
      await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
      await page.reload()
      await badge.click()
      const output = page.getByRole('tabpanel', { name: 'Output' })
      await expect(output.getByRole('cell', { name: 'sample' })).toBeVisible()
      await edit()
      await expect(dialog.getByRole('textbox')).toHaveValue(/sample/)
      await dialog.getByRole('button', { name: 'Cancel' }).click()
      await output.locator('[data-pin-toggle]').click()
      await expect(badge).toHaveCount(0)
      const canvas = page.getByRole('region', { name: 'Flow canvas' })
      await canvas.press('ControlOrMeta+z')
      await expect(badge).toHaveCount(1)
      await canvas.press('ControlOrMeta+Shift+z')
      await expect(badge).toHaveCount(0)
    })
  }
}
