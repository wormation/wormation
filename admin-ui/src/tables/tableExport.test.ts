import { create } from '@bufbuild/protobuf'
import { afterEach, expect, it, vi } from 'vitest'
import { ExportTableRowsResponseSchema as response } from '@/gen/wormation/v1/table_pb'
import { csvFilename, saveCsv } from './tableExport'

afterEach(() => vi.unstubAllGlobals())

const data = new TextEncoder().encode('key_1\r\nü\r\n')
const chunk = create(response, { data, rows: 1 })
const end = create(response, { rows: 1, totalBytes: BigInt(data.length) })

function picker() {
  const sink = { write: vi.fn(), close: vi.fn(), abort: vi.fn(async () => {}) }
  const showSaveFilePicker = vi.fn(async () => ({ createWritable: async () => sink }))
  vi.stubGlobal('window', { showSaveFilePicker })
  return sink
}

it('sanitizes filenames and closes the file only after a complete response', async () => {
  expect(csvFilename('..')).toBe('table.csv')
  expect(csvFilename('CON')).toBe('table.csv')
  expect(csvFilename('../München:a')).toBe('_München_a.csv')
  const sink = picker()
  const progress = vi.fn()
  const result = await saveCsv('test.csv', async function* () {
    yield chunk
    expect(sink.write).toHaveBeenCalledWith(data)
    yield end
    expect(sink.close).not.toHaveBeenCalled()
  }, new AbortController().signal, progress)
  expect(result).toBe(1)
  expect(progress).toHaveBeenCalledWith(1)
  expect(sink.close).toHaveBeenCalledOnce()
  expect(sink.abort).not.toHaveBeenCalled()
})

it('aborts on truncation, inconsistent counts, trailing data and transport errors', async () => {
  for (const tail of [[], [create(response, { totalBytes: 1n, rows: 1 })],
    [create(response, { totalBytes: BigInt(data.length), rows: 0 })], [end, chunk], [end]]) {
    const sink = picker()
    await expect(saveCsv('test.csv', async function* () {
      yield chunk
      yield* tail
      if (tail.length === 1 && tail[0] === end) throw new Error('RPC failed after totals')
    }, new AbortController().signal, vi.fn())).rejects.toThrow()
    expect(sink.abort).toHaveBeenCalledOnce()
    expect(sink.close).not.toHaveBeenCalled()
  }
})

it('discards the file on cancellation or disk failure', async () => {
  for (const cancel of [true, false]) {
    const controller = new AbortController()
    const sink = picker()
    if (!cancel) sink.write.mockRejectedValue(new Error('disk full'))
    await expect(saveCsv('test.csv', async function* () {
      yield chunk
      yield end
    }, controller.signal, () => controller.abort())).rejects.toThrow()
    expect(sink.abort).toHaveBeenCalledOnce()
    expect(sink.close).not.toHaveBeenCalled()
  }
})

it('rejects the first byte over 128 MiB before creating a browser download', async () => {
  vi.stubGlobal('window', {})
  const progress = vi.fn()
  const megabyte = create(response, { data: new Uint8Array(1024 * 1024), rows: 1 })
  await expect(saveCsv('test.csv', async function* () {
    for (let i = 0; i < 128; i++) yield megabyte
    yield create(response, { data: new Uint8Array(1) })
  }, new AbortController().signal, progress)).rejects.toThrow('128 MiB')
  expect(progress).toHaveBeenLastCalledWith(128)
})
