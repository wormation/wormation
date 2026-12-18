import { create, toBinary } from '@bufbuild/protobuf'
import { Code } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'
import { grpcError, grpcSuccess } from './grpc'

import { ListCredentialsResponseSchema } from '../src/gen/wormation/v1/credential_pb'
import { GetRunResponseSchema } from '../src/gen/wormation/v1/run_pb'

import { releaseTestTenants } from './tenant-fixture'

const errorList = (page: Page) => page.getByRole('list', { name: 'Error notifications' })

releaseTestTenants('notification-test-tenant')

async function login(page: Page) {
  await page.goto('/')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByRole('button', { name: 'New flow', exact: true })).toBeVisible()
}

test('validation errors stay open, stack, and copy full details even on a narrow screen', async ({ context, page }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  const message = `The request node needs a URL.\nCheck the value on the request node.\n${'x'.repeat(650)}`
  await page.route('**/wormation.v1.FlowService/SaveFlow', (route) => grpcError(route, Code.InvalidArgument, message))
  let startCode = Code.Unavailable
  await page.route('**/wormation.v1.RunService/StartRun', (route) => grpcError(route, startCode, 'Service is restarting.'))
  await login(page)
  await page.getByRole('button', { name: 'New flow', exact: true }).click()
  const name = page.getByRole('textbox', { name: 'Flow name' })
  await expect(name).toHaveValue('Untitled flow')
  await name.fill('Validation example')
  const save = page.getByRole('button', { name: /^Save draft/ })
  await save.click()
  const errors = errorList(page)
  const validation = errors.getByRole('listitem').filter({ hasText: 'Could not save the flow' })
  const details = validation.getByRole('button', { name: 'Show details' })
  await expect(validation.getByText('The request node needs a URL.…')).toBeVisible()
  await save.click()
  const execute = page.getByRole('button', { name: 'Execute', exact: true })
  await execute.click()
  const unavailable = errors.getByRole('listitem').filter({ hasText: 'Could not start the flow' })
  await expect(unavailable).toContainText('Service is restarting.')
  await expect(errors.getByRole('listitem')).toHaveCount(2)
  await expect(unavailable.getByRole('button', { name: 'Show details' })).not.toBeFocused()
  startCode = Code.Canceled
  await execute.click()
  await expect(execute).toBeEnabled()
  await expect(errors.getByRole('listitem')).toHaveCount(2)

  await validation.getByRole('button', { name: 'Dismiss error' }).focus()
  await page.keyboard.press('Tab')
  const copy = validation.getByRole('button', { name: 'Copy error' })
  await expect(copy).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(validation.getByRole('button', { name: 'Copied' })).toBeVisible()
  const copied = await page.evaluate(() => navigator.clipboard.readText())
  expect(copied).toContain(message)
  expect(copied).toContain('gRPC status: InvalidArgument')
  expect(copied).toContain('Next step: Check the flow settings')
  await page.keyboard.press('Tab')
  await expect(details).toBeFocused()
  await page.keyboard.press('Enter')
  const dialog = page.getByRole('dialog', { name: 'Could not save the flow' })
  const report = dialog.getByRole('textbox', { name: 'Full error report' })
  await expect(report).toBeFocused()
  await expect(report).toHaveValue(copied)
  await page.setViewportSize({ width: 320, height: 600 })
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme })
    await expect(page.locator('html')).toHaveAttribute('data-scheme', `default-${scheme}`)
    expect(await report.evaluate((field) => field.scrollWidth <= field.clientWidth)).toBe(true)
  }
  await page.keyboard.press('Escape')
  await expect(details).toBeFocused()
  await page.keyboard.press('Tab')
  const dismissUnavailable = unavailable.getByRole('button', { name: 'Dismiss error' })
  await expect(dismissUnavailable).toBeFocused()
  await page.keyboard.press('Tab')
  await page.keyboard.press('Tab')
  await page.keyboard.press('Enter')
  await expect(page.getByRole('dialog')).toContainText('Error details')
  await expect(page.getByRole('textbox', { name: 'Full error report' })).toHaveValue(/gRPC status: Unavailable[\s\S]*Check your connection/)
  await page.keyboard.press('Escape')

  await page.evaluate(() => {
    Object.defineProperty(navigator.clipboard, 'writeText', {
      value: () => Promise.reject(new DOMException('Denied', 'NotAllowedError')),
    })
  })
  await validation.getByRole('button', { name: 'Copied' }).click()
  await expect(dialog.getByText('Clipboard access is unavailable.', { exact: false })).toBeVisible()
  expect(await report.evaluate((field: HTMLTextAreaElement) => field.selectionEnd - field.selectionStart)).toBe(copied.length)
  await page.keyboard.press('Escape')
  // The old toaster would have removed the same errors by now.
  await page.waitForTimeout(4100)
  await expect(errors.getByRole('listitem')).toHaveCount(2)
  await dismissUnavailable.press('Enter')
  await expect(validation.getByRole('button', { name: 'Dismiss error' })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(errors).toHaveCount(0)

  await page.evaluate(() => {
    Object.defineProperty(navigator.clipboard, 'readText', {
      value: () => Promise.reject(new DOMException('Denied', 'NotAllowedError')),
    })
  })
  await execute.press('ControlOrMeta+v')
  const localError = errors.getByRole('listitem').filter({ hasText: 'Could not paste nodes' })
  await expect(localError).toContainText('Check whether this browser allows clipboard access.')
  await expect(localError.getByRole('button', { name: 'Show details' })).toHaveCount(0)
  await localError.getByRole('button', { name: 'Copy error' }).click()
  await expect(page.getByRole('textbox', { name: 'Full error report' })).not.toHaveValue(/gRPC status/)
})

