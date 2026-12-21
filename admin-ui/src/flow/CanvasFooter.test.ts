import { mount } from '@vue/test-utils'
import { expect, test } from 'vitest'
import CanvasFooter from './CanvasFooter.vue'

test('alignment is independent of debug access and unavailable in historical views', async () => {
  const footer = mount(CanvasFooter, {
    props: {
      debugPanelId: 'debug', showDebug: false, debugAvailable: false, historyTrace: false,
      editable: true, canAlign: true,
    },
  })
  expect(footer.get('button').text()).toBe('Align nodes')
  expect(footer.get('button').element.disabled).toBe(false)
  await footer.setProps({ canAlign: false })
  expect(footer.get('button').element.disabled).toBe(true)
  await footer.setProps({ editable: false, historyTrace: true, debugAvailable: true })
  expect(footer.findAll('button').map(button => button.text())).toEqual(['Trace', 'Logs'])
  await footer.findAll('button')[1].trigger('click')
  expect(footer.emitted('logs')).toHaveLength(1)
  footer.unmount()
})
