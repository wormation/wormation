import { expect, it } from 'vitest'

import { packageColor } from './packageIdentity'

it('keeps a color for a name within the chart palette', () => {
  for (const name of ['commerce/order-checks', 'shared/a', '']) {
    expect(packageColor(name)).toBe(packageColor(name))
    expect(packageColor(name)).toMatch(/^var\(--chart-([1-9]|10)\)$/)
  }
})
