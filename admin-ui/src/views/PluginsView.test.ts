import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { expect, it, vi } from 'vitest'
import { flowClient, pluginClient } from '@/api/client'
import { ListNodeTypesResponseSchema } from '@/gen/wormation/v1/flow_pb'
import { InspectPluginRemovalResponseSchema, ListPluginCredentialsResponseSchema, ListPluginRemovalCredentialsResponseSchema, ListPluginsResponseSchema, PluginVersionSchema } from '@/gen/wormation/v1/plugin_pb'
import PluginsView from './PluginsView.vue'

vi.mock('@/api/client', () => ({
  flowClient: { listNodeTypes: vi.fn() },
  errorMessage: String,
  pluginClient: { listPlugins: vi.fn(), setPluginActivation: vi.fn(), listPluginCredentials: vi.fn(async () => ({ candidates: [], installation: 'instance' })), listPluginRemovalCredentials: vi.fn(), inspectPluginRemoval: vi.fn(), deletePlugin: vi.fn() },
}))

it('checks pending work and requires confirmation for an unused version with history', async () => {
  const plugin = create(PluginVersionSchema, {
    package: 'shop', version: '1.0.0', enabled: true, digest: 'abc', nodeCount: 0n, flowCount: 0n,
  })
  vi.mocked(flowClient.listNodeTypes).mockResolvedValue(create(ListNodeTypesResponseSchema))
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, { plugins: [plugin] }))
  vi.mocked(pluginClient.inspectPluginRemoval)
    .mockResolvedValueOnce(create(InspectPluginRemovalResponseSchema, { installation: 'instance', pendingNodes: 1n, dependentCredentials: 1n }))
    .mockResolvedValueOnce(create(InspectPluginRemovalResponseSchema, { installation: 'instance', historicalNodes: 2n }))
  const view = mount(PluginsView, {
    global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } },
  })
  try {
    await flushPromises()
    expect(view.text()).toContain('No linked nodes')
    const remove = view.get('button[aria-label="Remove shop 1.0.0"]')
    await remove.trigger('click')
    await flushPromises()
    const dialog = () => document.querySelector('[role=dialog]')
    const action = (name: string) => Array.from(document.querySelectorAll<HTMLButtonElement>('[role=dialog] button')).find(b => b.textContent?.trim() === name)
    expect(dialog()?.textContent).toContain('unfinished run')
    expect(pluginClient.listPluginRemovalCredentials).toHaveBeenCalledWith(expect.objectContaining({ installation: 'instance' }))
    expect(dialog()?.textContent).toContain('Could not load accounts')
    expect(action('Remove')).toBeUndefined()
    expect(pluginClient.deletePlugin).not.toHaveBeenCalled()
    action('Check again')?.click()
    await flushPromises()
    expect(dialog()?.textContent).toContain('reinstalling the exact package')
    expect(pluginClient.deletePlugin).not.toHaveBeenCalled()
    action('Remove')?.click()
    await flushPromises()
    expect(pluginClient.deletePlugin).toHaveBeenCalledWith({
      package: 'shop', version: '1.0.0', installation: 'instance', acknowledgeHistory: true, forceDraftNodes: 0n,
    })
  } finally {
    view.unmount()
  }
})

it('requires fresh consent to force removal and only offers it for draft blockers', async () => {
  vi.mocked(pluginClient.deletePlugin).mockClear()
  const plugin = create(PluginVersionSchema, { package: 'shop', version: '1.0.0', digest: 'abc' })
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, { plugins: [plugin] }))
  const usage = { installation: 'instance', draftNodes: 1n, historicalNodes: 99n }
  vi.mocked(pluginClient.inspectPluginRemoval)
    .mockResolvedValueOnce(create(InspectPluginRemovalResponseSchema, { ...usage, publishedNodes: 1n }))
    .mockResolvedValueOnce(create(InspectPluginRemovalResponseSchema, usage))
    .mockResolvedValueOnce(create(InspectPluginRemovalResponseSchema, { ...usage, draftNodes: 2n }))
  const view = mount(PluginsView, {
    global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } },
  })
  try {
    await flushPromises()
    await view.get('button[aria-label="Remove shop 1.0.0"]').trigger('click')
    await flushPromises()
    const action = (name: string) => Array.from(document.querySelectorAll<HTMLButtonElement>('[role=dialog] button')).find(b => b.textContent?.trim() === name)
    const consent = () => document.querySelector<HTMLInputElement>('[role=dialog] input[type=checkbox]')?.click()
    expect(action('Force remove')).toBeUndefined()
    action('Check again')?.click()
    await flushPromises()
    expect(action('Force remove')?.disabled).toBe(true)
    consent()
    action('Check again')?.click()
    await flushPromises()
    expect(action('Force remove')?.disabled).toBe(true)
    expect(pluginClient.deletePlugin).not.toHaveBeenCalled()
    consent()
    await flushPromises()
    action('Force remove')?.click()
    await flushPromises()
    expect(pluginClient.deletePlugin).toHaveBeenCalledWith({
      package: 'shop', version: '1.0.0', installation: 'instance', acknowledgeHistory: true, forceDraftNodes: 2n,
    })
  } finally {
    view.unmount()
  }
})

