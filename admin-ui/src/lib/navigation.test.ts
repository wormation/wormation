import { create } from '@bufbuild/protobuf'
import { createPinia, setActivePinia } from 'pinia'
import { describe, expect, it } from 'vitest'

import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { router } from '@/router'
import { useAuthStore } from '@/stores/auth'

import { adminSettingsPath, adminSettingsSections, navigation, primaryNavigation, visibleAdminSettings } from './navigation'

const build = ['/flows', '/library']
const run = ['/executions', '/approvals', '/chat']
const data = ['/tables', '/kv-store', '/dashboards']
const configure = ['/ai', '/credentials', '/variables']
const viewerLinks = [build, data]
const operatorLinks = [build, run, data]
const editorLinks = [build, run, data, configure]
const tenantSections = ['team', 'tenant-profile', 'retention', 'plugins', 'environments', 'git-sync', 'workflow-endpoints', 'flow-assistant', 'oauth-apps', 'secret-managers']
const installationSections = ['authentication', 'system', 'changelog', 'workers', 'tenants', 'network-access', 'deployment-environment', 'appearance']

describe('role-aware navigation', () => {
  it.each([
    { role: 'viewer', superAdmin: false, primary: viewerLinks, sections: [] },
    { role: 'operator', superAdmin: false, primary: operatorLinks, sections: [] },
    { role: 'editor', superAdmin: false, primary: editorLinks, sections: [] },
    { role: 'admin', superAdmin: false, primary: editorLinks, sections: tenantSections },
    { role: 'owner', superAdmin: false, primary: editorLinks, sections: tenantSections },
    { role: 'viewer', superAdmin: true, primary: viewerLinks, sections: installationSections },
    { role: 'owner', superAdmin: true, primary: editorLinks, sections: [...tenantSections, ...installationSections] },
  ])('shows and guards the expected entries for $role (installation admin: $superAdmin)', async ({ role, superAdmin, primary, sections }) => {
    setActivePinia(createPinia())
    const auth = useAuthStore()
    auth.user = create(UserSchema, { role, superAdmin, tenantId: 'active' })
    const visible = navigation.filter((entry) => entry.visible(auth))

    expect(primaryNavigation(auth).map((entries) => entries.map((entry) => entry.to))).toEqual(primary)
    expect(visible.filter((entry) => entry.group === 'primary').map((entry) => entry.to)).toEqual(primary.flat())
    expect(visible.filter((entry) => entry.group === 'account').map((entry) => entry.to))
      .toEqual(['/profile', ...(sections.length ? [adminSettingsPath] : []), '/api-tokens', '/mcp-connections', '/licenses'])
    expect(visibleAdminSettings(auth).map((section) => section.path)).toEqual(sections)

    for (const entry of navigation) {
      expect(router.resolve(entry.to).meta.title, entry.to).toBe(entry.label)
      await router.push(entry.to)
      const [first] = sections
      const destination = entry.to === adminSettingsPath && first ? `${adminSettingsPath}/${first}`
        : entry.to
      expect(router.currentRoute.value.path, entry.to).toBe(entry.visible(auth) ? destination : '/flows')
    }

    for (const section of adminSettingsSections) {
      const path = `${adminSettingsPath}/${section.path}`
      expect(router.resolve(path).meta.title).toBe(section.label)
      await router.push(path)
      expect(router.currentRoute.value.path, path).toBe(sections.includes(section.path) ? path : '/flows')
    }

    for (const oldPath of ['/environments', `${adminSettingsPath}/environment-variables`]) {
      await router.push(`${oldPath}?environment=qa`)
      const path = auth.administrator ? `${adminSettingsPath}/environments` : '/variables'
      expect(router.currentRoute.value.fullPath).toBe(auth.editor ? `${path}?environment=qa` : '/flows')
    }

    for (const oldPath of ['/team', '/plugins', '/system']) {
      await router.push(oldPath)
      const path = sections.includes(oldPath.slice(1)) ? `${adminSettingsPath}${oldPath}` : '/flows'
      expect(router.currentRoute.value.path, oldPath).toBe(path)
    }

    for (const path of ['/flows/health', '/published-fleet']) {
      await router.push(path)
      expect(router.currentRoute.value.name, path).toBe(role === 'viewer' ? 'flows' : 'flow-health')
    }
  })

  it.each([['viewer', 'flow-webhooks'], ['operator', 'flow-health']])('opens the flow overview for %s on %s', async (role, name) => {
    setActivePinia(createPinia())
    useAuthStore().user = create(UserSchema, { role, tenantId: 'active' })
    await router.push('/flows')
    await router.push('/flows/overview')
    expect(router.currentRoute.value.name).toBe(name)
    await router.push('/flows/webhooks')
    expect(router.currentRoute.value.name).toBe('flow-webhooks')
    await router.push('/flows/schedules')
    expect(router.currentRoute.value.name).toBe('flow-schedules')
    expect(router.currentRoute.value.meta.help).toBe('flow-schedules')
    await router.push('/flows/updates')
    expect(router.currentRoute.value.name).toBe('flow-updates')
    await router.push('/flows/data-flow-map')
    expect(router.currentRoute.value.name).toBe('data-flow-map')
  })

  it('keeps the settings deep link when sign-in is required', async () => {
    setActivePinia(createPinia())
    const deepLink = `${adminSettingsPath}/environment-variables?environment=staging`
    await router.push(`${adminSettingsPath}/environment-variables?environment=staging`)
    expect(router.currentRoute.value.name).toBe('login')
    expect(router.currentRoute.value.query.redirect).toBe(deepLink)

    useAuthStore().user = create(UserSchema, { superAdmin: true, tenantSelectionRequired: true })
    await router.replace(deepLink)
    expect(router.currentRoute.value.name).toBe('select-tenant')
    expect(router.currentRoute.value.query.redirect).toBe(deepLink)
    await router.push('/invite')
    expect(router.currentRoute.value.name).toBe('invite')
    useAuthStore().user = create(UserSchema, { role: 'admin', tenantId: 'active' })
    await router.replace(deepLink)
    expect(router.currentRoute.value.fullPath).toBe(`${adminSettingsPath}/environments?environment=staging`)
    await router.push('/help/admin-settings/environment-variables')
    expect(router.currentRoute.value.path).toBe('/help/variables')
  })
})
