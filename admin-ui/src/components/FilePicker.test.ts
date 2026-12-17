import { flushPromises, mount } from '@vue/test-utils'
import { expect, it } from 'vitest'
import FilePicker from './FilePicker.vue'
import { SftpDirectoryProvider } from './remoteDirectoryProvider'
import type { FileProvider } from './directoryProvider'

async function picker(mode: 'existing' | 'destination') {
  const provider: FileProvider = {
    ...SftpDirectoryProvider('fixture', true),
    async list() {
      return {
        current: { kind: 'directory', name: 'Root', key: 'root', value: '/' },
        ancestors: [],
        children: [
          { kind: 'directory', name: 'docs', key: 'dir' },
          { kind: 'file', name: 'plugin.wasm', key: 'opaque', value: 'dist/plugin.wasm' },
          { kind: 'file', name: 'readme', key: 'text', value: '/readme' },
        ],
      }
    },
  }
  const view = mount(FilePicker, { props: { mode, provider, inputId: 'path', label: 'Path', modelValue: 'original' } })
  const click = async (label: string) => {
    const button = view.findAll('button').find(b => b.text() === label)
    if (!button) throw new Error(label)
    await button.trigger('click')
    await flushPromises()
  }
  await click('Browse…')
  return { view, click }
}

it('filters only filenames and commits the exact provider value after confirmation', async () => {
  const { view, click } = await picker('existing')
  await view.get('[aria-label="Filter files"]').setValue('WAsM')
  expect(view.text()).toContain('docs')
  expect(view.text()).not.toContain('readme')
  await click('plugin.wasm')
  await click('Cancel')
  expect(view.emitted('update:modelValue')).toBeUndefined()
  await click('Browse…')
  await click('plugin.wasm')
  await click('Use this file')
  expect(view.emitted('update:modelValue')).toEqual([['dist/plugin.wasm']])
  view.unmount()
})

it('rejects invalid destinations, flags existing files and allows a new basename', async () => {
  const { view, click } = await picker('destination')
  const input = view.get('label input')
  await click('readme')
  expect(view.text()).toContain('Existing file')
  for (const name of ['', '.', '..', '/', 'a/b', '\\', '\0', 'docs']) {
    await input.setValue(name)
    expect(view.findAll('button').find(b => b.text() === 'Use this file')?.element.disabled).toBe(true)
  }
  await input.setValue('new report')
  await click('Use this file')
  expect(view.emitted('update:modelValue')).toEqual([['/new report']])
  view.unmount()
})
