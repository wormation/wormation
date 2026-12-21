import { Code, createClient } from '@connectrpc/connect'
import { chooseFlowAction } from './flowActions'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

test('browse, create and select environments and manage their variables', async ({ page, browser, baseURL }) => {
  test.setTimeout(60_000)
  if (!baseURL) throw new Error('The environment test requires the Playwright base URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const admin = await auth.login(account)
  const options = { headers: { Authorization: `Bearer ${admin.token}` } }
  const versions = createClient(VersionService, transport)
  const flows = createClient(FlowService, transport)
  const fixture = await flows.createFlow({ name: 'Environment test flow' }, options)
  if (!fixture.flow) throw new Error('Expected a new flow')
  await versions.setVariable({ variable: { environment: 'env_prod', name: 'service_url', valueJson: '"production"' } }, options)

  await page.goto('/environments?environment=env_prod')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const list = page.getByRole('navigation', { name: 'Environments', exact: true })
  await expect(list.getByRole('link').first()).toHaveText('default')
  await expect(list.getByRole('link', { name: 'env_prod' })).toHaveAttribute('aria-current', 'page')
  await expect(page.getByRole('table').getByText('"production"')).toBeVisible()
  await page.getByRole('searchbox', { name: 'Search environments' }).fill('prod')
  await expect(list.getByRole('link')).toHaveText(['env_prod'])
  await page.getByRole('link', { name: 'Manage variables' }).click()
  await expect(page).toHaveURL(/\/admin\/settings\/environment-variables\?environment=env_prod$/)

  await page.getByRole('button', { name: 'New environment' }).click()
  const create = page.getByRole('dialog', { name: 'New environment' })
  await create.getByLabel('Environment name').fill('bad name')
  await create.getByRole('button', { name: 'Create environment' }).click()
  await expect(create.getByRole('alert')).toContainText('starting with a letter or underscore')
  await create.getByLabel('Environment name').fill('env_prod')
  await create.getByRole('button', { name: 'Create environment' }).click()
  await expect(create.getByRole('alert')).toContainText('already exists')
  await create.getByLabel('Environment name').fill('env_qa')
  await create.getByRole('button', { name: 'Create environment' }).click()
  await expect(page).toHaveURL(/environment=env_qa$/)
  await expect(page.getByText('No variables in this environment.')).toBeVisible()

  await page.getByRole('button', { name: 'Add variable' }).click()
  const add = page.getByRole('dialog', { name: 'Add variable' })
  await add.getByLabel('Variable name').fill('service_url')
  await add.getByLabel('Value (JSON)').fill('invalid')
  await add.getByRole('button', { name: 'Save variable' }).click()
  await expect(add.getByRole('alert')).toContainText('valid JSON')
  await expect(add.getByLabel('Value (JSON)')).toHaveValue('invalid')
  await add.getByLabel('Value (JSON)').fill('null')
  await add.getByRole('button', { name: 'Save variable' }).click()
  const table = page.getByRole('table')
  await expect(table.getByText('null', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Edit service_url' }).click()
  const edit = page.getByRole('dialog', { name: 'Edit variable' })
  await expect(edit.getByLabel('Variable name')).not.toBeEditable()
  await edit.getByLabel('Value (JSON)').fill('42')
  await edit.getByRole('button', { name: 'Cancel' }).click()
  await expect(table.getByText('null', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Edit service_url' }).click()
  await edit.getByLabel('Value (JSON)').fill('42')
  await edit.getByRole('button', { name: 'Save variable' }).click()
  await expect(table.getByText('42', { exact: true })).toBeVisible()

  // Keyboard activation uses the link's normal history entry.
  const production = list.getByRole('link', { name: 'env_prod' })
  await production.focus()
  await production.press('Enter')
  await expect(table.getByText('"production"')).toBeVisible()
  await page.goBack()
  await expect(table.getByText('42', { exact: true })).toBeVisible()
  await page.goForward()
  await expect(table.getByText('"production"')).toBeVisible()

  const variablesPath = '**/wormation.v1.VersionService/ListVariables'
  let release: (() => void) | undefined
  const hold = new Promise<void>((resolve) => { release = resolve })
  await page.route(variablesPath, async (route) => {
    const response = await route.fetch()
    await hold
    // The view cancels this request when it moves on to the next environment.
    await route.fulfill({ response }).catch(() => undefined)
  }, { times: 1 })
  try {
    const pending = page.waitForRequest(variablesPath)
    await list.getByRole('link', { name: 'env_qa' }).click()
    await pending
    await expect(table).toHaveCount(0)
    await production.click()
    await expect(table.getByText('"production"')).toBeVisible()
  } finally {
    release?.()
  }

  await list.getByRole('link', { name: 'env_qa' }).click()
  await page.getByRole('button', { name: 'Remove service_url' }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Remove variable' }).click()
  await expect(page.getByText('No variables in this environment.')).toBeVisible()
  await page.setViewportSize({ width: 390, height: 844 })
  await page.reload()
  await expect(list.getByRole('link', { name: 'env_qa' })).toHaveAttribute('aria-current', 'page')
  await expect(page.getByText('No variables in this environment.')).toBeVisible()

  await page.goto('/environments?environment=unavailable_environment')
  await expect(page.getByText('This environment is unavailable.', { exact: false })).toBeVisible()
  await page.goto('/environments?environment=env_prod')
  await page.getByRole('checkbox', { name: 'Include variables' }).check()
  const source = page.getByRole('combobox', { name: 'Source environment' })
  const target = page.getByRole('combobox', { name: 'Target environment' })
  await expect(source).toHaveText('env_prod')
  await target.click()
  await page.getByRole('option', { name: 'env_qa', exact: true }).click()
  await expect(source).toHaveText('env_prod')
  await page.getByLabel('Bundle JSON').setInputFiles({
    name: 'variables.json',
    mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify({ format: 1, variables: { service_url: 'imported' }, flows: [] })),
  })
  await page.getByRole('button', { name: 'Import bundle' }).click()
  await expect(page.getByText('Imported 0 inactive draft(s)')).toBeVisible()
  await list.getByRole('link', { name: 'env_qa' }).click()
  await expect(table.getByText('"imported"')).toBeVisible()

  await page.goto('/admin/settings/git-sync')
  const gitEnvironment = page.getByRole('combobox', { name: 'Environment for new drafts' })
  await gitEnvironment.click()
  await page.getByRole('option', { name: 'env_qa', exact: true }).click()
  await expect(gitEnvironment).toHaveText('env_qa')

  await page.goto(`/flows/${fixture.flow.id}`)
  await chooseFlowAction(page, 'Flow settings')
  const settings = page.getByRole('dialog', { name: 'Flow settings' })
  await settings.getByRole('combobox', { name: 'Settings section' }).click()
  await page.getByRole('option', { name: 'Runs' }).click()
  const picker = settings.getByRole('combobox', { name: 'Environment', exact: true })
  await expect(picker).toHaveText('default')
  await picker.click()
  await page.getByRole('option', { name: 'env_qa', exact: true }).click()
  await expect(picker).toHaveText('env_qa')

  const team = createClient(TeamService, transport)
  const editor = { email: 'environment-editor@example.test', password: 'browser-editor-password' }
  const invitation = await team.invite({ email: editor.email, role: 'editor' }, options)
  await team.redeemInvitation({ token: invitation.token, displayName: 'Environment editor', password: editor.password })
  const session = await auth.login(editor)
  const delegated = { headers: { Authorization: `Bearer ${session.token}` } }
  await expect(versions.createEnvironment({ name: 'denied' }, delegated)).rejects.toMatchObject({ code: Code.PermissionDenied })
  await expect(versions.setVariable({ variable: { environment: 'env_qa', name: 'region', valueJson: '0' } }, delegated))
    .rejects.toMatchObject({ code: Code.PermissionDenied })
  const editorPage = await browser.newPage()
  try {
    await editorPage.goto(`${baseURL}/environments?environment=env_prod`)
    await editorPage.getByLabel('Email', { exact: true }).fill(editor.email)
    await editorPage.getByLabel('Password', { exact: true }).fill(editor.password)
    await editorPage.getByRole('button', { name: 'Sign in', exact: true }).click()
    await expect(editorPage.getByRole('table').getByText('"production"')).toBeVisible()
    await expect(editorPage.getByRole('link', { name: 'Manage variables' })).toHaveCount(0)
    await expect(editorPage.getByRole('button', { name: 'New environment' })).toHaveCount(0)
  } finally {
    await editorPage.close()
  }
})