test('credential errors retain public guidance and clear on tenant switch and sign-out', async ({ page }) => {
  const credentials = create(ListCredentialsResponseSchema, {
    credentials: [{ id: 'a4e98878-0783-4427-83e4-8ef769a95855', name: 'Example credential', type: 'httpBasic' }],
  })
  await page.route('**/wormation.v1.CredentialService/ListCredentials', (route) => grpcSuccess(route, toBinary(ListCredentialsResponseSchema, credentials)))
  let code = Code.FailedPrecondition
  await page.route('**/wormation.v1.CredentialService/DeleteCredential', (route) => grpcError(
    route, code, code === Code.FailedPrecondition ? 'Credential changed; reload Credentials and try again.' : 'database error',
  ))
  await login(page)
  await page.goto('/credentials')
  const folder = page.getByRole('button', { name: 'HTTP Basic', exact: true })
  await folder.click()
  const remove = async () => {
    await page.getByRole('button', { name: 'Actions for credential Example credential' }).click()
    await page.getByRole('menuitem', { name: 'Delete', exact: true }).click()
  }
  const errors = errorList(page)
  await remove()
  await page.getByRole('button', { name: 'Delete credential', exact: true }).click()
  await page.getByRole('button', { name: 'Delete anyway', exact: true }).click()
  await expect(errors).toContainText('Credential changed; reload Credentials and try again.')
  code = Code.Internal
  await remove()
  await page.getByRole('button', { name: 'Delete credential', exact: true }).click()
  await expect(errors).toContainText('database error')

  await page.getByRole('button', { name: 'Account menu' }).click()
  await page.getByRole('menuitem', { name: 'Admin settings' }).click()
  await page.getByRole('link', { name: 'Tenants', exact: true }).click()
  await expect(errors).toContainText('database error')
  await page.getByLabel('Name', { exact: true }).fill('Notification test tenant')
  await page.getByLabel('Slug', { exact: true }).fill('notification-test-tenant')
  await page.getByRole('button', { name: 'Create tenant', exact: true }).click()
  await expect(page.getByRole('row').filter({ hasText: 'Notification test tenant' })).toContainText('Active')
  await expect(errors).toHaveCount(0)

  await page.getByRole('link', { name: 'Credentials', exact: true }).click()
  await folder.click()
  await remove()
  await page.getByRole('button', { name: 'Delete credential', exact: true }).click()
  await expect(errors).toContainText('database error')
  await page.getByRole('button', { name: 'Account menu' }).click()
  await page.getByRole('menuitem', { name: 'Log out' }).click()
  await expect(page.getByRole('button', { name: 'Sign in', exact: true })).toBeVisible()
  await expect(errors).toHaveCount(0)
})

test('copy execution and node details live and from history', async ({ context, page }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  await login(page)
  await page.getByRole('button', { name: 'New flow', exact: true }).click()
  await page.getByRole('button', { name: 'Add a node after Start', exact: true }).click()
  await page.getByRole('combobox', { name: 'Search nodes' }).fill('HTTP Request')
  await page.getByRole('option').filter({ hasText: 'HTTP Request' }).click()
  await page.getByLabel('URL', { exact: true }).fill('http://127.0.0.1:18382/error-with-body')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.locator('[data-sonner-toast][data-type="success"]')).toContainText('Saved')
  const flowId = new URL(page.url()).pathname.split('/').at(-1)
  await page.getByRole('button', { name: 'Execute', exact: true }).click()
  const banner = page.getByRole('region', { name: 'Execution failed at HTTP Request' })
  await banner.getByRole('button', { name: 'Copy error' }).click()
  const copied = await page.evaluate(() => navigator.clipboard.readText())
  expect(copied).toContain('404')
  expect(copied).not.toContain('private upstream response body')
  await expect(banner).not.toContainText('private upstream response body')
  expect(copied).toContain('Failed node: HTTP Request')
  const runId = copied.match(/Run ID: ([^\n]+)/)?.[1]
  expect(runId).toBeTruthy()
  await expect(errorList(page)).toHaveCount(0)

  await page.reload()
  const history = page.getByRole('dialog', { name: 'Executions' })
  await page.getByRole('button', { name: 'Executions', exact: true }).click()
  await history.getByRole('button', { name: /^failed/i }).click()
  await banner.getByRole('button', { name: 'Copy error' }).click()
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(copied)
  await banner.getByRole('button', { name: 'Show node' }).click()
  await page.getByRole('button', { name: 'Dismiss error', exact: true }).click()
  await expect(banner).toBeHidden()
  await page.getByRole('region', { name: 'Node failed' }).getByRole('button', { name: 'Copy error' }).click()
  expect(await page.evaluate(() => navigator.clipboard.readText())).toContain('Node: HTTP Request')
  await expect(page.locator('[data-sonner-toast][data-type="success"]')).toHaveCount(0)

  const legacy = create(GetRunResponseSchema, {
    definition: { id: flowId },
    state: { run: { id: runId, status: 'failed', dataDiscarded: true } },
  })
  await page.route('**/wormation.v1.RunService/GetRun', (route) => grpcSuccess(route, toBinary(GetRunResponseSchema, legacy)))
  await page.getByRole('button', { name: 'Back to editor' }).click()
  await page.getByRole('button', { name: 'Executions', exact: true }).click()
  await history.getByRole('button', { name: /^failed/i }).click()
  const legacyBanner = page.getByRole('region', { name: 'Execution failed', exact: true })
  await expect(legacyBanner).toContainText('No error details were recorded.')
  await expect(legacyBanner.getByRole('button', { name: 'Show node' })).toHaveCount(0)
  await legacyBanner.getByRole('button', { name: 'Copy error' }).click()
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(`Execution failed\n\nNo error details were recorded.\n\nRun ID: ${runId}`)
})
