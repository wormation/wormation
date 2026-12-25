import { create } from '@bufbuild/protobuf'
import { describe, expect, it } from 'vitest'
import { CredentialFieldSchema, CredentialSchema } from '@/gen/wormation/v1/credential_pb'
import { destinationChange } from './credentialEdits'

describe('saved credential destinations', () => {
  const base = create(CredentialFieldSchema, { name: 'baseUrl', editPolicy: 'destination' })
  const saved = create(CredentialSchema, { type: 'openAiApi', publicMeta: { baseUrl: 'https://example.test/v1' } })
  it('distinguishes omitted, cleared, equivalent and reverted URLs', () => {
    for (const value of [undefined, 'https://example.test/v1', 'https://EXAMPLE.test:443/v1/']) {
      expect(destinationChange(saved, [base], value === undefined ? {} : { baseUrl: value })).toBeUndefined()
    }
    for (const baseUrl of ['', 'https://example.test/v2', 'invalid', 'https://other.test/v1']) {
      expect(destinationChange(saved, [base], { baseUrl })).toBe(base)
    }
    const defaults = create(CredentialSchema, { type: 'openAiApi' })
    expect(destinationChange(defaults, [base], { baseUrl: 'https://api.openai.com/v1' })).toBeUndefined()
  })

  it('includes the service path when comparing plugin URLs', () => {
    const field = create(CredentialFieldSchema, { name: 'origin', editPolicy: 'destination' })
    const plugin = create(CredentialSchema, { type: 'plugin:shop', publicMeta: { origin: 'https://shop.test', service_path: '/store' } })
    expect(destinationChange(plugin, [field], { origin: 'https://shop.test/store' })).toBeUndefined()
    expect(destinationChange(plugin, [field], { origin: 'https://shop.test' })).toBe(field)
  })
})
