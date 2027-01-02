import { createHash, randomBytes } from 'node:crypto'
import { expect, test } from '@playwright/test'

const inspect = [
  'get_management_context', 'list_flows', 'list_flow_folders', 'list_flow_icon_choices',
  'list_flow_subflows', 'get_flow', 'get_data_flow_map', 'list_schedules', 'list_node_types', 'get_flow_authoring_guide',
  'search_documentation', 'find_flow_examples', 'get_flow_example', 'describe_node_type',
  'preview_mapping', 'preview_document', 'preview_log', 'validate_flow',
].sort()
const previousEdit = [...inspect, 'create_flow', 'patch_flow', 'update_flow_tags'].sort()
const edit = [...previousEdit, 'compile_grpc_definition'].sort()
const runs = ['list_runs', 'list_executions', 'get_execution_statistics', 'get_run', 'list_run_trace', 'list_run_logs', 'get_node_data']
const allScopes = ['flows:read', 'flows:write', 'flows:purge', 'runs:read', 'runs:execute',
  'credentials:read', 'admin', 'tables:read', 'tables:write', 'tables:manage', 'dashboards:read', 'dashboards:write', 'kv:read', 'kv:write', 'environment-variables:write']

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
  expect(metadata).toMatchObject({ scopes_supported: expect.arrayContaining(allScopes) })
  const resource = metadata.resource
  const discovery: unknown = await (await request.get('/.well-known/oauth-authorization-server')).json()
  expect(discovery).toMatchObject({ grant_types_supported: ['authorization_code', 'refresh_token'], scopes_supported: expect.arrayContaining(allScopes) })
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
  const selected = () => page.locator('.tools input:checked').evaluateAll(inputs => inputs.map(i => i.getAttribute('name')).sort())
  await expect(page.getByText(/30 days from approval/)).toBeVisible()
  await expect(page.getByRole('button', { name: 'Admin', exact: true })).toBeDisabled()
  await expect(page.locator('[name=set_environment_variable]')).toHaveCount(0)
  expect(await selected()).toEqual(inspect)
  await page.getByRole('button', { name: 'Edit drafts' }).click()
  expect(await selected()).toEqual(edit)
  await page.getByRole('button', { name: 'Inspect flows' }).click()
  expect(await selected()).toEqual(inspect)
  await page.getByRole('button', { name: 'Edit drafts' }).click()
  await page.locator('[name=compile_grpc_definition]').uncheck()
  expect(await selected()).toEqual(previousEdit)
  await page.getByRole('button', { name: /^Authorize/ }).click()
  await page.waitForURL(`${redirect}*`)
  const callback = new URL(page.url()).searchParams
  expect(callback.get('state')).toEqual('test-state')
  const form = { ...client, grant_type: 'authorization_code', code: callback.get('code') ?? '', code_verifier: verifier }
  const token = tokens(await (await request.post('/oauth/token', { form })).json())
  await page.goto(`/oauth/authorize?${query}`)
  expect(await selected()).toEqual(previousEdit)
  expect((await request.post('/oauth/token', { form })).status()).toBe(400)
  const headers = { Authorization: `Bearer ${token.access}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' }
  const call = (name: string, args: Record<string, unknown>) => request.post('/mcp', {
    headers, data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } },
  })
  for (const name of ['discard_package_draft', 'list_package_deployments', 'review_package_update', 'update_package', 'get_kv_key', 'set_kv_key', 'clear_node_cache']) {
    expect(await (await call(name, {})).json()).toMatchObject({ result: { isError: true, content: [{ text: expect.stringContaining('Tool unavailable') }] } })
  }
  expect(await (await call('get_data_flow_map', {})).json()).toMatchObject({ result: { structuredContent: { flows: expect.any(Array) } } })
  expect(await (await call('list_schedules', {})).json()).toMatchObject({ result: { structuredContent: { schedules: expect.any(Array) } } })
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
  await expect(page.locator('.code-snippet')).toContainText('scopes = ["flows:read"]')
  await page.getByRole('combobox', { name: 'Tool profile' }).click()
  await page.getByRole('option', { name: 'Admin', exact: true }).click()
  await expect(page.locator('.code-snippet')).toContainText(JSON.stringify(allScopes))
  await page.getByRole('checkbox', { name: /^patch_flow/ }).uncheck()
  await page.getByRole('checkbox', { name: /^get_data_flow_map/ }).uncheck()
  await page.getByRole('checkbox', { name: /^list_schedules/ }).uncheck()
  await page.getByRole('button', { name: 'Save restrictions' }).click()
  await page.getByRole('button', { name: 'Remove access' }).click()
  await expect(page.getByText('Tool access updated')).toBeVisible()
  expect(await (await call('get_data_flow_map', {})).json()).toMatchObject({ result: { isError: true, content: [{ text: expect.stringContaining('Tool unavailable') }] } })
  expect(await (await call('list_schedules', {})).json()).toMatchObject({ result: { isError: true, content: [{ text: expect.stringContaining('Tool unavailable') }] } })
  expect(await (await call('patch_flow', patch)).json()).toMatchObject({ result: { isError: true, content: [{ text: expect.stringContaining('Tool unavailable') }] } })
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
  expect(await (await call('patch_flow', patch)).json()).toMatchObject({ result: { isError: true, content: [{ text: expect.stringContaining('Tool unavailable') }] } })
  expect((await call('get_flow', { id: flow.id })).status()).toBe(200)
  await page.getByRole('button', { name: 'Revoke', exact: true }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Revoke' }).click()
  await expect(page.getByText('Connection revoked')).toBeVisible()
  expect((await call('get_flow', { id: flow.id })).status()).toBe(401)
  expect(await (await renew(rotated.refresh)).json()).toEqual({ error: 'invalid_grant' })
  await page.goto(`/oauth/authorize?${query}`)
  await expect(page.locator('[name=patch_flow]')).not.toBeChecked()
  await expect(page.locator('[name=get_data_flow_map]')).not.toBeChecked()
  await expect(page.locator('[name=list_schedules]')).not.toBeChecked()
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

  query.set('scope', allScopes.join(' '))
  await page.goto(`/oauth/authorize?${query}`)
  await page.setViewportSize({ width: 375, height: 812 })
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true)
  const choose = (name: string) => page.getByRole('button', { name, exact: true }).click()
  const authorize = page.getByRole('button', { name: /^Authorize/ })
  const admin = page.locator('[name=confirm_admin]')
  const purge = page.locator('[name=confirm_purge]')
  await choose('Inspect runs')
  expect(await selected()).toEqual(['get_management_context', ...runs].sort())
  await choose('Run and debug')
  expect(await selected()).toEqual([...edit, ...runs, 'run_flow', 'get_agent_preview', 'retry_run', 'cancel_run', 'continue_run'].sort())
  await choose('Release flows')
  expect(await selected()).toEqual([...inspect, 'publish_flow', 'activate_flow', 'deactivate_flow'].sort())
  await choose('Inspect tables')
  expect(await selected()).toEqual(['get_management_context', 'list_internal_tables', 'list_internal_table_folders',
    'list_table_icon_choices', 'get_internal_table', 'list_internal_table_views', 'list_internal_rows', 'export_internal_table_rows', 'get_internal_row'].sort())
  await page.setViewportSize({ width: 1280, height: 900 })
  await choose('Admin')
  const all = await selected()
  expect(all).toHaveLength(165)
  expect(all).toEqual(expect.arrayContaining([
    'clear_node_cache',
    'list_kv_keys', 'get_kv_key', 'set_kv_key', 'delete_kv_key',
    'set_environment_protection', 'set_environment_variable',
    'review_built_in_upgrade', 'apply_built_in_upgrade', 'review_package_dependencies', 'clean_up_package_executions',
    'get_ai_overview', 'list_used_models', 'list_ai_model_references', 'get_ai_usage_details',
  ]))
  expect(all).toEqual(expect.arrayContaining(['try_mcp_tool', 'check_mcp_bindings', 'decide_agent_tool',
    'discard_package_draft', 'list_package_deployments', 'review_package_update', 'update_package',
    'begin_grpc_reflection', 'get_grpc_reflection', 'list_native_references', 'purge_archived_flows', 'review_plugin_credentials',
    'list_dashboards', 'get_dashboard', 'query_dashboard_panel', 'get_dashboard_query_result',
    'query_dashboard_kv_panels', 'save_dashboard', 'delete_dashboard', 'preview_dashboard_panel']))
  await expect(authorize).toBeDisabled()
  await admin.check()
  await expect(authorize).toBeDisabled()
  // Bypass the button to exercise server-side confirmation validation.
  const rejected = page.waitForResponse(r => r.url().includes('/oauth/authorize?') && r.request().method() === 'POST')
  await authorize.evaluate(button => button.removeAttribute('disabled'))
  await authorize.click()
  expect((await rejected).status()).toBe(400)
  await page.goto(`/oauth/authorize?${query}`)
  await choose('Admin')
  await admin.check()
  await purge.check()
  await expect(authorize).toBeEnabled()
  const search = page.getByRole('searchbox')
  await search.fill('purge_archived_flows')
  await expect(page.locator('.tools label:visible')).toHaveCount(1)
  await page.locator('[name=purge_archived_flows]').uncheck()
  await expect(page.locator('#selection')).toContainText('Custom')
  await choose('Inspect flows')
  expect(await selected()).toEqual(inspect)
  await expect(admin).not.toBeChecked()
  await expect(purge).not.toBeChecked()
  await authorize.click()
  await page.waitForURL(`${redirect}*`)
  const exchange = async () => {
    const code = new URL(page.url()).searchParams.get('code') ?? ''
    const result: unknown = await (await request.post('/oauth/token', { form: { ...form, code } })).json()
    if (!result || typeof result !== 'object' || !('scope' in result) || typeof result.scope !== 'string') throw Error('No granted scopes')
    headers.Authorization = `Bearer ${tokens(result).access}`
    return result.scope.split(' ').sort()
  }
  expect(await exchange()).toEqual(allScopes.filter(s => !['admin', 'flows:purge'].includes(s)).sort())
  const inspection = headers.Authorization
  expect(await (await call('export_internal_table_rows', {})).json()).toMatchObject({ result: { isError: true, content: [{ text: expect.stringContaining('Tool unavailable') }] } })
  expect(await (await call('create_environment', { name: 'blocked' })).json()).toMatchObject({ result: { isError: true, content: [{ text: expect.stringContaining('Tool unavailable') }] } })
  for (const [name, scope] of Object.entries({ create_environment: 'admin', purge_archived_flows: 'flows:purge' })) {
    const challenge = await request.post('/mcp', {
      headers: { ...headers, 'Mcp-Method': 'tools/call', 'Mcp-Name': name },
      data: { jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name, arguments: {} } },
    })
    expect(challenge.status()).toBe(403)
    expect(challenge.headers()['www-authenticate']).toContain(`scope="${scope}"`)
  }
  await page.goto(`/oauth/authorize?${query}`)
  await choose('Admin')
  await purge.check()
  await expect(authorize).toBeDisabled()
  await admin.check()
  await authorize.click()
  await page.waitForURL(`${redirect}*`)
  expect(await exchange()).toEqual([...allScopes].sort())
  const grpc = await request.post('/wormation.v1.AuthService/GetCurrentUser', {
    headers: { Authorization: headers.Authorization, 'Content-Type': 'application/grpc-web+proto' },
    data: Buffer.alloc(5),
  })
  expect(grpc.headers()['grpc-status']).toBe('16') // Unauthenticated outside management /mcp.
  const context: unknown = await (await call('get_management_context', {})).json()
  expect(context).toMatchObject({ result: { structuredContent: { tools: expect.arrayContaining(all) } } })
  expect(await (await call('list_workflow_endpoints', {})).json()).toHaveProperty('result.structuredContent.endpoints')
  const environment = 'consent_qa'
  const variable = { environment, name: 'region', value_json: '"west"' }
  expect(await (await call('create_environment', { name: environment })).json()).toHaveProperty('result.structuredContent.name', environment)
  const administrator = headers.Authorization
  // Fresh consent for the same client must leave its earlier grant unchanged.
  headers.Authorization = inspection
  expect(await (await call('set_environment_variable', variable)).json()).toMatchObject({ result: { isError: true } })
  expect(await (await call('list_workflow_endpoints', {})).json()).toMatchObject({ result: { isError: true, content: [{ text: expect.stringContaining('Tool unavailable') }] } })
  expect(await (await call('get_management_context', {})).json()).toMatchObject({ result: { structuredContent: { tools: expect.arrayContaining(inspect) } } })
  await page.goto(`/oauth/authorize?${query}`)
  expect(await selected()).toEqual(all)
  await expect(admin).not.toBeChecked()
  await expect(purge).not.toBeChecked()
  await expect(authorize).toBeDisabled()
  query.set('scope', 'environment-variables:write')
  await page.goto(`/oauth/authorize?${query}`)
  await expect(page.locator('[name=set_environment_protection]')).toHaveCount(0)
  await expect(page.locator('[name=create_environment]')).toHaveCount(0)
  await page.locator('[name=set_environment_variable]').check()
  await authorize.click()
  await page.waitForURL(`${redirect}*`)
  expect(await exchange()).toEqual(['environment-variables:write'])
  expect(await (await call('set_environment_variable', variable)).json()).toHaveProperty('result.structuredContent')
  const limited = headers.Authorization
  headers.Authorization = administrator
  expect(await (await call('set_environment_protection', { name: environment, protected: true })).json())
    .toHaveProperty('result.structuredContent.protected', true)
  headers.Authorization = limited
  expect(await (await call('set_environment_variable', { ...variable, remove: true })).json()).toMatchObject({ result: { isError: true } })
  query.set('scope', 'runs:read')
  await page.goto(`/oauth/authorize?${query}`)
  await expect(page.getByRole('button', { name: 'Inspect flows' })).toBeDisabled()
  await expect(page.locator('[name=confirm_admin]')).toHaveCount(0)
  await expect(page.locator('[name=create_environment]')).toHaveCount(0)
  await choose('Inspect runs')
  expect(await selected()).toEqual(['get_management_context', ...runs].sort())
  for (const name of await selected()) {
    if (name) await page.locator(`[name="${name}"]`).uncheck()
  }
  await expect(authorize).toBeDisabled()
  await expect(page.getByRole('button', { name: 'Deny' })).toBeEnabled()
})
