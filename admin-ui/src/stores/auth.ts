import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref } from 'vue'

import { authClient, teamClient } from '@/api/client'
import { clearSession, csrfToken } from '@/api/session'
import { forgetPushDevice, pushDevice, reconcilePushAccount } from '@/lib/approvalPush'
import { passkeyLogin } from '@/lib/passkeys'
import type { LoginResponse, User } from '@/gen/wormation/v1/auth_pb'
import type { TenantMembership } from '@/gen/wormation/v1/team_pb'

export const useAuthStore = defineStore('auth', () => {
  const user = ref<User>()
  const tenants = ref<TenantMembership[]>([])
  const loadingTenants = ref(false)
  const switchingTenant = ref<string>()
  const tenantContextStale = ref(false)
  const tenantNavigationApproved = ref(false)
  /** The page that could not open because the session check failed without a verdict. */
  const unverifiedPath = ref<string>()
  const edits = new Set<{ dirty: () => boolean; confirmLeave: () => boolean }>()
  const changes = typeof window.BroadcastChannel === 'function' ? new BroadcastChannel('wormation-tenant') : undefined
  const activeTenant = computed(() => tenants.value.find(({ id }) => id === user.value?.tenantId))
  const loggedIn = computed(() => !!user.value)
  const needsTenantSelection = computed(() => !!user.value && (user.value.tenantSelectionRequired || !user.value.tenantId))
  const installationAdmin = computed(() => user.value?.superAdmin === true)
  const administrator = computed(() => user.value?.role === 'admin' || user.value?.role === 'owner')
  const editor = computed(() => administrator.value || user.value?.role === 'editor')
  const operator = computed(() => editor.value || user.value?.role === 'operator')

  if (changes) {
    changes.onmessage = (event: MessageEvent<unknown>) => {
      const notice = event.data
      if (!user.value || typeof notice !== 'object' || notice === null
        || !('userId' in notice) || notice.userId !== user.value.id
        || !('tenantId' in notice) || typeof notice.tenantId !== 'string') return
      tenantContextStale.value = notice.tenantId !== user.value.tenantId
    }
    onScopeDispose(() => changes.close())
  }

  function registerTenantLeave(dirty: () => boolean, confirmLeave: () => boolean) {
    const guard = { dirty, confirmLeave }
    edits.add(guard)
    onScopeDispose(() => { edits.delete(guard) })
  }

  function hasTenantEdits() {
    return [...edits].some(({ dirty }) => dirty())
  }

  function confirmTenantLeave() {
    return [...edits].every(({ confirmLeave }) => confirmLeave())
  }

  function reloadTenant() {
    if (!confirmTenantLeave()) return
    tenantNavigationApproved.value = true
    window.location.replace('/flows')
  }

  async function finishLogin(res: LoginResponse) {
    if (res.user) await reconcilePushAccount(res.user.id)
    user.value = res.user
  }

  async function login(email: string, password: string) {
    clearSession()
    await finishLogin(await authClient.login({ email, password, browserSession: true }))
  }

  async function loginWithPasskey(signal: AbortSignal) {
    clearSession()
    await finishLogin(await passkeyLogin(signal))
  }

  /**
   * Loads the current user once per page load. The API client clears a session the server rejects.
   * Returns false if the check failed for another reason, such as a cancelled request, and keeps the session.
   */
  async function restore(): Promise<boolean> {
    if (!csrfToken() || user.value) return true
    try {
      user.value = (await authClient.getCurrentUser({})).user
      if (user.value) await reconcilePushAccount(user.value.id)
      return true
    } catch {
      return !csrfToken()
    }
  }

  async function logout() {
    try {
      const deviceId = pushDevice()
      try {
        await authClient.logout(deviceId ? { deviceId } : {})
      } finally {
        if (deviceId) await forgetPushDevice()
      }
    } finally {
      clear()
    }
  }

  async function switchTenant(tenantId: string, destination?: string) {
    const actor = user.value
    if (!actor || tenantId === actor.tenantId || switchingTenant.value || tenantContextStale.value) return
    if (!confirmTenantLeave()) return
    switchingTenant.value = tenantId
    try {
      await teamClient.switchTenant({ tenantId })
      changes?.postMessage({ userId: actor.id, tenantId })
      // Reload the app so every store starts with the new tenant's context.
      tenantNavigationApproved.value = true
      if (destination) window.location.replace(destination)
      else window.location.reload()
    } catch (error) {
      switchingTenant.value = undefined
      throw error
    }
  }

  function clear() {
    clearSession()
    user.value = undefined
    tenants.value = []
    switchingTenant.value = undefined
    tenantContextStale.value = false
    tenantNavigationApproved.value = false
    unverifiedPath.value = undefined
  }

  return {
    user, tenants, loadingTenants, activeTenant, loggedIn, needsTenantSelection, installationAdmin, administrator, editor, operator,
    switchingTenant, switchTenant, login, loginWithPasskey, restore, logout, clear,
    tenantContextStale, tenantNavigationApproved, unverifiedPath, registerTenantLeave, hasTenantEdits, reloadTenant,
  }
})
