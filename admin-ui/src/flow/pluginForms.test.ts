import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { ref } from 'vue'
import { credentialClient, pluginClient } from '@/api/client'
import CredentialPicker from '@/components/CredentialPicker.vue'
import CredentialEditor from '@/components/CredentialEditor.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Select } from '@/components/ui/select'
import { CredentialOAuthStatus, ListCredentialsResponseSchema } from '@/gen/wormation/v1/credential_pb'
import { NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import { LookupPluginChoicesResponseSchema } from '@/gen/wormation/v1/plugin_pb'
import NodeConfigPanel from './NodeConfigPanel.vue'
import { mappingTarget } from './dataMapping'
import { mappingContext } from './fields/mapping'
import { defaultConfig, editorFields, isCallbackTrigger, isVisible, missingValue, type Field } from './schema'

const auth = vi.hoisted(() => ({ administrator: true }))
vi.mock('@/stores/auth', () => ({ useAuthStore: () => auth }))
vi.mock('@/api/client', () => ({ credentialClient: { listCredentials: vi.fn() }, pluginClient: { lookupPluginChoices: vi.fn() }, flowClient: { countNodeDedupData: vi.fn(), clearNodeDedupData: vi.fn() }, errorMessage: String }))
enableAutoUnmount(afterEach)
beforeEach(() => {
  auth.administrator = true
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema))
})

const connection = { name: 'credential', type: 'credential', label: 'GitLab connection' }
const project = { name: 'project', type: 'string', label: 'Project ID or group/project path', required: true }
const query = { name: 'query', label: 'Query parameters', type: 'keyValue', templateKeyValues: true, expression: true }
const body = { name: 'body', type: 'code', label: 'JSON payload', required: true, showIf: { operation: ['createIssue'] } }
const type = 'tenantpkg.gitlab.gitlab.issues@3.0.0:abc'
function descriptor(fields: unknown[], types = ['plugin:gitlab'], required = true, approved = true) {
  return create(NodeTypeSchema, {
    type, credentials: types.length ? [{ field: 'credential', types, required }] : [],
    configSchemaJson: JSON.stringify({ fields, pluginCredential: { approved } }),
  })
}
const global = { stubs: {
  CredentialEditor: { props: ['open', 'nodeType', 'credential', 'allowedTypes'], template: '<div />' },
  ExpressionButton: true,
} }

const columnFields = [
  { name: 'spreadsheet', type: 'string', label: 'Spreadsheet' },
  { name: 'tab', type: 'string', label: 'Sheet tab' },
  { name: 'mappingMode', type: 'select', label: 'Mapping mode', default: 'json', initial: 'columns',
    options: [{ label: 'Map each column manually', value: 'columns' }, { label: 'JSON (advanced)', value: 'json' }] },
  { ...query, name: 'columns', label: 'Values to send', widget: 'columnMapping', matchOperation: 'upsert',
    lookup: 'declared', lookupParents: [{ name: 'spreadsheet' }, { name: 'tab' }],
    required: true, showIf: { mappingMode: ['columns'], operation: ['append', 'upsert', 'update'] } },
  { name: 'range', label: 'Range', type: 'string', showIf: { operation: ['read', 'append'] },
    hideIf: { operation: ['append'], mappingMode: ['columns'] } },
  { ...body, showIf: { operation: ['append'], mappingMode: ['json'] } },
]
const columnGlobal = { ...global, provide: { [mappingContext]: ref({ flowId: 'flow' }), [mappingTarget]: vi.fn() } }
function headerPage(...names: string[]) {
  return create(LookupPluginChoicesResponseSchema, { choices: names.map(value => ({ value, label: value })) })
}

