import { create } from '@bufbuild/protobuf'
import { mount } from '@vue/test-utils'
import { expect, it } from 'vitest'
import { PluginVersionSchema, type PluginVersion } from '@/gen/wormation/v1/plugin_pb'
import { operationKey } from '@/lib/lookupReviews'
import { permissionRows } from '@/lib/pluginPermissions'
import PluginPermissions from './PluginPermissions.vue'

const owner = {
  path: '/api/v1/users/search', search: 'q', items: '/data', page: { param: 'page', size: 'limit' },
  label: ['/login'], value: '/login',
}
const repositories = { ...owner, path: '/api/v1/repos/search', label: ['/full_name'], value: '/full_name' }
const repository = { path: '/api/v1/users/{owner}/repos', items: '', label: ['/name'], value: '/name' }
const branch = { ...repository, path: '/api/v1/repos/{owner}/{repository}/branches' }
const labels = { ...repository, path: '/api/v1/repos/{owner}/{repository}/labels' }
const lookups = { owner, repo: repositories, repository }
const extra = {
  ref: branch, labels, labelId: { ...labels, value: '/id' },
  releaseId: { ...branch, path: '/api/v1/repos/{owner}/{repository}/releases', value: '/id' },
}

function fixture(declarations: Record<string, unknown>[], connections: (string | undefined)[] = []) {
  const kinds = declarations.map((_, i) => `tenantpkg.forgejo.forgejo.node${i}@2.0.0:abc`)
  return create(PluginVersionSchema, {
    package: 'forgejo', version: '2.0.0', digest: 'abc', installation: 'current', kinds,
    credentialRequests: [{ id: 'api', label: 'Forgejo connection' }, { id: 'other', label: 'Forgejo connection' }],
    operations: declarations.flatMap((routes, i) =>
      Object.keys(routes).map(name => ({ kind: kinds[i], operation: `choices:${name}` }))),
    lookupsJson: JSON.stringify(Object.fromEntries(declarations.map((routes, i) => [
      kinds[i], { routes, labels: { owner: 'Owner' }, connectionType: connections.length ? connections[i] : 'api' },
    ]))),
  })
}

it('explains the public origin, projection and large response grant without a connection', () => {
  const route = { publicHost: 'feeds.example', path: '/catalog', items: '/data', mapValues: true,
    bodyMiB: 10, label: ['/title'], value: '/id' }
  const rows = permissionRows(fixture([{ entry: route }], [undefined])).lookups
  expect(rows[0]?.description).toContain('Public, no credential · 10 MiB maximum')
  expect(rows[0]?.description).toContain('GET https://feeds.example/catalog')
  expect(rows[0]?.description).toContain('object values at /data')
  expect(rows[0]?.description).not.toContain('Selected node connection')
})

it('reviews scoped GET alternatives and bracketed paging separately', () => {
  const route = { target: 'sku', connection: 'paas', when: { operation: ['product.get'] },
    path: '/rest/{store}/V1/products', scope: 'store', inherit: 'store_code', items: '/items',
    page: { param: 'searchCriteria[currentPage]', size: 'searchCriteria[pageSize]' }, label: ['/name'], value: '/sku' }
  const { inherit, ...cloud } = route
  const rows = permissionRows(fixture([{ shop: route, cloud: { ...cloud, connection: 'saas', path: '/V1/products' } }])).lookups
  expect(rows).toHaveLength(2)
  const text = JSON.stringify(rows)
  for (const part of [inherit, 'product.get', 'paas', 'saas', 'searchCriteria[currentPage]', 'searchCriteria[pageSize]', '/sku']) {
    expect(text).toContain(part)
  }
})

it('names every connection type of a shared lookup in one review row', () => {
  const route = { target: 'sku', connection: ['paas', 'oauth1'], when: { operation: ['product.get'] },
    path: '/V1/products', items: '/items', label: ['/name'], value: '/sku' }
  const rows = permissionRows(fixture([{ shop: route }])).lookups
  expect(rows).toHaveLength(1)
  expect(JSON.stringify(rows)).toContain('connection type paas or oauth1')
  for (const connection of [[], ['paas', 1]]) {
    expect(permissionRows(fixture([{ shop: { ...route, connection } }])).lookups[0]?.description).not.toContain('/V1/products')
  }
})

