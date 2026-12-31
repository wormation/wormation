import { describe, expect, it } from 'vitest'
import sample from '../../../../examples/agent-skills/SKILL.md?raw'
import { entries, parseSkill, skillFile } from './agentLibrary'

describe('agent library', () => {
  it('accepts the same skill fixture and UTF-8 limits as the archive service', () => {
    expect(parseSkill(sample)).toMatchObject({
      name: 'triage-ticket', description: 'Investigate an order status question before drafting a customer reply.',
    })
    expect(parseSkill(skillFile('valid', 'ä'.repeat(256), 'ä'.repeat(8192))).name).toBe('valid')
    const description = '🌍'.repeat(1024)
    expect(parseSkill(skillFile('valid', description, 'body')).description).toBe(description)
    expect(() => parseSkill(skillFile('valid', `${description}a`, 'body'))).toThrow('1025 characters')
    const folded = `---\nname: example\ndescription: >\n  ${'ü'.repeat(300)}\n  ${'ö'.repeat(311)}\n---\nBody`
    expect(parseSkill(folded).description).toBe(`${'ü'.repeat(300)} ${'ö'.repeat(311)}\n`)
    for (const bad of [skillFile('not valid', 'ok', 'body'), skillFile('valid', 'bad\0description', 'body'),
      skillFile('valid', 'ok', 'ä'.repeat(8193)), skillFile('valid', 'ok', 'body\0'),
      '---\nname: test\ndescription: &ref text\nother: *ref\n---\nBody',
      '---\nname: test\ndescription: text\nnested: [[[[[[[[[[[[[[[[1]]]]]]]]]]]]]]]]\n---\nBody']) {
      expect(() => parseSkill(bad)).toThrow()
    }
  })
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