it('loads named columns explicitly, maps values and keeps saved JSON mode', async () => {
  const nodeType = descriptor(columnFields, [])
  const config = { ...defaultConfig(nodeType), operation: 'append', credential: 'account', spreadsheet: 'book', tab: 'Sales' }
  const lookup = vi.mocked(pluginClient.lookupPluginChoices).mockClear().mockResolvedValueOnce(headerPage('Name', 'ID'))
  const view = mount(NodeConfigPanel, { props: { nodeId: 'n', nodeType, config }, global: columnGlobal })
  expect(lookup).not.toHaveBeenCalled()
  expect(view.find('#n-range').exists()).toBe(false)
  expect(view.text()).not.toContain('JSON payload')
  await view.get('#n-columns').trigger('click')
  await flushPromises()
  expect(lookup.mock.lastCall?.[0]).toMatchObject({ flowId: 'flow', credentialId: 'account', field: 'columns',
    parents: { spreadsheet: 'book', tab: 'Sales' } })
  expect(view.emitted('update:config')).toBeUndefined()
  expect(view.find('#n-columns-match').exists()).toBe(false)
  await view.get('#n-columns-1').setValue('42')
  const columns = [{ name: 'ID', position: 1, value: '42' }]
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ ...config, columns }])
  await view.setProps({ config: { ...config, columns, operation: 'upsert' } })
  expect(await view.vm.validateForTest()).toBe(false)
  view.findAllComponents(SimpleSelect).find(s => s.props('id') === 'n-columns-match')?.vm.$emit('update:modelValue', 'ID')
  const matched = { ...config, operation: 'upsert', columns: [{ ...columns[0], match: true }] }
  expect(view.emitted('update:config')?.at(-1)).toEqual([matched])
  await view.setProps({ config: matched })
  expect(await view.vm.validateForTest()).toBe(true)
  lookup.mockResolvedValueOnce(headerPage('ID', 'Name'))
  await view.get('#n-columns').trigger('click')
  await flushPromises()
  expect(view.text()).toContain('Column positions changed')
  const apply = view.findAll('button').find(button => button.text() === 'Apply new column order')
  if (!apply) throw new Error('Missing column order confirmation')
  await apply.trigger('click')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ ...matched, columns: [{ ...columns[0], match: true, position: 0 }] }])
  await view.setProps({ config: { ...config, operation: 'read' } })
  expect(view.find('#n-range').exists()).toBe(true)
  await view.setProps({ config: { operation: 'append', body: '{}', range: 'A1:B2' } })
  expect(view.find('#n-columns').exists()).toBe(false)
  expect(view.text()).toContain('JSON payload')
  expect(view.find('#n-range').exists()).toBe(true)
})

it.each(['append', 'update', 'upsert'])('removes and restores columns by name in %s without shifting values', async operation => {
  const nodeType = descriptor(columnFields, [])
  const id = { name: 'ID', position: 0, value: '7', match: true }
  const qty = { name: 'Qty', position: 2, value: '{{ $json.qty }}' }
  const config = { ...defaultConfig(nodeType), operation, credential: 'account', spreadsheet: 'book', tab: 'Sales',
    columns: [id, qty] }
  const lookup = vi.mocked(pluginClient.lookupPluginChoices).mockClear().mockResolvedValueOnce(headerPage('ID', 'Name', 'Qty'))
  const view = mount(NodeConfigPanel, { props: { nodeId: 'n', nodeType, config },
    global: { ...columnGlobal, stubs: { ...global.stubs, ExpressionEditor: true } } })
  await view.get('#n-columns').trigger('click')
  await flushPromises()
  await view.get('[aria-label="Remove Name from mapping"]').trigger('click')
  expect(view.find('#n-columns-1').exists()).toBe(false)
  expect(view.emitted('update:config')).toBeUndefined()
  await view.get('[aria-label="Remove ID from mapping"]').trigger('click')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ ...config, columns: [qty] }])
  await view.setProps({ config: { ...config, columns: [qty] } })
  expect(await view.vm.validateForTest()).toBe(operation !== 'upsert')
  expect(view.find('[aria-label="Remove Qty from mapping"]').exists()).toBe(true)
  await view.get('[aria-label="Remove Qty from mapping"]').trigger('click')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ ...config, columns: [] }])
  await view.setProps({ config: { ...config, columns: [] } })
  expect(await view.vm.validateForTest()).toBe(false)
  const add = view.findAllComponents(SimpleSelect).find(s => s.props('placeholder') === 'Add column')
  if (!add) throw new Error('Missing Add column control')
  add.vm.$emit('update:modelValue', 'Qty')
  await flushPromises()
  expect(view.get<HTMLInputElement>('#n-columns-2').element.value).toBe('')
  await view.get('#n-columns-2').setValue('12')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ ...config, columns: [{ ...qty, value: '12' }] }])
  expect(lookup).toHaveBeenCalledTimes(1)
  await view.setProps({ config: { ...config, columns: [], tab: 'Other' } })
  expect(view.find('[aria-label="Add column"]').exists()).toBe(false)
})