it('discards late account details and requires reload after reinstallation', async () => {
  const plugin = create(PluginVersionSchema, { package: 'shop', version: '1.0.0', digest: 'abc' })
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, { plugins: [plugin] }))
  vi.mocked(pluginClient.inspectPluginRemoval)
    .mockResolvedValueOnce(create(InspectPluginRemovalResponseSchema, { installation: 'first', dependentCredentials: 1n }))
    .mockResolvedValueOnce(create(InspectPluginRemovalResponseSchema, { installation: 'second' }))
  const late = create(ListPluginRemovalCredentialsResponseSchema, { credentials: [{ id: 'old', name: 'Old account' }] })
  let resolve: (value: typeof late) => void = () => {}
  vi.mocked(pluginClient.listPluginRemovalCredentials).mockReturnValueOnce(new Promise(done => { resolve = done }))
  const view = mount(PluginsView, {
    global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } },
  })
  try {
    await flushPromises()
    await view.get('button[aria-label="Remove shop 1.0.0"]').trigger('click')
    await flushPromises()
    const buttons = () => Array.from(document.querySelectorAll<HTMLButtonElement>('[role=dialog] button'))
    buttons().find(b => b.textContent?.trim() === 'Check again')?.click()
    await flushPromises()
    resolve(late)
    await flushPromises()
    expect(document.querySelector('[role=dialog]')?.textContent).not.toContain('Old account')
    expect(buttons().map(b => b.textContent?.trim())).toEqual(['Close', 'Reload plugins'])
  } finally {
    view.unmount()
  }
})

it('distinguishes accounts selected in flows from available plugin credentials', async () => {
  const plugin = create(PluginVersionSchema, {
    package: 'shop', version: '2.0.0', nodeCount: 3n, flowCount: 2n, credentialUsage: {
      used: 1n, available: 2n,
      accounts: [{ id: 'prod', name: 'Production', flowCount: 2n, available: true, shared: true },
        { id: 'stage', name: 'Staging', available: true }],
    },
  })
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, { plugins: [plugin] }))
  const view = mount(PluginsView, {
    global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } },
  })
  try {
    await flushPromises()
    expect(view.text()).toContain('3 nodes in 2 flows')
    expect(view.get('button[aria-label="Remove shop 2.0.0"]').attributes('disabled')).toBeUndefined()
    expect(view.text().replace(/\s+/g, ' ')).toContain('1 used in saved flows · 2 available')
    const accounts = view.findAll('[aria-label="Plugin credentials"] a')
    expect(accounts[0]?.attributes('href')).toBe('/credentials?credential=prod')
    expect(accounts[0]?.text()).toMatch(/Production.*2 flows.*Shared/)
    expect(accounts[1]?.text()).toMatch(/Staging.*0 flows/)
  } finally {
    view.unmount()
  }
})

