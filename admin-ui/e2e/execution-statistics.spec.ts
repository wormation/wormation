import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { createTestTransport } from './transport'

test.use({ trace: 'off' })
test('statistics share fixed bounds across gRPC and MCP, recover from request failure and show empty dates', async ({ page, baseURL, request }) => {
  const transport = createTestTransport(baseURL ?? '')
  const auth = createClient(AuthService, transport)
  const runs = createClient(RunService, transport)
  const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const login = await auth.login(admin)
  const session = { headers: { Authorization: `Bearer ${login.token}` } }
  const grant = await auth.issueApiToken({ name: 'Statistics check', scopes: ['runs:read'] }, session)
  const headers = { Authorization: `Bearer ${grant.token}` }
  const bounds = { from: '2024-02-29T23:55:00Z', to: '2024-03-01T00:05:00Z' }
  try {
    const data = await runs.getExecutionStatistics(bounds, { headers })
    const response = await request.post('/mcp', {
      headers: { ...headers, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
      data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'get_execution_statistics', arguments: bounds } },
    })
    expect(await response.json()).toMatchObject({ result: { structuredContent: {
      interval_seconds: data.intervalSeconds, summary: { total: Number(data.summary?.total) },
      days: data.days.map(d => ({ from: new Date(d.from).toISOString().replace('.000Z', 'Z'), summary: { failed: Number(d.summary?.failed) } })),
    } } })
  } finally {
    await auth.revokeApiToken({ id: grant.metadata?.id }, session)
  }
  await page.route('**/wormation.v1.RunService/GetExecutionStatistics', route => route.abort(), { times: 1 })
  await page.goto(`/executions/statistics?period=custom&${new URLSearchParams(bounds)}`)
  await page.getByLabel('Email', { exact: true }).fill(admin.email)
  await page.getByLabel('Password', { exact: true }).fill(admin.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(page.getByText('No executions match these filters.')).toBeVisible()
  await page.addStyleTag({ content: ':root { --primary: #3651a5; --ring: #6543ad; --muted: #dce5fc; }' })
  await expect(page.getByRole('heading', { name: 'February 2024' })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'March 2024' })).toBeVisible()
  await page.getByRole('button', { name: 'This month' }).press('Enter')
  await expect(page.getByRole('button', { name: 'Next month' })).toBeDisabled()
})