it('allows removal from a saved mapping offline and hides editing controls in read-only mode', async () => {
  const nodeType = descriptor(columnFields, [])
  const config = { ...defaultConfig(nodeType), operation: 'append', columns: [{ name: 'Name', position: 3, value: 'Ada' }] }
  const lookup = vi.mocked(pluginClient.lookupPluginChoices).mockClear()
  const view = mount(NodeConfigPanel, { props: { nodeId: 'n', nodeType, config, readonly: true }, global: columnGlobal })
  expect(view.find('[aria-label="Remove Name from mapping"]').exists()).toBe(false)
  await view.setProps({ readonly: false })
  await view.get('[aria-label="Remove Name from mapping"]').trigger('click')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ ...config, columns: [] }])
  await view.setProps({ config: { ...config, columns: [] } })
  const add = view.findAllComponents(SimpleSelect).find(s => s.props('placeholder') === 'Add column')
  if (!add) throw new Error('Missing Add column control')
  add.vm.$emit('update:modelValue', 'Name')
  await flushPromises()
  expect(view.get<HTMLInputElement>('#n-columns-3').element.value).toBe('')
  expect(lookup).not.toHaveBeenCalled()
})

it('uses refreshed positions for removed columns and drops names that no longer exist', async () => {
  const nodeType = descriptor(columnFields, [])
  const config = { ...defaultConfig(nodeType), operation: 'append', credential: 'account', spreadsheet: 'book', tab: 'Sales' }
  vi.mocked(pluginClient.lookupPluginChoices)
    .mockResolvedValueOnce(headerPage('Name', 'ID', 'Old'))
    .mockResolvedValueOnce(headerPage('ID', 'Name'))
  const view = mount(NodeConfigPanel, { props: { nodeId: 'n', nodeType, config }, global: columnGlobal })
  await view.get('#n-columns').trigger('click')
  await flushPromises()
  await view.get('[aria-label="Remove Name from mapping"]').trigger('click')
  await view.get('[aria-label="Remove Old from mapping"]').trigger('click')
  await view.get('#n-columns').trigger('click')
  await flushPromises()
  const add = view.findAllComponents(SimpleSelect).find(s => s.props('placeholder') === 'Add column')
  if (!add) throw new Error('Missing Add column control')
  expect(add.props('options')).toEqual([{ value: 'Name', label: 'Name' }])
  add.vm.$emit('update:modelValue', 'Name')
  await flushPromises()
  expect(view.emitted('update:config')).toBeUndefined()
  await view.get('#n-columns-1').setValue('Ada')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ ...config, columns: [{ name: 'Name', position: 1, value: 'Ada' }] }])
})

