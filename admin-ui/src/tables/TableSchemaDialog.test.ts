import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'

import { tableClient } from '@/api/client'
import { InternalTableSchema$ } from '@/gen/wormation/v1/table_pb'
import TableSchemaDialog from './TableSchemaDialog.vue'
import { Kind } from './values'

vi.mock('@/api/client', () => ({
  tableClient: { editTable: vi.fn(), listTables: vi.fn(), getTable: vi.fn() },
  loadTableIconChoices: vi.fn(),
  errorMessage: (error: unknown) => error instanceof Error ? error.message : String(error),
}))
enableAutoUnmount(afterEach)

beforeEach(() => {
  vi.clearAllMocks()
  // The wide layout matches; the small-screen split does not.
  vi.stubGlobal('matchMedia', (query: string) => Object.assign(new EventTarget(), { matches: query === '(min-width: 40rem)', media: query }))
  vi.mocked(tableClient.editTable).mockResolvedValue({ schema: undefined } as never)
  mount(TableSchemaDialog, {
    attachTo: document.body,
    props: { table: create(InternalTableSchema$, { id: 'table', name: 'Orders', revision: 3 }), action: { kind: 'add' } },
  })
})
afterEach(() => vi.unstubAllGlobals())

function control(name: string) {
  const element = [...document.querySelectorAll<HTMLElement>('button, input')].find((candidate) => {
    const labelled = candidate.getAttribute('aria-labelledby')
    const text = candidate.getAttribute('aria-label')
      ?? (labelled ? document.getElementById(labelled)?.textContent : candidate.textContent)
    return text?.trim() === name
  })
  if (!element) throw new Error(`No control named ${name}`)
  return element
}
async function click(name: string) {
  control(name).click()
  await flushPromises()
}
async function fill(element: Element | null, value: string) {
  if (!(element instanceof HTMLInputElement)) throw new Error('Expected an input')
  element.value = value
  element.dispatchEvent(new Event('input', { bubbles: true }))
  await flushPromises()
}
async function pick(type: string) {
  await click('Change type')
  await fill(control('Search all types'), type)
  await click(type)
}
const sent = () => vi.mocked(tableClient.editTable).mock.lastCall?.[0].change?.value

test('restores each type’s settings and sends only the active ones', async () => {
  await fill(document.querySelector('#column-name'), 'Labels')
  await pick('Multi-select')
  await click('Add option')
  await fill(control('Option 1 label'), 'Needs review')
  await pick('Tags')
  await click('Save')
  expect(sent()).toMatchObject({ name: 'Labels', kind: Kind.TAGS })
  expect(sent()).not.toHaveProperty('settings')
  expect(sent()).not.toHaveProperty('length')
  await pick('Multi-select')
  await click('Save')
  expect(sent()).toMatchObject({
    kind: Kind.MULTI_SELECT,
    settings: { presentation: { case: 'multiSelect', value: { options: [{ label: 'Needs review', key: 'needs_review' }] } } },
  })
})

test('browsing keeps the type and Back returns to the same draft', async () => {
  await fill(document.querySelector('#column-name'), 'Title')
  await fill(document.querySelector('#column-length'), '80')
  await click('Change type')
  expect(document.activeElement).toBe(control('Search all types'))
  expect(control('Short text').getAttribute('aria-current')).toBe('true')
  await fill(control('Search all types'), 'zzz')
  expect(document.querySelector('[role=status]')?.textContent).toContain('No matching types')
  await click('Clear search')
  expect(control('Short text')).toBeTruthy()
  await click('Back')
  expect(document.activeElement).toBe(control('Change type'))
  await click('Save')
  expect(sent()).toMatchObject({ name: 'Title', kind: Kind.VARCHAR, length: 80 })
})

test('reveals and focuses the first invalid option on another page', async () => {
  await fill(document.querySelector('#column-name'), 'Status')
  await pick('Single select')
  for (let i = 1; i <= 12; i++) {
    await click('Add option')
    if (i !== 2) await fill(control(`Option ${i} label`), `Step ${i}`)
  }
  expect(() => control('Option 2 label')).toThrow()
  await click('Save')
  expect(tableClient.editTable).not.toHaveBeenCalled()
  expect(document.activeElement).toBe(control('Option 2 label'))
  expect(document.querySelector('[role=alert]')?.textContent).toContain('Option 2: Enter a label.')
  await fill(control('Option 2 label'), 'Step 2')
  await click('Save')
  expect(tableClient.editTable).toHaveBeenCalledOnce()
})
