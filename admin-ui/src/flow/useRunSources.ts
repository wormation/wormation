import { computed, onScopeDispose, ref, type Ref, shallowRef, triggerRef, watch } from 'vue'

import { runClient } from '@/api/client'
import type { GetRunResponse, RunState } from '@/gen/wormation/v1/run_pb'
import {
  canvasStates, coversInput, type GraphMark, hasOutput, inputItems, markFlow, nodeState, type RunRecord, staleInput, staleOutput,
} from './runSources'
import { isActive } from './runview'

const MAX_RUNS = 20
const MAX_LOOKUPS = 5

export interface DebugSession {
  record: RunRecord
  trigger: { id: string; name: string }
  /** `reference` replays the stored event because the output is too large to pin. */
  mode: 'pinned' | 'reference' | 'inspect'
  /** Why the trigger could not be pinned. */
  note?: string
}
export interface RunView {
  record: RunRecord
  kind: 'latest' | 'original' | 'recent'
  stale?: string
}

interface Options {
  flowId: () => string
  graph: Ref<GraphMark>
  /** The run followed on the canvas. */
  current: () => { id?: string; state?: RunState }
  /** Whether the followed run no longer matches the canvas. Not read during setup. */
  excluded: () => boolean
  /** The user's choice between upstream triggers. */
  trigger: () => string | undefined
  origin: (nodeId: string) => string | undefined
  lookup: () => boolean
}

/** Remembers which runs can supply data for each node. Items stay on the server. */
export function useRunSources({ flowId, graph, current, excluded, trigger, origin, lookup }: Options) {
  const editorRuns = shallowRef<RunRecord[]>([])
  const session = shallowRef<DebugSession>()
  const recent = shallowRef<RunRecord[]>([])
  const looking = ref(false)
  let listed: string[] | undefined
  let request: AbortController | undefined
  onScopeDispose(() => request?.abort())

  function forgetRecent() {
    request?.abort()
    request = undefined
    listed = undefined
    looking.value = false
    recent.value = []
  }

  function clear() {
    editorRuns.value = []
    session.value = undefined
    forgetRecent()
  }

  function started(record: Omit<RunRecord, 'editor' | 'state'>) {
    editorRuns.value = [{ ...record, editor: true }, ...editorRuns.value].slice(0, MAX_RUNS)
  }

  watch(() => current().state, (state) => {
    const record = editorRuns.value.find(({ id }) => id === state?.run?.id)
    if (!record || !state) return
    const finished = isActive(record.state) || !record.state
    record.state = state
    triggerRef(editorRuns)
    if (finished && !isActive(state)) forgetRecent()
  }, { flush: 'sync' })

  function start(next: DebugSession) {
    // Earlier test results describe other data. An active run keeps its place until it ends.
    editorRuns.value = editorRuns.value.filter(({ id }) => id === current().id && isActive(current().state))
    for (const record of editorRuns.value) superseded.add(record.id)
    session.value = next
  }
  const superseded = new Set<string>()

  function remove(id: string) {
    editorRuns.value = editorRuns.value.filter((record) => record.id !== id)
    recent.value = recent.value.filter((record) => record.id !== id)
    if (session.value?.record.id !== id) return false
    session.value = undefined
    return true
  }

  const usable = computed(() => {
    const { id } = current()
    return editorRuns.value.filter((record) => record.state
      && !(superseded.has(record.id) && !isActive(record.state)) && !(record.id === id && excluded()))
  })
  const candidates = computed<Omit<RunView, 'stale'>[]>(() => [
    ...usable.value.map((record) => ({ record, kind: 'latest' as const })),
    ...(session.value ? [{ record: session.value.record, kind: 'original' as const }]
      : recent.value.map((record) => ({ record, kind: 'recent' as const }))),
  ])
  const canvas = computed(() => canvasStates(
    [...usable.value, ...(session.value ? [session.value.record] : [])], graph.value, current().id,
  ))

  const suitsTrigger = (record: RunRecord) => !trigger() || !record.state?.run?.triggerNodeId
    || record.state.run.triggerNodeId === trigger()

  /** At most one view per kind, newest first. */
  function distinct(views: Omit<RunView, 'stale'>[]) {
    return views.filter((view, index) => views.findIndex(({ kind }) => kind === view.kind) === index)
  }
  function inputs(id: string): RunView[] {
    return distinct(candidates.value.filter(({ record }) => suitsTrigger(record) && coversInput(record, graph.value, id)))
      .map((view) => ({ ...view, stale: staleInput(view.record, graph.value, id, origin) }))
  }
  function outputs(id: string): RunView[] {
    return distinct(candidates.value.filter(({ record }) => nodeState(record, id)
      && record.graph.steps.get(id)?.type === graph.value.steps.get(id)?.type
      && (!record.state?.run?.dataDiscarded)))
      .map((view) => ({ ...view, stale: staleOutput(view.record, graph.value, id, origin) }))
  }

  const find = (id: string) => candidates.value.find(({ record }) => record.id === id)?.record

  /** Looks for a finished execution with data for a node that has none. Starts nothing. */
  async function findRecent(id: string) {
    const step = graph.value.steps.get(id)
    if (!step || session.value || !lookup() || looking.value) return
    const suits = (record: RunRecord) => coversInput(record, graph.value, id) || hasOutput(record, graph.value, id)
    if (candidates.value.some(({ record }) => suits(record))) return
    const controller = new AbortController()
    request = controller
    looking.value = true
    try {
      if (!listed) {
        const { runs } = await runClient.listRuns({ flowId: flowId() }, { signal: controller.signal })
        if (controller.signal.aborted) return
        const known = new Set(editorRuns.value.map((record) => record.id))
        listed = runs.filter((run) => run.finishedAt && !run.dataDiscarded && !known.has(run.id))
          .slice(0, MAX_LOOKUPS).map((run) => run.id)
      }
      while (listed.length) {
        const runId = listed.shift()
        const response = await runClient.getRun({ runId }, { signal: controller.signal })
        if (controller.signal.aborted) return
        const record = toRecord(response)
        if (!record) continue
        recent.value = [...recent.value, record]
        if (suits(record)) return
      }
    } catch {
      // Recent data is a convenience. Load input still works without it.
    } finally {
      if (request === controller) {
        request = undefined
        looking.value = false
      }
    }
  }

  return { editorRuns, session, recent, looking, canvas, started, start, remove, clear, inputs, outputs, find, findRecent, inputItems }
}

export function toRecord({ state, definition }: GetRunResponse): RunRecord | undefined {
  if (!state?.run || !definition) return undefined
  return { id: state.run.id, editor: false, graph: markFlow(definition), state }
}
