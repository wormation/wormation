import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'

// The smoke stack shares one bootstrap user. Transfer test workspaces to
// another owner so unrelated tests still exercise single-tenant sign-in.
export function releaseTestTenants(slug: string) {
  test.afterEach(async ({ baseURL }) => {
    if (!baseURL) throw Error('Missing test URL')
    const transport = createTestTransport(baseURL)
    const auth = createClient(AuthService, transport)
    const team = createClient(TeamService, transport)
    const { user, token } = await auth.login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
    if (!user) throw Error('Missing bootstrap user')
    const caller = { headers: { authorization: `Bearer ${token}` } }
    for (const tenant of (await team.listTenants({}, caller)).tenants) {
      if (tenant.slug !== slug) continue
      await team.switchTenant({ tenantId: tenant.id }, caller)
      const email = `owner-${tenant.id}@example.test`
      const invitation = await team.invite({ email, role: 'editor' }, caller)
      const owner = await team.redeemInvitation({ token: invitation.token, displayName: 'Fixture owner', password: 'fixture-owner-password' })
      if (!owner.user) throw Error('Missing owner')
      await team.setMember({ userId: owner.user.id, role: 'owner' }, caller)
      await team.setMember({ userId: user.id }, caller)
    }
  })
}
