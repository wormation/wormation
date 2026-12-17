import { flushPromises, mount } from '@vue/test-utils'
import { expect, it, vi } from 'vitest'
import DirectoryPicker from './DirectoryPicker.vue'
import type { Directory, DirectoryProvider, Listing } from './directoryProvider'

const child: Directory = { kind: 'directory', key: 'opaque', name: 'Ünicode', value: '/dir/Ünicode' }
const root: Listing = { ancestors: [], children: [child, { kind: 'file', name: 'file', key: 'f', value: 'dist/file' }] }
const empty: Listing = { current: child, ancestors: [], children: [] }

function setup(list: DirectoryProvider['list']) {
  const view = mount(DirectoryPicker, {
    attachTo: document.body,
    props: { label: 'Path', modelValue: 'old', provider: { start: () => undefined, list } },
  })
  const button = (text: string) => {
    const result = view.findAll('button').find(b => b.text() === text)
    if (!result) throw new Error(`Missing ${text}`)
    return result
  }
  async function click(text: string) {
    await button(text).trigger('click')
    await flushPromises()
  }
  return { view, button, click }
}

it('navigates opaque keys, never selects virtual roots or files, and commits only on confirmation', async () => {
  const { view, button, click } = setup(async key => key === child.key ? empty : root)
  await click('Browse…')
  expect(button('Use this directory').element.disabled).toBe(true)
  expect(view.text()).not.toContain('file')
  await click(child.name)
  expect(view.emitted('update:modelValue')).toBeUndefined()
  await click('Use this directory')
  expect(view.emitted('update:modelValue')).toEqual([[child.value]])
  expect(document.activeElement).toBe(view.get('input').element)
  view.unmount()
})

it('aborts on Escape, ignores late listings after reopening and supports retry', async () => {
  let resolveLate: (listing: Listing) => void = () => { throw new Error('Missing request') }
  const late = new Promise<Listing>(resolve => { resolveLate = resolve })
  const list = vi.fn<DirectoryProvider['list']>().mockReturnValueOnce(late)
    .mockRejectedValueOnce(new Error('Unavailable')).mockResolvedValue(root)
  const { view, button, click } = setup(list)
  await click('Browse…')
  await button('Locations').trigger('keydown', { key: 'Escape' })
  await flushPromises()
  expect(list.mock.calls[0]?.[1].aborted).toBe(true)
  expect(document.activeElement).toBe(button('Browse…').element)
  await click('Browse…')
  expect(view.text()).toContain('Unavailable')
  await click('Retry')
  resolveLate(empty)
  await flushPromises()
  expect(button('Use this directory').element.disabled).toBe(true)
  await click('Cancel')
  expect(view.emitted('update:modelValue')).toBeUndefined()
  view.unmount()
})