it('keeps saved column expressions and ignores stale or ambiguous headers', async () => {
  const nodeType = descriptor(columnFields, [])
  const config = { ...defaultConfig(nodeType), operation: 'append', credential: 'account', spreadsheet: 'book', tab: 'Sales',
    columns: [{ name: 'ID', position: 1, value: '{{ $json.id }}' }] }
  const lookup = vi.mocked(pluginClient.lookupPluginChoices).mockClear()
  let resolve: (page: ReturnType<typeof headerPage>) => void = () => { throw new Error('Missing lookup') }
  lookup.mockImplementationOnce(() => new Promise(done => { resolve = done }))
  const view = mount(NodeConfigPanel, { props: { nodeId: 'n', nodeType, config },
    global: { ...columnGlobal, stubs: { ...global.stubs, ExpressionEditor: true } } })
  expect(lookup).not.toHaveBeenCalled()
  expect(view.text()).toContain('ID')
  await view.get('#n-columns').trigger('click')
  await view.setProps({ config: { ...config, tab: 'Other' } })
  resolve(headerPage('Old'))
  await flushPromises()
  expect(view.text()).not.toContain('Old')
  lookup.mockResolvedValueOnce(headerPage('ID', 'ID'))
  await view.get('#n-columns').trigger('click')
  await flushPromises()
  expect(view.text()).toContain('unique, nonempty name')
  expect(view.emitted('update:config')).toBeUndefined()
})

it('round-trips an explicit empty option without reserving any plugin value', async () => {
  const view = mount(SimpleSelect, { props: {
    modelValue: '', options: [{ value: '', label: 'Use default' }, { value: ':', label: 'Colon' }],
  } })
  const select = view.getComponent(Select)
  expect(select.props('modelValue')).toBe(':')
  select.vm.$emit('update:modelValue', '::')
  select.vm.$emit('update:modelValue', ':')
  expect(view.emitted('update:modelValue')).toEqual([[':'], ['']])
})

it('uses one host binding and preserves the remaining order, defaults, help and draft', async () => {
  const description = 'Match the service URL in the selected credential, including any base path.'
  const url = { name: 'baseUrl', type: 'string', label: 'Public API base URL', description }
  const fields = [url, project, query, body, connection]
  const nodeType = descriptor(fields, ['plugin:paas', 'plugin:saas'])
  const config = { operation: 'issues', query: [{ name: 'tag', value: 'a' }, { name: 'tag', value: 'b' }] }
  const view = mount(NodeConfigPanel, { props: { nodeId: 'n', nodeType, config }, global })
  await flushPromises()
  expect(view.findAllComponents(CredentialPicker)).toHaveLength(1)
  expect(view.getComponent(CredentialPicker).props()).toMatchObject({ types: ['plugin:paas', 'plugin:saas'], anonymous: false })
  expect(view.findAll('.field label').map(l => l.attributes('for'))).toEqual(['n-credential', 'n-baseUrl', 'n-project', 'n-query'])
  expect(view.get('#n-baseUrl-help').text()).toBe(description)
  expect(view.get('#n-baseUrl').attributes('aria-describedby')).toBe('n-baseUrl-help')
  expect(view.findAll<HTMLInputElement>('input[aria-label^="Query parameters "][aria-label$=" Value"]').map(v => v.element.value)).toEqual(['a', 'b'])
  expect(view.emitted('update:config')).toBeUndefined()
  expect(editorFields(descriptor(fields, [])).map(f => f.name)).toEqual(['baseUrl', 'project', 'query', 'body'])
  expect(editorFields(descriptor([...fields, connection])).filter(f => f.type === 'credential')).toHaveLength(1)
})

it('keeps a plugin query expression inside its cell and lets the user delete the row', async () => {
  const nodeType = descriptor([{ ...query, label: 'Additional query parameters' }], [])
  const view = mount(NodeConfigPanel, {
    global: { stubs: { ...global.stubs, ExpressionEditor: true } },
    props: { nodeId: 'n', nodeType, config: {} },
  })
  expect(view.find('expression-button-stub').exists()).toBe(false)
  await view.get('[aria-label="Add Additional query parameters"]').trigger('click')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ query: [{ name: '', value: '' }] }])
  await view.setProps({ config: { query: [{ name: 'q', value: '' }] } })
  const cell = view.get('[aria-label="Additional query parameters 1 Value"]')
  const mode = cell.findAll('button').find(button => button.text() === 'Expression')
  if (!mode) throw new Error('Missing expression switch')
  await mode.trigger('click')
  cell.getComponent({ name: 'ExpressionButton' }).vm.$emit('apply', '{{ $json }}')
  const config = { query: [{ name: 'q', value: '{{ $json }}' }] }
  expect(view.emitted('update:config')?.at(-1)).toEqual([config])
  await view.setProps({ config })
  await view.get('[aria-label="Remove Additional query parameters 1"]').trigger('click')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ query: [] }])
})