it('offers activation for the installed version without automatically granting permissions', async () => {
  const plugin = create(PluginVersionSchema, {
    package: 'demo', version: '2.0.0', requestedHosts: ['example.org'], requestsCredential: true,
    installation: 'installed-demo',
    operations: [{ kind: 'files.read', operation: 'binary-download' }, { kind: 'files.send', operation: 'binary-upload' },
      { kind: 'files.read', operation: 'choices:id' }],
    lookupsJson: JSON.stringify({ 'files.read': {
      labels: { id: '<b>File</b>', group: 'Folder' },
      routes: { id: {
        path: '/files/{group}', query: { live: { value: 'yes' } }, search: 'q',
        items: '/rows', label: ['/title', '/name'], detail: '/locale', value: '/id',
      } },
    } }),
  })
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, { plugins: [plugin] }))
  const view = mount(PluginsView, {
    attachTo: document.body,
    global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } },
  })
  try {
    await flushPromises()
    const marketplace = view.getComponent({ name: 'PluginMarketplace' })
    const click = (name: string) => {
      const button = Array.from(document.querySelectorAll('[role="dialog"] button')).find(b => b.textContent.trim() === name)
      if (!(button instanceof HTMLButtonElement)) throw new Error(`Missing ${name}`)
      button.click()
    }
    marketplace.vm.$emit('installed', plugin)
    await flushPromises()
    expect(document.body.textContent).toContain('Enable demo 2.0.0?')
    expect(document.body.textContent).toContain('binary-download · files.read')
    expect(document.body.textContent).toContain('Look up <b>File</b> (id)')
    expect(document.body.textContent).toContain('GET /files/{group} · sends Folder (group), live="yes", q=search text · reads /rows · shows /title or /name, /locale · stores /id')
    expect(document.querySelector('[role=dialog] b')).toBeNull()
    click('Accept all node permissions')
    await flushPromises()
    expect(document.body.textContent).toContain('3 of 3 selected')
    click('Not now')
    await flushPromises()
    expect(pluginClient.setPluginActivation).not.toHaveBeenCalled()
    marketplace.vm.$emit('installed', plugin)
    await flushPromises()
    click('Enable')
    await flushPromises()
    expect(pluginClient.setPluginActivation).toHaveBeenCalledWith({
      package: 'demo', version: '2.0.0', enabled: true, hosts: [], allowCredential: false, approvedTypes: [],
      installation: 'installed-demo',
      operations: [
        { kind: 'files.read', operation: 'binary-download', approved: false },
        { kind: 'files.send', operation: 'binary-upload', approved: false },
        { kind: 'files.read', operation: 'choices:id', approved: false },
      ],
    })
  } finally {
    view.unmount()
  }
})

it('submits individual grants once and discards a stale installation without retrying', async () => {
  const plugin = create(PluginVersionSchema, {
    package: 'files', version: '2.0.0', installation: 'old', requestedHosts: ['example.org'],
    requestsCredential: true, credentialRequests: [{ id: 'api', label: 'API' }],
    operations: [
      { kind: 'files.upload', operation: 'binary-upload' },
      { kind: 'files.upload', operation: 'binary-upload-raw' },
      { kind: 'files.download', operation: 'binary-download' },
    ],
  })
  const replacement = create(PluginVersionSchema, { ...plugin, installation: 'new' })
  vi.mocked(pluginClient.listPlugins)
    .mockResolvedValueOnce(create(ListPluginsResponseSchema, { plugins: [plugin] }))
    .mockResolvedValue(create(ListPluginsResponseSchema, { plugins: [replacement] }))
  vi.mocked(pluginClient.listPluginCredentials)
    .mockResolvedValueOnce(create(ListPluginCredentialsResponseSchema, {
      installation: 'old', candidates: [{ id: 'saved', targetType: 'api', origin: 'https://example.org' }],
    }))
    .mockResolvedValueOnce(create(ListPluginCredentialsResponseSchema, { installation: 'new' }))
  const activate = vi.mocked(pluginClient.setPluginActivation).mockClear()
    .mockRejectedValueOnce(new Error('installation changed; reload capabilities'))
  const view = mount(PluginsView, {
    attachTo: document.body,
    global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } },
  })
  try {
    await flushPromises()
    const marketplace = view.getComponent({ name: 'PluginMarketplace' })
    marketplace.vm.$emit('installed', plugin)
    await flushPromises()
    const click = async (label: string) => {
      const button = Array.from(document.querySelectorAll<HTMLButtonElement>('[role=dialog] button'))
        .find(b => b.textContent.trim() === label)
      if (!button) throw new Error(`Missing ${label}`)
      button.click()
      await flushPromises()
    }
    await click('Accept all node permissions')
    expect(activate).not.toHaveBeenCalled()
    expect(document.body.textContent).not.toContain('I trust this unsigned version')
    await click('Enable')
    expect(activate).toHaveBeenCalledTimes(1)
    expect(activate).toHaveBeenCalledWith({
      package: 'files', version: '2.0.0', installation: 'old', enabled: true,
      allowCredential: false, approvedTypes: [], hosts: [],
      operations: plugin.operations.map(({ kind, operation }) => ({ kind, operation, approved: true })),
    })
    expect(document.querySelector('[role=dialog]')).toBeNull()
    expect(view.text()).toContain('Installation changed')
    marketplace.vm.$emit('installed', replacement)
    await flushPromises()
    expect(document.body.textContent).toContain('0 of 3 selected')
    expect(activate).toHaveBeenCalledTimes(1)
  } finally {
    view.unmount()
  }
})

