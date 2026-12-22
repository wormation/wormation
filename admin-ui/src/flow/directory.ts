import type { FlowSubflow } from '@/gen/wormation/v1/flow_pb'

export interface SubflowPage {
  rows: FlowSubflow[]
  nextOffset?: number
  loading: boolean
  error?: string
}

export function folderPath(path: readonly string[]): string {
  return path.join(' › ')
}

export function directoryIndent(depth: number): string {
  return `${Math.min(depth, 12) * 1.15 + 0.6}rem`
}

export function groupBy<T>(items: readonly T[], keyOf: (item: T) => string): Map<string, T[]> {
  const groups = new Map<string, T[]>()
  for (const item of items) {
    const key = keyOf(item)
    const group = groups.get(key)
    if (group) group.push(item)
    else groups.set(key, [item])
  }
  return groups
}

/** Leaves modified clicks to the browser, so links still open in a new tab. */
export function isPlainClick(event: MouseEvent): boolean {
  return event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey
}
