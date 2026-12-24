import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { credentialClient } from '@/api/client'
import CredentialPicker from '@/components/CredentialPicker.vue'
import CredentialEditor from '@/components/CredentialEditor.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Select } from '@/components/ui/select'
import { ListCredentialsResponseSchema } from '@/gen/wormation/v1/credential_pb'
import { NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import NodeConfigPanel from './NodeConfigPanel.vue'
import { editorFields, isCallbackTrigger, missingValue, type Field } from './schema'

const auth = vi.hoisted(() => ({ administrator: true }))
vi.mock('@/stores/auth', () => ({ useAuthStore: () => auth }))
vi.mock('@/api/client', () => ({ credentialClient: { listCredentials: vi.fn() }, flowClient: { countNodeDedupData: vi.fn(), clearNodeDedupData: vi.fn() }, errorMessage: String }))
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
  expect(view.findAll<HTMLInputElement>('input[placeholder="Value"]').map(v => v.element.value)).toEqual(['a', 'b'])
  expect(view.emitted('update:config')).toBeUndefined()
  expect(editorFields(descriptor(fields, [])).map(f => f.name)).toEqual(['baseUrl', 'project', 'query', 'body'])
  expect(editorFields(descriptor([...fields, connection])).filter(f => f.type === 'credential')).toHaveLength(1)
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