it('requires both the exact host and an explicit credential approval', async () => {
  vi.mocked(pluginClient.listPluginCredentials).mockResolvedValueOnce(create(ListPluginCredentialsResponseSchema, {
    installation: 'instance', signer: 'verified', candidates: [{
      name: 'Production', id: 'existing', origin: 'https://example.org', sourceVersion: '2.0.0',
      targetType: 'plugin:demo', revision: 'r1',
    }],
  }))
  const plugin = create(PluginVersionSchema, {
    package: 'demo', version: '2.1.0', requestedHosts: ['example.org'],
    credentialRequests: [{ id: 'plugin:demo', label: 'Demo API', origin: 'https://example.org', strategy: 'Bearer', bindings: ['example.orders (required)'] }],
  })
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, { plugins: [plugin] }))
  const view = mount(PluginsView, {
    attachTo: document.body,
    global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } },
  })
  try {
    await flushPromises()
    view.getComponent({ name: 'PluginMarketplace' }).vm.$emit('installed', plugin)
    await flushPromises()
    const [host, type, reuse] = document.querySelectorAll<HTMLInputElement>('[role="dialog"] input[type="checkbox"]')
    expect(reuse?.disabled).toBe(true)
    expect(type?.disabled).toBe(true)
    host?.click()
    await flushPromises()
    expect(type?.disabled).toBe(false)
    expect(type?.checked).toBe(false)
    type?.click()
    await flushPromises()
    expect(reuse?.checked).toBe(false)
    reuse?.click()
    await flushPromises()
    Array.from(document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')).find(b => b.textContent.trim() === 'Enable')?.click()
    await flushPromises()
    expect(pluginClient.setPluginActivation).toHaveBeenCalledWith({
      package: 'demo', version: '2.1.0', enabled: true, hosts: ['example.org'], allowCredential: false, approvedTypes: ['plugin:demo'],
      installation: 'instance', acknowledgeUnsigned: false,
      changes: [{ id: 'existing', targetType: 'plugin:demo', revision: 'r1', grant: true }],
    })
  } finally {
    view.unmount()
  }
})

it('lets the administrator add hosts for a credential type without a fixed origin', async () => {
  const plugin = create(PluginVersionSchema, {
    package: 'shop', version: '1.0.0', tenantHosts: true,
    credentialRequests: [{ id: 'plugin:shop', label: 'Shop token', origin: '', strategy: 'Bearer', bindings: ['shop.api (required)'] }],
  })
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, { plugins: [plugin] }))
  vi.mocked(pluginClient.setPluginActivation).mockClear()
  const view = mount(PluginsView, {
    attachTo: document.body,
    global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } },
  })
  try {
    await flushPromises()
    view.getComponent({ name: 'PluginMarketplace' }).vm.$emit('installed', plugin)
    await flushPromises()
    expect(document.body.textContent).toContain('Service URL per account on an approved host')
    const type = () => document.querySelector<HTMLInputElement>('[role="dialog"] input[value="plugin:shop"]')
    expect(type()?.disabled).toBe(true)
    const input = document.querySelector<HTMLInputElement>('[role="dialog"] input[aria-label="Host name to approve"]')
    if (!input) throw new Error('Missing host input')
    input.value = 'https://Shop.Example.com/rest'
    input.dispatchEvent(new Event('input'))
    input.form?.requestSubmit()
    await flushPromises()
    expect(document.body.textContent).toMatch(/shop\.example\.com\s+added by you/)
    expect(type()?.disabled).toBe(false)
    type()?.click()
    await flushPromises()
    Array.from(document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')).find(b => b.textContent.trim() === 'Enable')?.click()
    await flushPromises()
    expect(pluginClient.setPluginActivation).toHaveBeenCalledWith({
      package: 'shop', version: '1.0.0', enabled: true, hosts: ['shop.example.com'], allowCredential: false, approvedTypes: ['plugin:shop'],
    })
  } finally {
    view.unmount()
  }
})

