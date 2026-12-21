import { expect, test } from 'vitest'

import { joinTimeout, parseConcurrency, splitTimeout, validKeyPath } from './flowSettings'

test('timeouts round-trip in the largest whole unit', () => {
  expect(splitTimeout(0)).toEqual({ amount: '', unit: 'min' })
  expect(splitTimeout(1500)).toEqual({ amount: '1500', unit: 'ms' })
  expect(splitTimeout(90_000)).toEqual({ amount: '90', unit: 's' })
  expect(splitTimeout(86_400_000)).toEqual({ amount: '24', unit: 'h' })
  for (const ms of [0, 1500, 90_000, 86_400_000]) {
    const { amount, unit } = splitTimeout(ms)
    expect(joinTimeout(amount, unit)).toBe(ms)
  }
  expect(joinTimeout('1.5', 'min')).toBe(90_000)
  for (const [amount, unit] of [['24.1', 'h'], ['-1', 's'], ['abc', 's'], ['0.0001', 's'], ['86400001', 'ms']] as const) {
    expect(joinTimeout(amount, unit)).toBeUndefined()
  }
})

test('checks concurrency and input path limits', () => {
  expect(['', '0', '10000'].map(parseConcurrency)).toEqual([0, 0, 10_000])
  expect(['10001', '1.5', '-1', 'x'].map(parseConcurrency)).toEqual([undefined, undefined, undefined, undefined])
  expect(['', 'body.customer_id', 'a-b.0', Array(16).fill('a').join('.')].every(validKeyPath)).toBe(true)
  expect(['a..b', '.a', 'a b', 'ä', Array(17).fill('a').join('.'), 'a'.repeat(257)].some(validKeyPath)).toBe(false)
})
