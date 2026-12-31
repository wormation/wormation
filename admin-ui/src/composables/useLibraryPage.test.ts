import { describe, expect, it, vi } from 'vitest'
import { effectScope } from 'vue'

import { useLibraryPage } from './useLibraryPage'

type TestPage = { items: string[]; nextOffset?: number }

describe('useLibraryPage', () => {
  it('ignores a superseded listing even when its response arrives last', async () => {
    let resolveStale: ((page: TestPage) => void) | undefined
    const stale = new Promise<TestPage>((resolve) => { resolveStale = resolve })
    const fetchPage = vi.fn<(offset: number, signal: AbortSignal) => Promise<TestPage>>()
      .mockReturnValueOnce(stale)
      .mockResolvedValueOnce({ items: ['current draft'] })
    const scope = effectScope()
    const page = scope.run(() => useLibraryPage(fetchPage))
    if (!page || !resolveStale) throw new Error('Expected a listing and pending response')
    try {
      const previous = page.restart()
      await page.restart()
      expect(fetchPage.mock.calls[0]?.[1].aborted).toBe(true)
      resolveStale({ items: ['stale package'], nextOffset: 50 })
      await previous
      expect(page.items.value).toEqual(['current draft'])
      expect(page.nextOffset.value).toBeUndefined()
    } finally {
      scope.stop()
    }
  })

  it('keeps the previous rows during a search and drops them if it fails', async () => {
    const fetchPage = vi.fn<(offset: number, signal: AbortSignal) => Promise<TestPage>>()
      .mockResolvedValueOnce({ items: ['first'], nextOffset: 50 })
      .mockResolvedValueOnce({ items: ['match'] })
      .mockRejectedValueOnce(new Error('Search unavailable'))
    const scope = effectScope()
    const page = scope.run(() => useLibraryPage(fetchPage))
    if (!page) throw new Error('Expected the listing scope to be active')
    try {
      await page.load()
      const search = page.restart(true)
      expect(page.items.value).toEqual(['first'])
      expect(page.nextOffset.value).toBeUndefined()
      await search
      expect(page.items.value).toEqual(['match'])
      await page.restart(true)
      expect(page.items.value).toEqual([])
      expect(page.error.value).toBe('Search unavailable')
    } finally {
      scope.stop()
    }
  })

  it('keeps already loaded rows and retries the same offset after a page fails', async () => {
    const fetchPage = vi.fn<(offset: number, signal: AbortSignal) => Promise<TestPage>>()
      .mockResolvedValueOnce({ items: ['first'], nextOffset: 50 })
      .mockRejectedValueOnce(new Error('Page unavailable'))
      .mockResolvedValueOnce({ items: ['second'] })
    const scope = effectScope()
    const page = scope.run(() => useLibraryPage(fetchPage))
    if (!page) throw new Error('Expected the listing scope to be active')
    try {
      await page.load()
      await page.load(page.nextOffset.value)
      expect(page.items.value).toEqual(['first'])
      expect(page.error.value).toBe('Page unavailable')
      await page.load(page.nextOffset.value)
      expect(fetchPage.mock.calls.map(([offset]) => offset)).toEqual([0, 50, 50])
      expect(page.items.value).toEqual(['first', 'second'])
      expect(page.error.value).toBe('')
    } finally {
      scope.stop()
    }
  })
})