function render(plugin: PluginVersion) {
  const initial = new Set(plugin.operations.filter(op => op.approved).map(operationKey))
  const wrapper = mount(PluginPermissions, {
    props: {
      plugin, modelValue: initial,
      'onUpdate:modelValue': (value: Set<string>) => wrapper.setProps({ modelValue: value }),
    },
  })
  const button = (text: string) => {
    const item = wrapper.findAll('button').find(b => b.text() === text)
    if (!item) throw new Error(`Missing ${text}`)
    return item
  }
  return { wrapper, button, selected: () => wrapper.props('modelValue') }
}

it('selects 83 Forgejo lookups in eight rows, supports exceptions, mixed state and undo', async () => {
  const plugin = fixture([{ ...lookups, ...extra }, { ...lookups, pathBranch: branch }, ...Array.from({ length: 24 }, () => lookups)])
  const { wrapper, button, selected } = render(plugin)
  expect(wrapper.findAll('input')).toHaveLength(8)
  const group = wrapper.get('input')
  await group.setValue(true)
  expect(selected().size).toBe(26)
  await wrapper.get('button[aria-label="Show nodes for Look up Owner (owner)"]').trigger('click')
  const exception = wrapper.get('input[aria-label="Look up Owner (owner) · forgejo.node25"]')
  await exception.setValue(false)
  expect(group.element.indeterminate).toBe(true)
  expect(wrapper.text()).toContain('25 of 26 nodes')
  const partial = selected()
  await button('Accept all lookups').trigger('click')
  expect(selected().size).toBe(83)
  expect(button('Accept all node permissions').element.disabled).toBe(true)
  await button('Undo').trigger('click')
  expect(selected()).toEqual(partial)
  await group.setValue(true)
  expect(selected().size).toBe(26)
  await group.setValue(false)
  expect(selected().size).toBe(0)
})

it('compares complete declarations by value and requires one matching connection ID', () => {
  const changed = [
    { ...owner, query: { owner: { field: 'parent' } } },
    { ...owner, query: { owner: { field: 'parent', optional: true } } },
    { ...owner, query: { owner: { value: 'parent' } } },
    { ...owner, value: '/id' },
    { ...owner, label: ['/name', '/login'] },
    { ...owner, label: ['/login', '/name'] },
    { ...owner, page: { cursor: 'next', next: '/cursor' } },
    { ...owner, within: { field: 'parent', match: '/id', items: '/children' } },
  ]
  const reordered = { ...owner, page: { size: 'limit', param: 'page' } }
  const grouped = permissionRows(fixture([{ owner }, { owner: reordered }, ...changed.map(owner => ({ owner }))]))
  expect(grouped.lookups.map(row => row.members.length)).toEqual([2, ...changed.map(() => 1)])
  expect(grouped.lookups.every(row => !row.unavailable)).toBe(true)
  const scoped = fixture([{ owner }, { owner }, { owner }, { owner }], ['api', 'other', undefined, undefined])
  expect(permissionRows(scoped).lookups).toHaveLength(4)
})

it('skips unavailable grants, preserves existing ones and allows revocation after reordering', async () => {
  const plugin = fixture([{ owner, repo: { ...owner, page: { param: 1 } }, missing: null }])
  const operation = (name: string, approved = false) => ({
    ...plugin.operations[0], operation: name, approved,
  })
  plugin.operations.push(operation('binary-upload-raw'), operation('future'), operation('old', true))
  const { wrapper, button, selected } = render(plugin)
  await button('Accept all lookups').trigger('click')
  expect(selected()).toEqual(new Set([operationKey(operation('old')), operationKey(operation('choices:owner'))]))
  await button('Accept all node permissions').trigger('click')
  expect(selected().size).toBe(3)
  expect(wrapper.text()).toContain('4 excluded')
  await wrapper.setProps({ plugin: create(PluginVersionSchema, { ...plugin, operations: [...plugin.operations].reverse() }) })
  const revoked = wrapper.get('input')
  expect(revoked.element.checked).toBe(true)
  await revoked.setValue(false)
  expect(revoked.element.disabled).toBe(true)
  expect(selected().size).toBe(2)
  expect(wrapper.text()).not.toContain('Undo')
})
