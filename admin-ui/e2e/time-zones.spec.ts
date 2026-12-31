import { Code, createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { chooseFlowAction } from './flowActions'
import { createTestTransport } from './transport'

test('inherit the tenant zone, review a schedule and publish a new default without changing the graph', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Missing test URL')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL)
  const { token, user } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const team = createClient(TeamService, transport)
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const versions = createClient(VersionService, transport)
  const current = (await team.listTenants({}, auth)).tenants.find(t => t.id === user?.tenantId)
  if (!current) throw new Error('No current tenant')
  const profile = { name: current.name, description: current.description, tags: current.tags }
  const setZone = (timezone: string) => team.updateTenantProfile({ ...profile, timezone }, auth)
  await expect(setZone('Invalid/Zone')).rejects.toMatchObject({ code: Code.InvalidArgument })
  await page.goto('/admin/settings/tenant-profile')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'Default time zone' }).click()
  await page.getByLabel('Search time zones').fill('Berlin')
  await page.getByRole('option', { name: 'Europe/Berlin' }).click()
  try {
    await page.getByRole('button', { name: 'Save details' }).click()
    await expect(page.getByText('Tenant details saved')).toBeVisible()
    expect((await team.updateTenantProfile(profile, auth)).tenant?.timezone).toBe('Europe/Berlin')
    const { flow } = await flows.createFlow({ name: 'Daily report' }, auth)
    if (!flow) throw new Error('No new flow')
    expect(flow.settings?.timezone).toBe('tenant')
    const expression = "toDateString('2026-07-01T22:30:45Z')"
    const nodes = [
      { id: 'clock', type: 'trigger.cron', configJson: '{"expression":"0 9 * * *"}' },
      { id: 'report', type: 'core.set', x: 300, configJson: JSON.stringify({ assignments: [{ name: 'day', value: `{{ ${expression} }}` }] }) },
    ]
    const edges = [{ from: 'clock', to: 'report' }]
    const legacy = await flows.saveFlow({ importDraft: true, flow: { name: 'Legacy clock', nodes, edges } }, auth)
    if (!legacy.flow) throw new Error('No imported flow')
    expect(legacy.flow.settings?.timezone).toBe('UTC')
    const legacyRun = await runs.startRun({ flowId: legacy.flow.id, draft: legacy.flow }, auth)
    expect(await runs.getRun({ runId: legacyRun.runId }, auth)).toMatchObject({
      state: { run: { flowVersion: legacy.flow.draftVersion } }, definition: { settings: { timezone: 'UTC' } },
    })
    const { flow: saved } = await flows.saveFlow({
      flow: { id: flow.id, name: flow.name, nodes, edges, settings: { tags: ['old-client'] } },
      expectedDraftVersion: flow.draftVersion,
    }, auth)
    expect(saved?.settings?.timezone).toBe('tenant')
    expect(await flows.previewExpression({ expression, timezone: 'tenant' }, auth))
      .toMatchObject({ resultJson: '"2026-07-02"', effectiveTimezone: 'Europe/Berlin' })
    expect((await flows.previewExpression({ expression, timezone: 'UTC' }, auth)).resultJson).toBe('"2026-07-01"')
    await expect(flows.previewExpression({ expression, timezone: 'Invalid/Zone' }, auth))
      .rejects.toMatchObject({ code: Code.InvalidArgument })
    const url = `/flows/${flow.id}`
    await page.goto(url)
    const openSettings = () => chooseFlowAction(page, 'Flow settings')
    await openSettings()
    await expect(page.locator('#flow-timezone')).toHaveText('Use tenant default (Europe/Berlin)')
    await page.getByRole('dialog', { name: 'Flow settings' }).getByRole('button', { name: 'Cancel' }).click()
    const tile = (name: string) => page.locator('.rm-node').filter({ hasText: name }).locator('.node-tile')
    await tile('Schedule').dblclick()
    await expect(page.locator('#clock-timezone')).toHaveText('Use flow default (Europe/Berlin)')
    await page.locator('#clock-timezone').click()
    await page.getByRole('option', { name: 'UTC', exact: true }).click()
    await expect(page.getByText('Schedule override')).toBeVisible()
    await page.locator('#clock-timezone').click()
    await page.getByRole('option', { name: 'Use flow default (Europe/Berlin)' }).click()
    const publish = page.getByRole('button', { name: 'Publish', exact: true })
    const confirm = page.getByRole('button', { name: 'Confirm publish' })
    const review = page.getByRole('region', { name: 'Version diff' })
    await publish.click()
    await expect(review).toContainText(/Europe\/Berlin · Next occurrence: .*T09:00:00\+0[12]:00/)
    await confirm.click()
    await expect(review).toBeHidden()
    await tile('Edit Fields').dblclick()
    await page.getByRole('button', { name: 'Expand expression and preview' }).click()
    const dialog = page.getByRole('dialog', { name: 'Edit expression' })
    await expect(dialog.getByText('Tenant default: Europe/Berlin')).toBeVisible()
    await expect(dialog.locator('pre')).toHaveText('"2026-07-02"')
    const { runId } = await runs.startRun({
      flowId: flow.id, draft: { nodes, edges, settings: { tags: ['old-client'] } },
    }, auth)
    expect((await runs.getRun({ runId }, auth)).state?.run?.flowVersion).toBe(2n)
    await setZone('America/New_York')
    const schedules = async () => (await flows.listSchedules({ flowId: flow.id }, auth)).schedules
    expect(await schedules()).toMatchObject([{ nodeId: 'clock', version: 2n, timezone: 'Europe/Berlin', inherited: true }])
    await expect(dialog.getByText('Tenant default: America/New_York')).toBeVisible()
    await expect(dialog.locator('pre')).toHaveText('"2026-07-01"')
    await dialog.getByRole('button', { name: 'Cancel' }).click()
    const recorded = { runId, nodeId: 'clock', expression }
    expect(await flows.previewExpression(recorded, auth))
      .toMatchObject({ resultJson: '"2026-07-02"', effectiveTimezone: 'Europe/Berlin' })
    expect(await flows.previewExpression({ ...recorded, timezone: 'tenant' }, auth))
      .toMatchObject({ resultJson: '"2026-07-01"', effectiveTimezone: 'America/New_York' })
    await expect(page.getByText('Unpublished time zone change')).toBeVisible()
    await publish.click()
    await expect(review).toContainText('Europe/Berlin → America/New_York')
    await expect(review).toContainText(/Next occurrence: .*T09:00:00-0[45]:00/)
    await setZone('Asia/Tokyo')
    await confirm.click()
    await expect(page.getByRole('dialog').getByRole('alert')).toContainText('time zone changed')
    await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).first().click()
    await setZone('America/New_York')
    await page.reload()
    await publish.click()
    await expect(review).toContainText('Europe/Berlin → America/New_York')
    await confirm.click()
    await expect(review).toBeHidden()
    await expect(publish).toBeDisabled()
    const next = (await flows.getFlow({ id: flow.id }, auth)).flow
    expect(next?.publishedVersion).toBe(3n)
    expect(await schedules()).toMatchObject([{ version: 3n, timezone: 'America/New_York' }])
    expect(await versions.compareVersions({ flowId: flow.id, fromVersion: 2n, toVersion: 3n }, auth))
      .toMatchObject({ fromTimezone: 'Europe/Berlin', toTimezone: 'America/New_York' })
    await chooseFlowAction(page, 'Version history')
    await expect(review).toContainText('Published time zone: America/New_York → Europe/Berlin')
    await page.getByRole('dialog', { name: 'Version history' }).getByRole('button', { name: 'Close', exact: true }).first().click()
    await openSettings()
    await page.locator('#flow-timezone').click()
    await page.getByRole('option', { name: 'UTC', exact: true }).click()
    await page.getByRole('button', { name: 'Save settings' }).click()
    await expect(page.getByRole('dialog', { name: 'Flow settings' })).toBeHidden()
    await expect(publish).toBeEnabled()
    expect((await flows.getFlow({ id: flow.id }, auth)).flow?.settings?.timezone).toBe('UTC')
    const restored = await versions.restoreVersion({ flowId: flow.id, expectedDraftVersion: 4n, version: 2n }, auth)
    expect(restored.flow?.settings?.timezone).toBe('tenant')
    expect(restored.flow?.publishedVersion).toBe(3n)
    expect(await schedules()).toMatchObject([{ version: 3n, draftVersion: 5n, timezone: 'America/New_York' }])
    await page.goto(`${url}?run=${runId}`)
    await chooseFlowAction(page, 'View retention and time zone')
    const details = page.getByRole('dialog', { name: 'Flow settings' })
    await expect(details.getByText('Recorded run: Europe/Berlin')).toBeVisible()
    await page.keyboard.press('Escape')
    await page.getByRole('button', { name: 'Back to editor' }).click()
    await openSettings()
    await expect(details.locator('#flow-timezone')).toHaveText('Use tenant default (America/New_York)')
  } finally {
    await setZone(current.timezone)
  }
})
