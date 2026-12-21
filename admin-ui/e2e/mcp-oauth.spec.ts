import { createHash, randomBytes } from 'node:crypto'
import { expect, test } from '@playwright/test'

const inspect = [
  'get_management_context', 'list_flows', 'list_flow_folders', 'list_flow_icon_choices',
  'list_flow_subflows', 'get_flow', 'list_node_types', 'get_flow_authoring_guide',
  'search_documentation', 'find_flow_examples', 'get_flow_example', 'describe_node_type',
  'preview_mapping', 'preview_document', 'preview_log', 'validate_flow',
].sort()
const edit = [...inspect, 'create_flow', 'patch_flow', 'update_flow_tags'].sort()

function tokens(value: unknown) {
  if (!value || typeof value !== 'object'
    || !('access_token' in value) || typeof value.access_token !== 'string'
    || !('refresh_token' in value) || typeof value.refresh_token !== 'string'
    || !('expires_in' in value) || value.expires_in !== 3600) throw Error('Expected renewable one-hour access')
  return { access: value.access_token, refresh: value.refresh_token }
}

// Keep authorization codes and transient tokens out of Playwright traces.
test.use({ trace: 'off' })
test('authorize an agent, edit a draft, restrict and revoke access', async ({ page, request, baseURL }) => {
  const challenge = await request.post('/mcp')
  expect(challenge.status()).toBe(401)
  expect(challenge.headers()['www-authenticate']).toContain('oauth-protected-resource/mcp')
  const metadata: unknown = await (await request.get('/.well-known/oauth-protected-resource/mcp')).json()
  if (!metadata || typeof metadata !== 'object' || !('resource' in metadata) || typeof metadata.resource !== 'string') throw Error('Missing resource')
  expect(metadata).toMatchObject({ scopes_supported: expect.arrayContaining(['flows:read', 'flows:write']) })
  const resource = metadata.resource
  const discovery: unknown = await (await request.get('/.well-known/oauth-authorization-server')).json()
  expect(discovery).toMatchObject({ grant_types_supported: ['authorization_code', 'refresh_token'] })
  const redirect = `${baseURL}/test-agent/callback`
  await page.route(`${redirect}*`, route => route.fulfill({ contentType: 'text/plain', body: 'Approved' }))
  const registered: unknown = await (await request.post('/oauth/register', {
    data: { client_name: 'Coding agent', redirect_uris: [redirect], token_endpoint_auth_method: 'none' },
  })).json()
  if (!registered || typeof registered !== 'object' || !('client_id' in registered) || typeof registered.client_id !== 'string') throw Error('Registration failed')
  expect(registered).toMatchObject({ grant_types: ['authorization_code', 'refresh_token'] })
  const client = { client_id: registered.client_id, resource, redirect_uri: redirect }
  const verifier = randomBytes(32).toString('base64url')
  const query = new URLSearchParams({
    ...client, response_type: 'code', state: 'test-state', code_challenge_method: 'S256',
    code_challenge: createHash('sha256').update(verifier).digest('base64url'), scope: 'flows:read flows:write',
  })
  await page.goto(`/oauth/authorize?${query}`)
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const selected = () => page.locator('input[type=checkbox]:checked').evaluateAll(inputs => inputs.map(i => i.getAttribute('name')).sort())
  await expect(page.getByText(/30 days from approval/)).toBeVisible()
  await page.getByRole('button', { name: 'Edit drafts' }).click()
  expect(await selected()).toEqual(edit)
  await page.getByRole('button', { name: 'Inspect flows' }).click()
  expect(await selected()).toEqual(inspect)
  await page.getByRole('button', { name: 'Edit drafts' }).click()
  await page.getByRole('button', { name: /^Authorize/ }).click()
  await page.waitForURL(`${redirect}*`)
  const callback = new URL(page.url()).searchParams
  expect(callback.get('state')).toEqual('test-state')
  const form = { ...client, grant_type: 'authorization_code', code: callback.get('code') ?? '', code_verifier: verifier }
  const token = tokens(await (await request.post('/oauth/token', { form })).json())
  expect((await request.post('/oauth/token', { form })).status()).toBe(400)
  const headers = { Authorization: `Bearer ${token.access}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' }
  const call = (name: string, args: Record<string, unknown>) => request.post('/mcp', {
    headers, data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } },
  })
  const created: unknown = await (await call('create_flow', { name: 'Agent draft' })).json()
  if (!created || typeof created !== 'object' || !('result' in created) || !created.result || typeof created.result !== 'object'
    || !('structuredContent' in created.result)) throw Error('Creation failed')
  const flow = created.result.structuredContent
  if (!flow || typeof flow !== 'object' || !('id' in flow) || typeof flow.id !== 'string' || !('draft_version' in flow)) throw Error('Missing draft')
  const patch = { id: flow.id, expected_draft_version: flow.draft_version, operations: [{ op: 'rename', name: 'Agent edit' }] }
  expect(await (await call('patch_flow', patch)).json()).toMatchObject({ result: { structuredContent: { name: 'Agent edit' } } })
  await page.goto(`/flows/${flow.id}`)
  await expect(page.getByRole('textbox', { name: 'Flow name' })).toHaveValue('Agent edit')
  await page.goto('/api-tokens')
  // Other smoke tests can leave manual tokens on the shared account.
  await expect(page.getByText('No API tokens yet').or(page.locator('tbody tr').first())).toBeVisible()
  await expect(page.getByText('MCP OAuth: Coding agent')).toHaveCount(0)
  await page.getByRole('link', { name: 'MCP connections (OAuth 2.0)' }).click()
  await page.getByText('Client setup examples').click()
  await page.getByRole('combobox', { name: 'OAuth client' }).click()
  await page.getByRole('option', { name: 'OpenAI Codex' }).click()
  await expect(page.locator('.code-snippet')).toContainText(`oauth_resource = "${resource}"`)
  await page.getByRole('checkbox', { name: /^patch_flow/ }).uncheck()
  await page.getByRole('button', { name: 'Save restrictions' }).click()
  await page.getByRole('button', { name: 'Remove access' }).click()
  await expect(page.getByText('Tool access updated')).toBeVisible()
  expect(await (await call('patch_flow', patch)).json()).toMatchObject({ error: { message: expect.stringContaining('Tool unavailable') } })
  const renew = (refresh: string, extra: Record<string, string> = {}) => request.post('/oauth/token', {
    form: { grant_type: 'refresh_token', client_id: client.client_id, refresh_token: refresh, ...extra },
  })
  expect(await (await renew(token.refresh, { resource: 'https://other.example/mcp' })).json()).toEqual({ error: 'invalid_target' })
  expect(await (await renew(token.refresh, { scope: 'flows:read flows:write admin' })).json()).toEqual({ error: 'invalid_scope' })
  const response = await renew(token.refresh, { scope: 'flows:write flows:read', resource })
  expect(response.headers()['cache-control']).toBe('no-store')
  const rotated = tokens(await response.json())
  expect((await call('get_flow', { id: flow.id })).status()).toBe(401)
  headers.Authorization = `Bearer ${rotated.access}`
  expect(await (await call('patch_flow', patch)).json()).toMatchObject({ error: { message: expect.stringContaining('Tool unavailable') } })
  expect((await call('get_flow', { id: flow.id })).status()).toBe(200)
  await page.getByRole('button', { name: 'Revoke', exact: true }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Revoke' }).click()
  await expect(page.getByText('Connection revoked')).toBeVisible()
  expect((await call('get_flow', { id: flow.id })).status()).toBe(401)
  expect(await (await renew(rotated.refresh)).json()).toEqual({ error: 'invalid_grant' })
  await page.goto(`/oauth/authorize?${query}`)
  await expect(page.locator('[name=patch_flow]')).not.toBeChecked()
  await expect(page.locator('[name=create_flow]')).toBeChecked()
  await page.getByRole('button', { name: 'Deny' }).click()
  await page.waitForURL(`${redirect}*`)
  expect(new URL(page.url()).searchParams.get('error')).toBe('access_denied')
  query.delete('scope')
  await page.goto(`/oauth/authorize?${query}`)
  await expect(page.getByRole('button', { name: 'Edit drafts' })).toBeDisabled()
  await expect(page.locator('[name=patch_flow]')).toHaveCount(0)
  await page.getByRole('button', { name: /^Authorize/ }).click()
  await page.waitForURL(`${redirect}*`)
  const readForm = { ...form, code: new URL(page.url()).searchParams.get('code') ?? '' }
  const read = tokens(await (await request.post('/oauth/token', { form: readForm })).json())
  const next = tokens(await (await renew(read.refresh)).json())
  const denied = await request.post('/mcp', {
    headers: { ...headers, Authorization: `Bearer ${next.access}`, 'Mcp-Method': 'tools/call', 'Mcp-Name': 'create_flow' },
    data: { jsonrpc: '2.0', id: 2, method: 'tools/call', params: { name: 'create_flow', arguments: { name: 'Denied' } } },
  })
  expect(denied.status()).toBe(403)
  expect(denied.headers()['www-authenticate']).toContain('flows:write')
  expect(await (await renew(read.refresh)).json()).toEqual({ error: 'invalid_grant' })
  expect(await (await renew(next.refresh)).json()).toEqual({ error: 'invalid_grant' })
  headers.Authorization = `Bearer ${next.access}`
  expect((await call('get_flow', { id: flow.id })).status()).toBe(401)
})
