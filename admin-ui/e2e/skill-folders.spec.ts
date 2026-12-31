import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'

import { presets } from '../src/appearance/presets'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { ColorSchemeMode, SystemService } from '../src/gen/wormation/v1/system_pb'
import { createTestTransport } from './transport'

test('organize skills in folders and return to them from the editor', async ({ baseURL, page }) => {
  test.setTimeout(90_000)
  if (!baseURL) throw new Error('Missing smoke test URL')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const api = createClient(CredentialService, transport)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  async function folder(name: string, parentId?: string) {
    const result = await api.saveAgentSkillFolder({ name, parentId }, auth)
    if (!result.folder) throw new Error(`Missing folder ${name}`)
    return result.folder.id
  }
  async function skill(name: string, folderId?: string) {
    const { draft } = await api.saveAgentSkill({
      draft: { name, description: `Use for ${name}`, instructions: 'Follow the steps.' }, folderId,
    }, auth)
    if (!draft) throw new Error(`Missing skill ${name}`)
    return draft.id
  }
  const support = await folder('Support')
  const returns = await folder('Returns', support)
  const escalations = await folder('Escalations', support)
  const sales = await folder('Sales')
  await folder('Returns', sales)
  const bulk = await folder('Bulk')
  const triage = await skill('folder-triage', support)
  await skill('folder-refund', returns)
  await skill('folder-root')
  await skill('folder-old', returns)
  await api.archiveAgentSkill({ name: 'folder-old' }, auth)
  await Promise.all(Array.from({ length: 23 }, (_, i) => skill(`bulk-${String(i).padStart(2, '0')}`, bulk)))
  const placement = async (id: string) => (await api.getAgentSkillHistory({ id }, auth)).skills[0].folderId

  await page.goto('/ai/skills')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const path = page.getByRole('navigation', { name: 'Skill folders' })
  const current = path.locator('[aria-current="page"]')
  const rows = page.locator('tbody a')
  const row = (name: string) => page.locator('tbody').getByRole('link', { name, exact: true })
  const search = page.getByRole('searchbox', { name: 'Search skills' })
  const archived = page.getByLabel('Archived', { exact: true })

  // One level at a time, by keyboard, with history and reload.
  await expect(row('folder-root')).toBeVisible()
  await expect(row('folder-triage')).toHaveCount(0)
  await row('Support').press('Enter')
  await expect(rows).toHaveText(['Escalations', 'Returns', 'folder-triage'])
  await expect(page.getByText('Empty folder')).toHaveCount(1)
  await row('Returns').press('Enter')
  await expect(rows).toHaveText(['folder-refund'])
  const deepLink = page.url()
  await page.goBack()
  await expect(row('Returns')).toBeFocused()
  await page.goForward()
  await page.reload()
  await expect(current).toHaveText('Returns')

  // The editor trail leads back to the folder and guards unsaved edits.
  await row('folder-refund').press('Enter')
  const trail = page.getByRole('navigation', { name: 'Skills breadcrumbs' })
  await expect(trail.getByRole('link')).toHaveText(['Skills', 'Support', 'Returns'])
  await page.getByLabel('When to use it').fill('Unsaved')
  page.once('dialog', d => d.dismiss())
  await trail.getByRole('link', { name: 'Returns' }).press('Enter')
  await expect(page.getByLabel('When to use it')).toHaveValue('Unsaved')
  page.once('dialog', d => d.accept())
  await trail.getByRole('link', { name: 'Returns' }).press('Enter')
  await expect(page).toHaveURL(deepLink)
  await expect(row('folder-refund')).toBeFocused()

  // Search covers the branch, then only the folder. Archived skills keep their folder.
  await path.getByRole('link', { name: 'Support' }).press('Enter')
  await search.fill('folder-')
  await expect(rows).toHaveText(['Escalations', 'Returns', 'folder-refund', 'folder-triage'])
  await expect(page.getByText('Support › Returns', { exact: true })).toBeVisible()
  await page.getByRole('checkbox', { name: 'Include subfolders' }).uncheck()
  await expect(rows).toHaveText(['Escalations', 'Returns', 'folder-triage'])
  await path.getByRole('link', { name: 'Skills' }).press('Enter')
  await search.fill('')
  await archived.check()
  await expect(row('folder-old')).toBeVisible()
  await archived.uncheck()
  await expect(row('folder-root')).toBeVisible()

  // Paging keeps folder rows apart from skills.
  await row('Bulk').click()
  await expect(rows).toHaveCount(20)
  await page.getByRole('button', { name: 'Load more' }).click()
  await expect(rows).toHaveCount(23)
  await row('bulk-22').click()
  await trail.getByRole('link', { name: 'Bulk' }).click()
  await expect(row('bulk-22')).toBeFocused()

  // A new skill lands in the open folder and a duplicate stays there.
  await page.goto(`/ai/skills?folder=${escalations}`)
  await expect(page.getByText('This folder is empty.')).toBeVisible()
  await page.getByRole('button', { name: 'Upload skill' }).click()
  const upload = page.getByRole('dialog', { name: 'Upload skill' })
  await upload.getByRole('button', { name: 'Cancel' }).click()
  await expect(page).toHaveURL(`/ai/skills?folder=${escalations}`)
  await page.getByRole('button', { name: 'Upload skill' }).click()
  const file = upload.getByLabel('Skill file')
  const name = 'ticket.skill'
  const mimeType = 'application/octet-stream'
  await file.setInputFiles({ name, mimeType, buffer: Buffer.from('not a ZIP') })
  await expect(upload.getByRole('alert')).toContainText('ZIP')
  // Deflated ticket/SKILL.md and ticket/refs/note.txt, no ZIP dependency in the browser.
  const buffer = Buffer.from('UEsDBBQAAAAIANRtn113OUUiVQAAAGgAAAAPAAAAdGlja2V0L1NLSUxMLm1kNYy7DYAwDAV7T+EFzADpadnhKTHCIj8FC4ntSQHd6U46EaGKooH3lpMO0Ssiw5XSpGHdrdXA62cZ7BZPdSrqSHAE7sPumeQ3JPO5Nbf9YT+UsyItL1BLAwQUAAAACADUbZ9d/pjU0hQAAAASAAAAFAAAAHRpY2tldC9yZWZzL25vdGUudHh0KyjKLEssSdVNLClJTM7ITc0rAQBQSwECFAMUAAAACADUbZ9ddzlFIlUAAABoAAAADwAAAAAAAAAAAAAAgAEAAAAAdGlja2V0L1NLSUxMLm1kUEsBAhQDFAAAAAgA1G2fXf6Y1NIUAAAAEgAAABQAAAAAAAAAAAAAAIABggAAAHRpY2tldC9yZWZzL25vdGUudHh0UEsFBgAAAAACAAIAfwAAAMgAAAAAAA==', 'base64')
  const preview = await api.previewAgentSkillUpload({ filename: 'ticket.zip', content: buffer }, auth)
  expect(preview.omitted).toEqual(['ticket/refs/note.txt'])
  await file.setInputFiles({ name, mimeType, buffer })
  await expect(upload).toContainText('Support › Escalations')
  await expect(upload).toContainText(preview.instructions)
  await expect(upload).toContainText('Ignored keys: metadata')
  await expect(upload).not.toContainText('private-attachment')
  const open = upload.getByRole('button', { name: 'Open in editor' })
  await expect(open).toBeDisabled()
  await upload.getByLabel('Import SKILL.md only').check()
  await open.click()
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('folder-escalate')
  expect((await api.getAgentSkillHistory({ name: 'folder-escalate' }, auth)).skills).toHaveLength(0)
  await expect(trail.getByRole('link')).toHaveText(['Skills', 'Support', 'Escalations'])
  async function create(name: string) {
    await page.getByLabel('Name', { exact: true }).fill(name)
    await page.getByRole('button', { name: 'Save draft', exact: true }).click()
    await expect(page.getByText('Unsaved changes')).toHaveCount(0)
    await expect(page.getByRole('heading', { name, exact: true })).toBeVisible()
  }
  await expect(page.getByLabel('When to use it')).toHaveValue('Escalate a ticket')
  await page.getByLabel('Name', { exact: true }).fill('folder-triage')
  await page.getByRole('button', { name: 'Save draft', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('Choose a new name')
  await expect(page.getByLabel('Instructions')).toContainText('Notify the lead.')
  await create('folder-escalate')
  expect((await api.getAgentSkillHistory({ name: 'folder-escalate' }, auth)).skills.map(s => s.revision)).toEqual([0])
  await page.getByRole('button', { name: 'Duplicate' }).click()
  await create('folder-escalate-copy')
  await trail.getByRole('link', { name: 'Escalations' }).click()
  await expect(rows).toHaveText(['folder-escalate', 'folder-escalate-copy'])

  // Moving while another tab edits the skill must not cause a conflict.
  const second = await page.context().newPage()
  await second.goto(`/ai/skills/${triage}`)
  await second.getByLabel('When to use it').fill('Edited during a move')
  await page.goto(`/ai/skills?folder=${support}`)
  await page.getByTitle('Drag skill folder-triage').dragTo(row('Returns'))
  await expect(row('folder-triage')).toHaveCount(0)
  await expect.poll(() => placement(triage)).toBe(returns)
  await second.getByRole('button', { name: 'Save draft', exact: true }).click()
  await expect(second.getByText('Unsaved changes')).toHaveCount(0)
  await expect(second.getByText('Saved draft (−)')).toHaveCount(0)
  await second.close()
  await page.goto(deepLink)
  await page.getByTitle('Drag skill folder-triage').dragTo(path.getByRole('link', { name: 'Skills' }))
  await expect.poll(() => placement(triage)).toBe('')

  // A failed move leaves the row. The menu offers the same move by keyboard.
  await page.route('**/*CredentialService/MoveAgentSkill', r => r.abort(), { times: 1 })
  await page.getByTitle('Drag skill folder-refund').dragTo(path.getByRole('link', { name: 'Support' }))
  await expect(page.getByRole('heading', { name: 'Could not move folder-refund' })).toBeVisible()
  await expect(row('folder-refund')).toBeVisible()
  await page.goto('/ai/skills')
  await page.getByRole('button', { name: 'Actions for skill folder-triage' }).press('Enter')
  await page.getByRole('menuitem', { name: 'Move to folder' }).press('Enter')
  await page.getByRole('dialog', { name: 'Move to folder' }).press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  expect(await placement(triage)).toBe('')
  await page.getByRole('button', { name: 'Actions for skill folder-triage' }).press('Enter')
  await page.getByRole('menuitem', { name: 'Move to folder' }).press('Enter')
  const move = page.getByRole('dialog', { name: 'Move to folder' })
  await move.getByRole('combobox', { name: 'Folder' }).press('Enter')
  await page.getByRole('option', { name: 'Support › Escalations' }).press('Enter')
  await move.getByRole('button', { name: 'Move', exact: true }).press('Enter')
  await expect(move).toHaveCount(0)
  await expect.poll(() => placement(triage)).toBe(escalations)

  // Create, rename and delete. Archived skills block deletion.
  await page.getByRole('button', { name: 'New folder' }).click()
  const form = page.getByRole('dialog', { name: 'New folder' })
  await form.getByLabel('Folder name').fill('Support')
  await form.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(form.getByRole('alert')).toContainText('already exists')
  await form.getByLabel('Folder name').fill('Temporary')
  await form.getByRole('button', { name: 'Save', exact: true }).click()
  await row('Temporary').click()
  await path.getByRole('button', { name: 'Actions for folder Temporary' }).click()
  await page.getByRole('menuitem', { name: 'Edit folder' }).click()
  await page.getByLabel('Folder name').fill('Renamed')
  await page.getByRole('dialog').getByRole('button', { name: 'Save', exact: true }).click()
  await expect(current).toHaveText('Renamed')
  const removed = page.url()
  await path.getByRole('button', { name: 'Actions for folder Renamed' }).click()
  await page.getByRole('menuitem', { name: 'Delete folder' }).click()
  await page.getByRole('button', { name: 'Delete', exact: true }).click()
  await expect(current).toHaveText('Skills')
  await expect(row('Renamed')).toHaveCount(0)
  await page.goto(removed)
  await expect(page.getByRole('alert')).toContainText('Folder unavailable')
  await expect(page.getByRole('link', { name: 'New skill' })).toHaveCount(0)
  await api.archiveAgentSkill({ name: 'folder-refund' }, auth)
  await page.goto(deepLink)
  await expect(page.getByText('No active skills in this folder.')).toBeVisible()
  await path.getByRole('button', { name: 'Actions for folder Returns' }).click()
  await expect(page.getByRole('menuitem', { name: 'Delete folder' })).toBeDisabled()
  await expect(page.getByText('Archived skills also count.')).toBeVisible()
  await page.keyboard.press('Escape')

  // Layout and focus in light, dark and custom themes.
  const system = createClient(SystemService, transport)
  const { scheme } = await system.createCustomColorScheme({
    name: 'Skill folder focus', mode: ColorSchemeMode.DARK, tokens: { ...presets['default-dark'], ring: '#ffac61' },
  }, auth)
  if (!scheme) throw new Error('Missing color scheme')
  try {
    for (const [width, colorScheme] of [[1280, 'light'], [1280, 'dark'], [390, 'light'], [390, 'dark']] as const) {
      await page.setViewportSize({ width, height: 844 })
      await page.emulateMedia({ colorScheme })
      for (const [name, url] of [['root', '/ai/skills'], ['search', `/ai/skills?folder=${support}&q=folder-`], ['editor', `/ai/skills/${triage}`]]) {
        await page.goto(url)
        await expect(name === 'editor' ? trail.getByRole('link', { name: 'Escalations' }) : rows.first()).toBeVisible()
        await expect(page.locator('html')).toHaveClass(colorScheme === 'dark' ? /dark/ : /^(?!.*dark)/)
        await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width)
        for (const table of await page.locator('[data-slot="table-container"]').all()) {
          expect(await table.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true)
        }
        await page.screenshot({ animations: 'disabled', path: test.info().outputPath(`${name}-${width}-${colorScheme}.png`) })
      }
    }
    await page.evaluate(id => localStorage.setItem('rustmation.appearance', JSON.stringify({
      mode: 'dark', darkScheme: `custom-${id}`,
    })), scheme.id)
    await page.goto('/ai/skills')
    await expect(row('Support')).toHaveCSS('--scheme-ring', '#ffac61')
    await row('Support').press('Enter')
    await row('Escalations').press('Enter')
    await path.getByRole('link', { name: 'Support' }).press('Enter')
    await expect(row('Escalations')).toBeFocused()
  } finally {
    await system.deleteCustomColorScheme({ id: scheme.id }, auth)
  }
})
