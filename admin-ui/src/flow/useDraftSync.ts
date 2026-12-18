import { Code, ConnectError } from '@connectrpc/connect'
import { computed, onScopeDispose, ref, shallowRef, watch, type Ref } from 'vue'
import { errorMessage, flowClient } from '@/api/client'
import type { Flow, WatchFlowResponse } from '@/gen/wormation/v1/flow_pb'

interface Editor {
  context: () => { id: string; user: string; tenant: string } | undefined
  base: Ref<bigint>
  saving: Ref<boolean>
  saved: Ref<string>
  snapshot: () => string
  persisted: (flow: Flow) => string
  draft: () => Flow
  blocked: () => boolean
  readonly: () => boolean
  validate: (automatic: boolean) => string | undefined
  badges: (active: boolean, published: bigint) => void
  acknowledge: (flow: Flow) => void
  replace: (flow: Flow) => void
  success: () => void
  failure: (error: unknown) => void
  clear: () => void
}

const delay = (attempt: number) => Math.min(30000, 1000 * 2 ** Math.min(attempt, 5) * (1 + Math.random()))

export function useDraftSync(editor: Editor) {
  const disposed = ref(false)
  onScopeDispose(() => { disposed.value = true })
  const context = computed(() => disposed.value ? undefined : editor.context())
  const current = computed(() => editor.snapshot())
  const dirty = computed(() => current.value !== editor.saved.value)
  const notice = shallowRef<WatchFlowResponse>()
  const latest = ref(0n)
  const stale = computed(() => !editor.saving.value && latest.value > editor.base.value)
  const autosave = ref(false)
  const warning = ref('')
  const problem = ref('')
  const stopped = ref('')
  const connection = ref<'connecting' | 'live' | 'offline' | 'unsupported'>('connecting')
  const comparing = shallowRef<Flow>()
  const fetching = ref(false)
  const uncertain = ref(false)
  const canWrite = computed(() => !!context.value && !editor.readonly() && !stopped.value
    && !stale.value && editor.base.value > 0n && !uncertain.value)
  const paused = computed(() => stopped.value || problem.value || (stale.value ? 'Newer draft' : '')
    || (connection.value === 'offline' ? 'Disconnected · retrying' : '')
    || (connection.value === 'unsupported' ? 'Live updates unavailable · save manually' : ''))
  let automaticAt = 0
  let followUp = false
  let submitted: string | undefined
  let watchAbort: AbortController | undefined
  let retry: ReturnType<typeof setTimeout> | undefined
  let failures = 0

  function terminal(code: Code) {
    if (code === Code.NotFound) stopped.value = 'Flow unavailable · copy your local changes'
    else if (code === Code.PermissionDenied || code === Code.Unauthenticated) {
      stopped.value = 'Access lost'
      editor.clear()
    } else return false
    watchAbort?.abort()
    return true
  }

  async function refresh(mode: 'clean' | 'compare' | 'discard' | 'reconcile' = 'clean') {
    const owner = context.value
    if (!owner || fetching.value || stopped.value || editor.saving.value) return
    if (mode === 'clean' && (dirty.value || editor.blocked() || !stale.value)) return
    const before = current.value
    clearTimeout(retry)
    fetching.value = true
    try {
      const { flow } = await flowClient.getFlow({ id: owner.id })
      if (context.value !== owner || stopped.value) return
      if (!flow || flow.id !== owner.id || flow.draftVersion < editor.base.value) throw new Error('Draft unavailable')
      if (flow.archivedAt || flow.packageSnapshot) {
        stopped.value = 'Draft is no longer editable'
        watchAbort?.abort()
        return
      }
      if (flow.draftVersion < latest.value) {
        retry = setTimeout(() => void refresh(mode === 'discard' ? 'clean' : mode), delay(failures++))
        return
      }
      latest.value = flow.draftVersion
      editor.badges(flow.enabled, flow.publishedVersion)
      if (mode === 'compare') {
        comparing.value = flow
        return
      }
      if (mode === 'reconcile') {
        if (stale.value && submitted && editor.persisted(flow) === submitted) {
          editor.acknowledge(flow)
          editor.saved.value = submitted
        }
        uncertain.value = false
        submitted = undefined
        failures = 0
        problem.value = ''
      }
      if (stale.value && !editor.blocked() && current.value === before && (mode === 'discard' || !dirty.value)) {
        editor.replace(flow)
        comparing.value = undefined
        problem.value = warning.value = ''
      }
    } catch (error) {
      if (context.value !== owner || terminal(ConnectError.from(error).code)) return
      problem.value = `Could not refresh · ${errorMessage(error)}`
      if (mode === 'reconcile' || mode === 'clean') retry = setTimeout(() => void refresh(mode), delay(failures++))
    } finally {
      if (context.value === owner) fetching.value = false
    }
  }

  async function save(automatic = false) {
    const owner = context.value
    if (!owner || !canWrite.value) return
    if (editor.saving.value) {
      if (!automatic) followUp = true
      return
    }
    if (!dirty.value) return
    if (automatic && (editor.blocked() || !autosave.value || connection.value !== 'live')) return
    if (automatic) automaticAt = Date.now()
    const invalid = editor.validate(automatic)
    if (invalid) {
      problem.value = invalid
      return
    }
    const sent = current.value
    const base = editor.base.value
    editor.saving.value = true
    problem.value = warning.value = ''
    try {
      const { flow, warnings } = await flowClient.saveFlow({
        flow: editor.draft(), expectedDraftVersion: base, message: automatic ? 'Autosave' : '',
      })
      if (context.value !== owner || stopped.value) return
      if (!flow || flow.id !== owner.id || flow.draftVersion <= base) throw new Error('Save not confirmed')
      editor.acknowledge(flow)
      editor.saved.value = sent
      warning.value = warnings.join(' · ')
      if (!automatic) editor.success()
    } catch (error) {
      if (context.value !== owner) return
      const code = ConnectError.from(error).code
      if (terminal(code)) return
      if (code === Code.InvalidArgument || code === Code.AlreadyExists || code === Code.ResourceExhausted) {
        if (sent === current.value) problem.value = `${errorMessage(error)} · Edit or save manually`
        if (!automatic) editor.failure(error)
      } else {
        submitted = sent
        uncertain.value = true
        problem.value = 'Checking saved version…'
      }
    } finally {
      if (context.value === owner) {
        editor.saving.value = false
        const again = followUp
        followUp = false
        if (uncertain.value) await refresh('reconcile')
        else if (stale.value) await refresh()
        if (context.value === owner && again && dirty.value && current.value !== sent) void save()
      }
    }
  }

  watch(context, (owner, _, cleanup) => {
    latest.value = 0n
    notice.value = comparing.value = undefined
    fetching.value = editor.saving.value = uncertain.value = followUp = false
    problem.value = stopped.value = warning.value = ''
    submitted = undefined
    connection.value = 'connecting'
    if (!owner) return
    const key = `wormation:autosave:${owner.tenant}:${owner.user}`
    autosave.value = localStorage.getItem(key) === 'true'
    const preference = watch(autosave, value => localStorage.setItem(key, String(value)), { flush: 'sync' })
    const controller = new AbortController()
    watchAbort = controller
    const signal = controller.signal
    let reconnect: ReturnType<typeof setTimeout>
    cleanup(() => {
      preference()
      controller.abort()
      clearTimeout(retry)
      clearTimeout(reconnect)
    })
    let attempts = 0
    async function listen(id: string) {
      if (signal.aborted) return
      try {
        for await (const event of flowClient.watchFlow({ id }, { signal })) {
          if (signal.aborted) return
          if (event.id !== id || event.draftVersion < editor.base.value || event.draftVersion < latest.value) continue
          const recovering = connection.value === 'offline'
          connection.value = 'live'
          attempts = 0
          notice.value = event
          latest.value = event.draftVersion
          editor.badges(event.active, event.publishedVersion)
          if (event.archived || (!event.editable && !editor.readonly())) {
            stopped.value = event.archived ? 'Flow archived' : 'Editing permission revoked'
            controller.abort()
            return
          }
          if (recovering || uncertain.value) {
            uncertain.value = true
            void refresh('reconcile')
          } else if (stale.value) void refresh()
        }
      } catch (error) {
        if (signal.aborted) return
        const code = ConnectError.from(error).code
        if (terminal(code)) return
        if (code === Code.Unimplemented) {
          connection.value = 'unsupported'
          return
        }
      }
      if (signal.aborted) return
      connection.value = 'offline'
      reconnect = setTimeout(() => void listen(id), delay(attempts++))
    }
    void listen(owner.id)
  }, { immediate: true, flush: 'sync' })

  watch(current, () => { if (!uncertain.value) problem.value = '' })
  watch([editor.blocked, dirty], () => { if (stale.value && !uncertain.value) void refresh() })
  watch([context, current, dirty, autosave, canWrite, editor.blocked, editor.saving, connection, problem], (_, __, cleanup) => {
    if (!autosave.value || !canWrite.value || !dirty.value || editor.blocked()
      || editor.saving.value || connection.value !== 'live' || problem.value) return
    const timer = setTimeout(() => void save(true), Math.max(3000, automaticAt + 30000 - Date.now()))
    cleanup(() => clearTimeout(timer))
  }, { immediate: true })
  return { autosave, notice, latest, stale, canWrite, paused, warning, connection, stopped, comparing, fetching, refresh, save }
}
