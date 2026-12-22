import type { InjectionKey, Ref } from 'vue'

import type { NodeRunState } from '@/gen/wormation/v1/run_pb'
import type { LocalSource } from './pins'

/** One labeled source of a node's input or output. Items load when it is shown. */
export interface DataView {
  value: 'pinned' | 'latest' | 'original' | 'recent'
  label: string
  runId?: string
  /** Pinned items, which need no request. */
  sources?: LocalSource[]
  state?: NodeRunState
  /** Why the draft would no longer produce this data. */
  stale?: string
  /** Changes when the run state changes, to reload the page. */
  version: string
}

export interface CanvasRun {
  states: ReadonlyMap<string, NodeRunState>
  /** Nodes whose status comes from an earlier run or the debugged execution. */
  recorded: ReadonlySet<string>
  /** Nodes the debugged execution did not contain. */
  missing: ReadonlySet<string>
}
export const canvasRun: InjectionKey<Readonly<Ref<CanvasRun>>> = Symbol('canvas run')

/** For example "Execution · 14:03 · Webhook" or "Test · just now". */
export function dataLabel(kind: string, at: string, now: Date, detail = '') {
  const time = new Date(at)
  const age = now.getTime() - time.getTime()
  const clock = time.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })
  const when = !at || age < 60_000 ? 'just now'
    : time.toDateString() === now.toDateString() ? clock : `${time.toLocaleDateString()} ${clock}`
  return [kind, when, detail].filter(Boolean).join(' · ')
}
