import { describe, expect, it } from 'vitest'
import { entries, parseSkill, skillFile } from './agentLibrary'

describe('agent library', () => {
  it('round-trips multiline descriptions and literal instructions without evaluating them', () => {
    const instructions = 'Use {{ $json }} literally.\n---\nAsk for a reference.'
    const description = 'Orders: "pending"\nor delayed'
    expect(parseSkill(skillFile('investigate', description, instructions))).toEqual({ name: 'investigate', description, instructions, ignored: [] })
  })

  it('reads folded YAML and reports unused metadata without allowing includes', () => {
    expect(parseSkill('---\r\ndescription: >-\r\n  Support\r\n  orders\r\nlicense: MIT\r\nname: order\r\n---\r\nBody'))
      .toEqual({ name: 'order', description: 'Support orders', instructions: 'Body', ignored: ['license'] })
    for (const bad of ['include: file', 'metadata: {scripts: [run]}', 'name: duplicate', 'file: !include path']) {
      expect(() => parseSkill(`---\nname: demo\ndescription: text\n${bad}\n---\nBody`)).toThrow()
    }
  })

  it('rejects unsupported metadata and malformed bindings instead of overwriting them', () => {
    expect(() => parseSkill('---\nname: test\ndescription: test\nscripts: [run.sh]\n---\nBody')).toThrow()
    expect(() => entries('[null]')).toThrow()
    const existing = [{ kind: 'flow', name: 'customer', flowId: 'original' }]
    expect(entries(JSON.stringify(existing))).toEqual(existing)
    expect(entries(existing)).toEqual(existing)
  })
})