it.each([true, false])('repairs invalid query lists only on request (template rows: %s)', async templateKeyValues => {
  const nodeType = descriptor([{ ...query, templateKeyValues }], [])
  const config = { tab: 'Sales', query: '{{ $json }}' }
  const view = mount(NodeConfigPanel, { global, props: { nodeId: 'n', nodeType, config } })
  expect(view.findAll('input')).toHaveLength(0)
  expect(view.find('expression-button-stub').exists()).toBe(false)
  expect(view.emitted('update:config')).toBeUndefined()
  await view.get('[aria-label="Remove invalid entries from Query parameters"]').trigger('click')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ tab: 'Sales', query: [] }])
  const pair = { name: 'tag', value: 'blue' }
  await view.setProps({ config: { ...config, query: [...config.query, pair, pair] } })
  await view.get('[aria-label="Remove invalid entries from Query parameters"]').trigger('click')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ tab: 'Sales', query: [pair, pair] }])
  await view.setProps({ config, readonly: true })
  expect(view.find('[aria-label="Remove invalid entries from Query parameters"]').exists()).toBe(false)
})

it('validates visible required fields on leave and test and keeps unknown controls read-only', async () => {
  const future = { name: 'color', label: 'Color', type: 'colorWheel' }
  const config = { operation: 'issues', color: '#ffffff' }
  const view = mount(NodeConfigPanel, { global, props: { nodeId: 'n', nodeType: descriptor([project, future, body], []), config } })
  expect(view.text()).toContain('Unsupported field type “colorWheel”')
  expect(view.find('[role=alert]').exists()).toBe(false)
  await view.get('#n-project').trigger('focusout')
  expect(view.get('#n-project').attributes('aria-invalid')).toBe('true')
  expect(view.get('#n-project').attributes('aria-describedby')).toBe('n-project-error')
  expect(view.get('#n-project-error').text()).toContain('required')
  await view.get('#n-project').setValue('org/repo')
  expect(view.emitted('update:config')?.[0]).toEqual([{ ...config, project: 'org/repo' }])
  await view.setProps({ config: { ...config, project: 'org/repo' } })
  expect(await view.vm.validateForTest()).toBe(true)
  await view.setProps({ config: { ...config, project: 'org/repo', operation: 'createIssue' } })
  expect(await view.vm.validateForTest()).toBe(false)
  expect(view.get('#n-body-error').text()).toContain('required')
  await view.setProps({ nodeId: 'new', config })
  expect(view.find('[role=alert]').exists()).toBe(false)
  const field: Field = { name: 'limit', label: 'Limit', type: 'number', required: true }
  expect(missingValue(field, 0, {})).toBe(false)
  expect(missingValue({ ...field, type: 'boolean' }, false, {})).toBe(false)
  expect(missingValue({ ...field, type: 'select', options: [{ value: '', label: 'Default' }] }, '', {})).toBe(false)
  expect(missingValue(field, undefined, { $expressions: { limit: '{{ 1 }}' } })).toBe(false)
  expect(missingValue({ ...field, showIf: { operation: ['list'] } }, '', { $expressions: { operation: '{{ $json.op }}' } })).toBe(false)
})

