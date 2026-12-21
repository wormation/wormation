import { create } from '@bufbuild/protobuf'
import { describe, expect, it } from 'vitest'
import { ExecutionSummarySchema } from '@/gen/wormation/v1/run_pb'
import { change, explain, rate } from './executionStats'

describe('Failure rate', () => {
  it('distinguishes no outcomes, measured zero, direction and rounded zero', () => {
    expect(rate()).toBe('—')
    expect(rate(0)).toBe('0.0%')
    expect(rate(1)).toBe('100.0%')
    expect(change()).toBe('')
    expect(change(-0.049)).toBe('0.0 pp')
    expect(change(-0.9)).toBe('-0.9 pp')
    expect(change(100 * (1 / 3 - 1 / 4))).toBe('+8.3 pp')
  })
  it('reports both periods without rounding the rates before subtraction', () => {
    const summary = create(ExecutionSummarySchema, {
      failed: 32n, succeeded: 968n, failureRate: 0.032,
      comparison: { from: '2024-02-29', to: '2024-03-01', failed: 23n, succeeded: 977n, failureRate: 0.023, deltaPp: 100 * (0.032 - 0.023) },
    })
    expect(`${rate(summary.failureRate)} · ${change(summary.comparison?.deltaPp)}`).toBe('3.2% · +0.9 pp')
    const text = explain(summary, '2024-03-01', '2024-03-02')
    expect(text).toContain('32 failures, 968 successes (3.2% failed)')
    expect(text).toContain('23 failures, 977 successes (2.3% failed). Up 0.9 percentage points.')
  })
})