it('approves a credential type with hosts from credentials without any host', async () => {
  const plugin = create(PluginVersionSchema, {
    package: 'any', version: '1.0.0', hostsFromCredentials: true,
    credentialRequests: [{ id: 'plugin:any', label: 'Shop token', origin: '', strategy: 'Bearer', bindings: ['shop.api (required)'] }],
  })
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, { plugins: [plugin] }))
  vi.mocked(pluginClient.setPluginActivation).mockClear()
  const view = mount(PluginsView, {
    attachTo: document.body,
    global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } },
  })
  try {
    await flushPromises()
    view.getComponent({ name: 'PluginMarketplace' }).vm.$emit('installed', plugin)
    await flushPromises()
    expect(document.body.textContent).toContain('any public HTTPS service URL')
    const type = document.querySelector<HTMLInputElement>('[role="dialog"] input[value="plugin:any"]')
    expect(type?.disabled).toBe(false)
    type?.click()
    await flushPromises()
    Array.from(document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')).find(b => b.textContent.trim() === 'Enable')?.click()
    await flushPromises()
    expect(pluginClient.setPluginActivation).toHaveBeenCalledWith({
      package: 'any', version: '1.0.0', enabled: true, hosts: [], allowCredential: false, approvedTypes: ['plugin:any'],
    })
  } finally {
    view.unmount()
  }
})

it('shows short exports for disabled versions and matches palette metadata by exact pin', async () => {
  const digest = 'a'.repeat(64)
  const pin = (kind: string, version: string) => `tenantpkg.demo.${kind}@${version}:${digest}`
  const type = pin('example.hello', '2.0.0')
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, {
    plugins: [
      { package: 'demo', version: '1.0.0', digest, kinds: [pin('example.hello', '1.0.0'), pin('example.other', '1.0.0')] },
      { package: 'demo', version: '2.0.0', digest, enabled: true, kinds: [type] },
    ],
  }))
  vi.mocked(flowClient.listNodeTypes).mockResolvedValue(create(ListNodeTypesResponseSchema, {
    types: [{ type, category: 'Examples', displayName: 'Hello Plugin', description: 'Adds a greeting.' }],
  }))
  const view = mount(PluginsView, { global: { plugins: [createPinia()], stubs: { PluginMarketplace: true, Dialog: true } } })
  await flushPromises()
  const lists = view.findAll('[aria-label="Exported nodes"]')
  expect(lists.map(list => list.findAll('code').map(node => node.text()))).toEqual([
    ['example.hello', 'example.other'], ['example.hello'],
  ])
  expect(lists[0]?.text()).not.toContain('Hello Plugin')
  expect(view.text()).toContain('Hidden from the node palette')
  expect(lists[1]?.text()).toContain('Palette → Examples →')
  expect(lists[1]?.text()).toContain('Hello Plugin')
  expect(lists[1]?.text()).toContain('Adds a greeting.')
  expect(view.text()).toContain(type)
  view.unmount()
})

it('shows the package icon of each installed version', async () => {
  vi.mocked(flowClient.listNodeTypes).mockResolvedValue(create(ListNodeTypesResponseSchema, {}))
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, {
    plugins: [
      create(PluginVersionSchema, {
        package: 'vash', version: '1.0.0',
        customIcon: { viewBox: '0 0 64 64', children: [{ tag: 'circle', attrs: { cx: '50', cy: '45', r: '5.5', fill: '#FF4B4B' } }] },
      }),
      create(PluginVersionSchema, { package: 'shop', version: '1.0.0', icon: 'server-cog' }),
      create(PluginVersionSchema, { package: 'plain', version: '1.0.0' }),
    ],
  }))
  const view = mount(PluginsView, { global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } } })
  await flushPromises()
  const icons = view.findAll('li h2').map(h2 => h2.element.closest('li')!.querySelector('svg')!)
  expect(icons[0].getAttribute('viewBox')).toBe('0 0 64 64')
  expect(icons[0].querySelector('circle')?.getAttribute('fill')).toBe('#FF4B4B')
  expect(icons[1].classList).toContain('lucide-server-cog')
  expect(icons[2].classList).toContain('lucide-package')
  view.unmount()
})