it('allows editing a saved Google account but only creates unrelated alternatives', async () => {
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, {
    savedOnlyPluginTypes: ['plugin:old'],
    credentials: [{ id: 'existing', type: 'plugin:owner', name: 'Existing', linkedPluginTypes: ['plugin:old'] }],
  }))
  const view = mount(CredentialPicker, { global, props: { inputId: 'legacy', types: ['plugin:old'], modelValue: 'existing' } })
  await flushPromises()
  expect(view.find('[aria-label="Edit credential"]').exists()).toBe(true)
  expect(view.find('[aria-label="Create credential"]').exists()).toBe(false)
  expect(view.text()).toContain('existing accounts only')
  await view.setProps({ types: ['plugin:old', 'httpBearer'] })
  await view.get('[aria-label="Create credential"]').trigger('click')
  expect(view.getComponent(CredentialEditor).props('allowedTypes')).toEqual(['httpBearer'])
})

it('uses individual results and composition for new nodes and preserves older send configurations', () => {
  const nodeType = descriptor([
    { name: 'combineMessages', type: 'boolean', default: true, initial: false },
    { name: 'sendMode', type: 'select', default: 'raw', initial: 'compose' },
    { ...body, showIf: { operation: ['send'], sendMode: ['raw'] } },
  ])
  const all = editorFields(nodeType)
  const payload = all.find(f => f.name === 'body')
  if (!payload) throw new Error('Missing raw payload field')
  const fresh = defaultConfig(nodeType)
  expect(fresh).toMatchObject({ combineMessages: false, sendMode: 'compose' })
  expect(isVisible(payload, { ...fresh, operation: 'send' }, all)).toBe(false)
  expect(isVisible(payload, { operation: 'send' }, all)).toBe(true)
})

it('adds and removes visible plugin option groups without changing other fields', async () => {
  const common = { type: 'number', optionGroup: 'Data location on sheet', runtimeExpression: false, showIf: { combineRows: ['false'] } }
  const nodeType = descriptor([
    { name: 'combineRows', type: 'boolean', default: true, initial: false },
    { ...common, name: 'headerRow', label: 'Header row' },
    { ...common, name: 'firstDataRow', label: 'First data row' },
    { ...common, name: 'matches', type: 'select', label: 'Return', optionGroup: 'Multiple matches',
      default: 'first', options: [{ value: 'first', label: 'First' }, { value: 'all', label: 'All' }] },
  ], [])
  const config = { ...defaultConfig(nodeType), tab: 'Sales' }
  expect(config).toEqual({ combineRows: false, tab: 'Sales' })
  const view = mount(NodeConfigPanel, { global, props: { nodeId: 'n', nodeType, config } })
  const add = view.getComponent(SimpleSelect)
  expect(add.props('options').map(o => o.label)).toEqual(['Data location on sheet', 'Multiple matches'])
  add.vm.$emit('update:modelValue', 'Data location on sheet')
  const location = { ...config, headerRow: null, firstDataRow: null }
  expect(view.emitted('update:config')?.at(-1)).toEqual([location])
  await view.setProps({ config: location })
  await view.get('#n-headerRow').setValue('5')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ ...location, headerRow: 5 }])
  const saved = { ...location, headerRow: 5, firstDataRow: 7, matches: 'all' }
  await view.setProps({ config: saved })
  expect(view.find('[aria-label="Add option"]').exists()).toBe(false)
  await view.get('[aria-label="Remove Data location on sheet"]').trigger('click')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ ...config, matches: 'all' }])
  await view.setProps({ config: { ...saved, combineRows: true } })
  expect(view.find('[aria-label="Options"]').exists()).toBe(false)
  await view.setProps({ config: saved, readonly: true })
  expect(view.get<HTMLInputElement>('#n-headerRow').element.value).toBe('5')
  expect(view.find('[aria-label="Remove Data location on sheet"]').exists()).toBe(false)
})

