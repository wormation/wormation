import type { ExportTableRowsResponse } from '@/gen/wormation/v1/table_pb'

const blobLimit = 128 * 1024 * 1024
const incomplete = 'Incomplete export. Refresh the table and try again.'

export function csvFilename(name: string): string {
  const stem = Array.from(name.replace(/[^\p{L}\p{N}_. -]/gu, '_')).slice(0, 60).join('')
    .replace(/^[. ]+|[. ]+$/g, '')
  return `${!stem || /^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(stem) ? 'table' : stem}.csv`
}

export async function saveCsv(
  filename: string,
  open: () => AsyncIterable<ExportTableRowsResponse>,
  signal: AbortSignal,
  progress: (rows: number) => void,
): Promise<number> {
  const browser: Window & { showSaveFilePicker?: (opts: { suggestedName: string }) => Promise<FileSystemFileHandle> } = window
  const target = await browser.showSaveFilePicker?.({ suggestedName: filename })
  signal.throwIfAborted()
  const sink = await target?.createWritable()
  const parts: BlobPart[] = []
  let bytes = 0
  let rows = 0
  let complete = false
  try {
    signal.throwIfAborted()
    for await (const chunk of open()) {
      signal.throwIfAborted()
      if (complete) throw new Error(incomplete)
      if (chunk.totalBytes !== undefined) {
        if (chunk.data.length || !bytes || chunk.totalBytes !== BigInt(bytes) || chunk.rows !== rows) throw new Error(incomplete)
        complete = true
        continue
      }
      if (!chunk.data.length || chunk.data.length > 1024 * 1024) throw new Error(incomplete)
      bytes += chunk.data.length
      if (sink) await sink.write(chunk.data.slice())
      else {
        if (bytes > blobLimit) throw new Error('Export exceeds 128 MiB. Filter the rows or use a browser with a file save picker.')
        parts.push(chunk.data.slice())
      }
      rows += chunk.rows
      progress(rows)
    }
    // Wait for successful gRPC trailers as well as the final totals.
    signal.throwIfAborted()
    if (!complete) throw new Error(incomplete)
    if (sink) await sink.close()
    else {
      const link = document.createElement('a')
      link.href = URL.createObjectURL(new Blob(parts, { type: 'text/csv;charset=utf-8' }))
      link.download = filename
      try {
        link.click()
      } finally {
        setTimeout(() => URL.revokeObjectURL(link.href), 60_000)
      }
    }
    return rows
  } catch (failure) {
    await sink?.abort().catch(() => undefined)
    throw failure
  }
}