it('updates the compiled size once a plugin is loaded', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  vi.mocked(flowClient.listNodeTypes).mockResolvedValue(create(ListNodeTypesResponseSchema))
  const list = (compiledSizeBytes?: bigint, reportsCompiledSize = true) => create(ListPluginsResponseSchema, {
    reportsCompiledSize,
    plugins: [
      { package: 'shop', version: '1.0.0', installation: 'a', enabled: true, compiledSizeBytes },
      { package: 'accounts', version: '1.0.0', installation: 'b', enabled: true, credentialProvider: true },
    ],
  })
  const mocked = vi.mocked(pluginClient.listPlugins)
  const options = { global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } } }
  mocked.mockReset().mockResolvedValueOnce(list()).mockResolvedValue(list(3n * 1024n * 1024n))
  let view = mount(PluginsView, options)
  try {
    await flushPromises()
    expect(view.text().match(/Not loaded/g)).toHaveLength(1)
    await vi.advanceTimersByTimeAsync(3000)
    expect(view.text()).toContain('Compiled size: 3 MiB')
    expect(view.text()).not.toContain('Not loaded')
    await vi.advanceTimersByTimeAsync(9000)
    expect(mocked).toHaveBeenCalledTimes(2)
    view.unmount()

    mocked.mockReset().mockResolvedValue(list(undefined, false))
    view = mount(PluginsView, options)
    await flushPromises()
    await vi.advanceTimersByTimeAsync(9000)
    expect(view.text()).not.toMatch(/Not loaded|Compiled size/)
    expect(mocked).toHaveBeenCalledTimes(1)
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('asks for added HTTP access per account and clears it when the selection changes', async () => {
  const added = [{ method: 'DELETE', path: '/v3/calendars' }]
  vi.mocked(pluginClient.listPluginCredentials).mockResolvedValueOnce(create(ListPluginCredentialsResponseSchema, {
    installation: 'instance', signer: 'verified', candidates: [
      { id: 'read', name: 'Reader', origin: 'https://example.org', targetType: 'plugin:demo', revision: 'r1',
        routes: { id: 'read-review', access: 'read', accessLabel: 'Read only' } },
      { id: 'edit', name: 'Editor', origin: 'https://example.org', targetType: 'plugin:demo', revision: 'r2',
        routes: { id: 'edit-review', access: 'edit', accessLabel: 'Read and write', added } },
    ],
  }))
  const plugin = create(PluginVersionSchema, {
    package: 'demo', version: '2.1.0', requestedHosts: ['example.org'], approvedHosts: ['example.org'], approvedTypes: ['plugin:demo'],
    credentialRequests: [{ id: 'plugin:demo', label: 'Demo API', origin: 'https://example.org' }],
  })
  vi.mocked(pluginClient.listPlugins).mockResolvedValue(create(ListPluginsResponseSchema, { plugins: [plugin] }))
  const activate = vi.mocked(pluginClient.setPluginActivation).mockClear()
  const view = mount(PluginsView, {
    attachTo: document.body, global: { plugins: [createPinia()], stubs: { PluginMarketplace: true } },
  })
  try {
    await flushPromises()
    view.getComponent({ name: 'PluginMarketplace' }).vm.$emit('installed', plugin)
    await flushPromises()
    const box = (text: string) => Array.from(document.querySelectorAll('[role="dialog"] label'))
      .find(l => l.textContent.trim().startsWith(text))?.querySelector('input')
    const toggle = async (text: string) => {
      const input = box(text)
      if (!input) throw new Error(`Missing ${text}`)
      input.click()
      await flushPromises()
    }
    const enable = () => Array.from(document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'))
      .find(b => b.textContent.trim() === 'Enable')
    await toggle('Reader')
    expect(box('Allow this additional')).toBeUndefined()
    expect(enable()?.disabled).toBe(false)
    await toggle('Editor')
    expect(document.body.textContent).toContain('DELETE /v3/calendars and every path below it')
    expect(enable()?.disabled).toBe(true)
    await toggle('Allow this additional')
    expect(enable()?.disabled).toBe(false)
    await toggle('Editor')
    await toggle('Editor')
    expect(box('Allow this additional')?.checked).toBe(false)
    expect(enable()?.disabled).toBe(true)
    await toggle('Allow this additional')
    enable()?.click()
    await flushPromises()
    expect(activate.mock.lastCall?.[0].changes).toEqual([
      { id: 'read', revision: 'r1', targetType: 'plugin:demo', grant: true },
      { id: 'edit', revision: 'r2', targetType: 'plugin:demo', grant: true, routeReview: 'edit-review' },
    ])
  } finally {
    view.unmount()
  }
})