it('offers column and value expressions only for declared column filters', async () => {
  const nodeType = descriptor([{ ...query, name: 'filters', label: 'Filters', widget: 'columnFilters' }], [])
  const view = mount(NodeConfigPanel, { global, props: { nodeId: 'n', nodeType, config: {} } })
  await view.get('[aria-label="Add filter"]').trigger('click')
  expect(view.emitted('update:config')?.[0]).toEqual([{ filters: [{ name: '', value: '' }] }])
  await view.setProps({ config: { filters: [{ name: 'Col2', value: '{{ $json.id }}' }] } })
  expect(view.get('[aria-label="Filters 1 Column"]').text()).toContain('Column')
  expect(view.get('[aria-label="Filters 1 Value"]').text()).toContain('Value')
  await view.get('[aria-label="Remove Filters 1"]').trigger('click')
  expect(view.emitted('update:config')?.at(-1)).toEqual([{ filters: [] }])
})

it.each([
  [CredentialOAuthStatus.NOT_AUTHORIZED, 'not connected yet', 'Authorize'],
  [CredentialOAuthStatus.AUTHORIZED_NO_REFRESH, 'no refresh token', 'Reconnect'],
  [CredentialOAuthStatus.AUTHORIZED, 'Automatic token refresh', 'Reconnect'],
] as const)('shows saved plugin OAuth status %s and opens the same account', async (oauthStatus, notice, action) => {
  const account = { id: 'existing', type: 'plugin:gmail', linkedPluginTypes: ['plugin:gmail'], name: 'Gmail', oauthStatus }
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, { credentials: [account] }))
  const nodeType = descriptor([connection], [account.type])
  const view = mount(NodeConfigPanel, { global, props: { nodeId: 'n', nodeType, config: { credential: account.id } } })
  await flushPromises()
  expect(view.text()).toContain(notice)
  const button = view.findAll('button').find(b => b.text() === action)
  if (!button) throw new Error(`Missing ${action} button`)
  await button.trigger('click')
  expect(view.getComponent(CredentialEditor).props()).toMatchObject({ open: true, credential: account })
  expect(view.emitted('update:config')).toBeUndefined()
})

it.each([true, false])('opens the saved OAuth credential after lookup failure only for admins (admin: %s)', async administrator => {
  auth.administrator = administrator
  const account = { id: 'existing', type: 'plugin:calendar', linkedPluginTypes: ['plugin:calendar'],
    name: 'Calendar', oauthAuthorizedAt: '2026-12-28T21:14:36Z' }
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, { credentials: [account] }))
  vi.mocked(pluginClient.lookupPluginChoices).mockRejectedValueOnce(new Error('Reconnect the account to allow this lookup.'))
  const field = { name: 'calendarId', type: 'string', label: 'Calendar', lookup: 'declared' }
  const nodeType = descriptor([connection, field], [account.type])
  nodeType.type = 'devlink.google-calendar.calendar.events'
  const config = { credential: account.id, calendarId: 'team@group.calendar.google.com' }
  const view = mount(NodeConfigPanel, {
    props: { nodeId: 'n', nodeType, config },
    global: { ...global, provide: { [mappingContext]: ref({ flowId: 'flow' }) } },
  })
  await flushPromises()
  async function lookup() {
    const button = view.findAll('button').find(b => b.text() === 'Look up Calendar')
    if (!button) throw new Error('Missing Calendar lookup')
    await button.trigger('click')
    await flushPromises()
  }
  await lookup()
  expect(view.get('[role=alert]').text()).toContain('Reconnect')
  const shortcut = view.findAll('button').find(b => b.text() === 'Edit credential')
  expect(!!shortcut).toBe(administrator)
  if (shortcut) {
    await shortcut.trigger('click')
    const editor = view.getComponent(CredentialEditor)
    expect(editor.props()).toMatchObject({ open: true, credential: account })
    editor.vm.$emit('saved', account)
    await flushPromises()
    expect(view.find('[role=alert]').exists()).toBe(false)
    vi.mocked(pluginClient.lookupPluginChoices).mockResolvedValueOnce(create(LookupPluginChoicesResponseSchema, {
      choices: [{ value: config.calendarId, label: 'Team calendar' }],
    }))
    await lookup()
    expect(view.text()).toContain('Team calendar')
    expect(vi.mocked(pluginClient.lookupPluginChoices).mock.lastCall?.[0]).toMatchObject({
      credentialId: account.id, field: 'calendarId', kind: nodeType.type,
    })
  }
  expect(view.emitted('update:config')).toBeUndefined()
})

it('retains a revoked ID until the user clears it and explains permission requirements', async () => {
  auth.administrator = false
  const nodeType = descriptor([connection], ['httpBearer'], false)
  const view = mount(NodeConfigPanel, { global, props: { nodeId: 'n', nodeType, config: { credential: 'revoked' } } })
  await flushPromises()
  expect(view.getComponent(SimpleSelect).props('options')).toEqual([{ value: 'anonymous', label: 'Anonymous' }])
  expect(view.text()).toContain('no longer available')
  expect(view.text()).toContain('Ask an administrator')
  expect(view.find('[aria-label="Create credential"]').exists()).toBe(false)
  expect(view.emitted('update:config')).toBeUndefined()
  view.getComponent(SimpleSelect).vm.$emit('update:modelValue', 'anonymous')
  expect(view.emitted('update:config')?.[0]).toEqual([{ credential: undefined }])
})

it('focuses a missing connection on test even while credentials are loading', async () => {
  let finish: () => void = () => { throw new Error('Credential request has not started') }
  vi.mocked(credentialClient.listCredentials).mockImplementationOnce(() => new Promise(resolve => {
    finish = () => resolve(create(ListCredentialsResponseSchema))
  }))
  const view = mount(NodeConfigPanel, { attachTo: document.body, global,
    props: { nodeId: 'n', nodeType: descriptor([project, connection]), config: {} } })
  expect(await view.vm.validateForTest()).toBe(false)
  const picker = view.get('#n-credential')
  expect(document.activeElement).toBe(picker.element)
  expect(picker.attributes('aria-busy')).toBe('true')
  expect(picker.attributes('aria-required')).toBe('true')
  expect(picker.attributes('aria-describedby')).toBe('n-credential-error')
  expect(view.get('[aria-label="Create credential"]').attributes('disabled')).toBeDefined()
  finish()
  await flushPromises()
  expect(document.activeElement).toBe(picker.element)
  expect(picker.attributes('aria-busy')).toBeUndefined()
  expect(view.get('[aria-label="Create credential"]').attributes('disabled')).toBeUndefined()
  expect(view.emitted('update:config')).toBeUndefined()
})

it('offers inline creation only with approval and returns focus on cancel', async () => {
  const view = mount(NodeConfigPanel, { attachTo: document.body, global,
    props: { nodeId: 'n', nodeType: descriptor([connection], ['plugin:token'], true, false), config: {} } })
  await flushPromises()
  expect(view.text()).toContain('Manage capabilities')
  expect(view.find('[aria-label="Create credential"]').exists()).toBe(false)
  await view.setProps({ nodeType: descriptor([connection]) })
  await view.get('[aria-label="Create credential"]').trigger('click')
  const editor = view.getComponent(CredentialEditor)
  expect(editor.props('open')).toBe(true)
  editor.vm.$emit('update:open', false)
  await flushPromises()
  const event = new Event('closeAutoFocus', { cancelable: true })
  editor.vm.$emit('closeAutoFocus', event)
  expect(event.defaultPrevented).toBe(true)
  expect(document.activeElement).toBe(view.get('#n-credential').element)
  expect(view.emitted('update:config')).toBeUndefined()
})

it('treats only installed triggers as callback triggers', () => {
  const kind = 'tenantpkg.strava.strava.activity@0.1.0:abc'
  expect(isCallbackTrigger(create(NodeTypeSchema, { type: kind, trigger: true }))).toBe(true)
  expect(isCallbackTrigger(create(NodeTypeSchema, { type: kind }))).toBe(false)
  expect(isCallbackTrigger(create(NodeTypeSchema, { type: 'trigger.webhook', trigger: true }))).toBe(false)
  expect(isCallbackTrigger(undefined)).toBe(false)
})
