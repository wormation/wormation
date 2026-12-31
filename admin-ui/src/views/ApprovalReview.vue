<script setup lang="ts">
import { create, toBinary, type MessageInitShape } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { computed, onMounted, onUnmounted, ref, shallowRef, watch } from 'vue'
import { toast } from 'vue-sonner'
import { errorMessage, runClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { formatTime } from '@/flow/runview'
import { cn } from '@/lib/utils'
import { ApprovalDecision, ApprovalStatus, GetApprovalReviewResponseSchema, SubmitApprovalDecisionRequestSchema, type ApprovalAnswerSchema,
  type ApprovalOutcome, type GetApprovalReviewResponse, type RunApproval } from '@/gen/wormation/v1/run_pb'
import { approvalStatus, isLongText, shortDateTime, takenOutcome } from './approvalStatus'

const props = defineProps<{ initial: RunApproval; offset: number; filtered: boolean; userId?: string }>()
const emit = defineEmits<{ update: [row: RunApproval]; unavailable: [] }>()
const detail = shallowRef<GetApprovalReviewResponse>()
const row = computed(() => detail.value?.approval ?? props.initial)
const pending = computed(() => row.value.status === ApprovalStatus.PENDING)
const choice = ref('')
defineExpose({ editing: computed(() => pending.value && !!choice.value) })
const selected = computed(() => detail.value?.outcomes.find(o => o.key === choice.value))
const answers = ref<Record<string, string | boolean | number>>({})
function longText(key: string, event: Event) {
  if (event.target instanceof HTMLTextAreaElement) answers.value[key] = event.target.value
}
const failure = ref('')
const validation = ref('')
const busy = ref(false)
const confirming = ref(false)
const controller = new AbortController()
const { signal } = controller
const status = computed(() => {
  const result = row.value
  if (result.status === ApprovalStatus.CUSTOM) return detail.value?.outcomes.find(o => o.key === result.outcome)?.label ?? result.outcome
  return approvalStatus(result).label
})
const taken = computed(() => detail.value?.outcomes.find(o => o.key === takenOutcome(row.value)))
const others = computed(() => detail.value?.outcomes.filter(o => o !== taken.value) ?? [])
const reviewer = computed(() => {
  const { decidedBy } = row.value
  return !decidedBy ? '' : decidedBy === props.userId ? 'by you' : 'by another reviewer'
})
// Node IDs only help when two different steps share a name.
const sharedNames = computed(() => {
  const ids = new Map<string, string>()
  const shared = new Set<string>()
  for (const { name, nodeId } of detail.value?.outcomes.flatMap(o => o.destinations) ?? []) {
    if ((ids.get(name) ?? nodeId) !== nodeId) shared.add(name)
    ids.set(name, nodeId)
  }
  return shared
})
const revision = computed(() => {
  const { mode, flowVersion: v, publishedVersion: live, unsavedDraft } = row.value
  const version = v ? `This request follows v${v}.` : unsavedDraft ? 'Unsaved draft.' : 'Request revision unknown.'
  const publication = !mode ? 'Publication unknown.' : !live ? 'No published version.' :
    live === v ? 'This is the published version.' : `New requests use v${live}.`
  return `${mode === 'manual' ? 'Manual run. ' : ''}${version} ${publication}`
})
function destinations(o: ApprovalOutcome) {
  if (detail.value?.previewError) return 'Preview unavailable'
  return o.destinations.map(d => `${!d.name ? d.nodeId : sharedNames.value.has(d.name) ? `${d.name} (${d.nodeId})` : d.name}${d.disabled ? ' · disabled' : ''}`).join(', ')
    + (o.remaining ? ` and ${o.remaining} more` : '') || 'No connected step'
}
function reset(key = '') {
  confirming.value = false
  choice.value = key
  answers.value = {}
  validation.value = ''
  failure.value = ''
}
async function load() {
  const { id } = props.initial
  try {
    return await runClient.getApprovalReview({ approvalId: id }, { signal })
  } catch (err) {
    if (ConnectError.from(err).code !== Code.Unimplemented || props.initial.behaviorVersion > 1) throw err
    const page = await runClient.listApprovals({ runId: props.filtered ? props.initial.runId : '', offset: props.offset }, { signal })
    const approval = page.approvals.find(a => a.id === id)
    if (!approval) throw new ConnectError('Unavailable', Code.NotFound)
    return create(GetApprovalReviewResponseSchema, { approval, previewError: 'This server does not provide a route preview.',
      outcomes: [{ key: 'approved', label: 'Approve' }, { key: 'rejected', label: 'Reject' }, { key: 'timeout', label: 'Timeout' }] })
  }
}
async function refresh() {
  if (busy.value) return false
  busy.value = true
  failure.value = ''
  try {
    const next = await load()
    if (signal.aborted) return false
    if (!next.approval || next.approval.id !== props.initial.id) throw new ConnectError('Unavailable', Code.NotFound)
    if (detail.value && (next.approval.publishedVersion !== row.value.publishedVersion ||
      next.previewError !== detail.value.previewError)) confirming.value = false
    detail.value = next
    emit('update', next.approval)
    if (!pending.value) reset()
    return pending.value
  } catch (err) {
    if (signal.aborted) return false
    confirming.value = false
    if ([Code.NotFound, Code.PermissionDenied, Code.Unauthenticated].includes(ConnectError.from(err).code)) {
      reset()
      detail.value = undefined
      emit('unavailable')
    } else failure.value = errorMessage(err)
    return false
  } finally { busy.value = false }
}
onMounted(refresh)
onUnmounted(() => controller.abort())
watch(confirming, (open, _, cleanup) => {
  if (!open) return
  const timer = window.setInterval(refresh, 5000)
  cleanup(() => clearInterval(timer))
})
function submission() {
  const values: MessageInitShape<typeof ApprovalAnswerSchema>[] = []
  for (const { key } of selected.value?.fields ?? []) {
    const value = answers.value[key]
    if (value === undefined || value === '') continue
    if (typeof value === 'boolean') values.push({ key, value: { case: 'checked', value } })
    else if (typeof value === 'number') values.push({ key, value: { case: 'number', value } })
    else values.push({ key, value: { case: 'text', value } })
  }
  return create(SubmitApprovalDecisionRequestSchema, { approvalId: row.value.id, outcome: choice.value, answers: values })
}
async function review() {
  if (!selected.value) return
  validation.value = ''
  const bytes = (s: string) => new TextEncoder().encode(s).length
  for (const f of selected.value.fields) {
    const value = answers.value[f.key]
    if (typeof value === 'string' && ((f.required && !value.trim()) ||
      bytes(value) > (f.kind === 'text' ? 256 : 2048))) {
      validation.value = `Check ${f.label}: enter a nonblank value within the byte limit.`
      document.getElementById(`answer-${f.key}`)?.focus()
      return
    }
  }
  const request = submission()
  const data = Object.fromEntries(request.answers.map(a => [a.key, a.value.value]))
  if (toBinary(SubmitApprovalDecisionRequestSchema, request).length > 8192 || bytes(JSON.stringify(data)) > 8192) {
    validation.value = 'Shorten your answers. The entire submission must fit in 8 KiB.'
    const first = request.answers[0]
    if (first) document.getElementById(`answer-${first.key}`)?.focus()
    return
  }
  if (await refresh() && selected.value) confirming.value = true
}
async function submit() {
  if (!confirming.value || !selected.value || !await refresh() || !confirming.value) return
  const approvalId = row.value.id
  busy.value = true
  let issue = ''
  try {
    if (row.value.behaviorVersion === 2) {
      await runClient.submitApprovalDecision(submission(), { signal })
    } else {
      await runClient.decideApproval({ approvalId, decision: choice.value === 'approved' ? ApprovalDecision.APPROVE : ApprovalDecision.REJECT }, { signal })
    }
    if (!signal.aborted) {
      reset()
      toast.success('Decision recorded')
    }
  } catch (err) {
    if ([Code.NotFound, Code.PermissionDenied, Code.Unauthenticated].includes(ConnectError.from(err).code)) {
      reset()
      detail.value = undefined
      if (!signal.aborted) emit('unavailable')
      return
    }
    issue = errorMessage(err)
  }
  finally { confirming.value = false; busy.value = false }
  if (!signal.aborted && await refresh() && issue) failure.value = issue
}
</script>

<template>
  <article class="min-w-0 max-w-4xl space-y-6 py-5 wrap-anywhere md:pl-8">
    <div
      v-if="failure"
      role="alert"
      class="text-destructive"
    >
      {{ failure }} <Button
        variant="link"
        @click="refresh"
      >
        Retry
      </Button>
    </div>
    <p
      v-if="!detail && !failure"
      role="status"
    >
      Loading review…
    </p>
    <template v-if="detail">
      <header>
        <div class="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
          <p class="text-muted-foreground">
            {{ row.flowName }} / {{ detail.nodeName || row.nodeId }}
          </p>
          <RouterLink
            class="text-primary-text underline"
            :to="{ name: 'flow', params: { id: row.flowId }, query: { run: row.runId, approvalNode: row.nodeId, request: row.id, offset, filtered: filtered ? '1' : undefined } }"
          >View execution</RouterLink>
        </div>
        <h2 class="mt-1 text-2xl font-semibold whitespace-pre-wrap">
          {{ row.prompt }}
        </h2>
        <div class="mt-3 flex flex-wrap items-center gap-x-3 gap-y-1">
          <span
            role="status"
            :class="cn('inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 font-medium', approvalStatus(row).badge)"
          >
            <component
              :is="approvalStatus(row).icon"
              class="size-4 shrink-0"
              aria-hidden="true"
            />
            <span>{{ status }}</span>
          </span>
          <span v-if="pending">
            Respond by <time
              class="font-medium"
              :datetime="row.expiresAt"
              :title="formatTime(row.expiresAt)"
            >{{ shortDateTime(row.expiresAt) }}</time>
          </span>
          <span
            v-else
            class="text-muted-foreground"
          >
            <span
              v-if="reviewer"
              :title="row.decidedBy"
            >{{ reviewer }}{{ row.decidedAt ? ' · ' : '' }}</span>
            <time
              v-if="row.decidedAt"
              :datetime="row.decidedAt"
              :title="formatTime(row.decidedAt)"
            >{{ shortDateTime(row.decidedAt) }}</time>
          </span>
        </div>
      </header>
      <p
        v-if="detail.description"
        class="text-base whitespace-pre-wrap"
      >
        {{ detail.description }}
      </p>
      <section
        v-if="detail.details.length"
        aria-label="Request details"
        class="rounded-lg border px-4 py-1"
      >
        <dl class="divide-y">
          <div
            v-for="(d, index) in detail.details"
            :key="index"
            class="grid gap-x-4 gap-y-1 py-3"
            :class="{ 'sm:grid-cols-[9rem_minmax(0,1fr)]': !isLongText(d.value) }"
          >
            <dt class="text-muted-foreground">
              {{ d.label }}
            </dt>
            <dd
              class="whitespace-pre-wrap"
              :class="!d.value.trim() ? 'text-muted-foreground' : isLongText(d.value) ? 'max-w-prose text-base leading-relaxed' : 'font-medium'"
            >
              {{ d.value.trim() ? d.value.trimEnd() : 'Blank' }}
            </dd>
          </div>
        </dl>
      </section>
      <p
        v-if="detail.itemCount > 1"
        :class="{ 'text-muted-foreground': !pending }"
      >
        This request covers {{ detail.itemCount }} items. The details show the first one.
      </p>
      <section
        v-if="!pending"
        class="space-y-2"
      >
        <h3 class="font-semibold">
          What happened next
        </h3>
        <p
          v-if="detail.previewError"
          role="alert"
        >
          {{ detail.previewError }}
        </p>
        <p v-if="taken">
          <span class="font-medium">{{ taken.key === 'timeout' ? 'Time ran out' : taken.label }}</span>
          → {{ destinations(taken) }}
        </p>
        <p v-else>
          {{ row.status === ApprovalStatus.CLOSED ? 'The run closed before a decision was made.' : 'The recorded outcome is unavailable.' }}
        </p>
        <p
          v-if="taken?.description"
          class="whitespace-pre-wrap text-muted-foreground"
        >
          {{ taken.description }}
        </p>
        <details v-if="others.length">
          <summary class="cursor-pointer text-muted-foreground">
            Other outcomes ({{ others.length }})
          </summary>
          <ul class="mt-2 space-y-2 border-l pl-4 text-muted-foreground">
            <li
              v-for="o in others"
              :key="o.key"
            >
              {{ o.key === 'timeout' ? 'If time runs out' : o.label }} → {{ destinations(o) }}
              <span
                v-if="o.description"
                class="block whitespace-pre-wrap"
              >{{ o.description }}</span>
            </li>
          </ul>
        </details>
      </section>
      <form
        v-if="pending"
        class="space-y-4"
        @submit.prevent="review"
      >
        <h3 class="font-semibold">
          Your decision
        </h3>
        <p
          v-if="detail.previewError"
          role="alert"
        >
          {{ detail.previewError }} Verify the route before deciding.
        </p>
        <fieldset
          :disabled="busy"
          class="min-w-0 space-y-2"
        >
          <legend class="sr-only">
            Choose a decision
          </legend>
          <template
            v-for="o in detail.outcomes"
            :key="o.key"
          >
            <label
              v-if="o.key !== 'timeout'"
              class="grid cursor-pointer grid-cols-[1rem_minmax(0,1fr)] gap-x-3 rounded-lg border px-4 py-3"
              :class="choice === o.key ? 'border-primary bg-muted' : 'hover:bg-muted/60'"
            >
              <input
                type="radio"
                name="decision"
                class="mt-0.5"
                :value="o.key"
                :checked="choice === o.key"
                @change="reset(o.key)"
              >
              <span class="font-medium">{{ o.label }}</span>
              <span class="col-start-2 text-muted-foreground">→ {{ destinations(o) }}</span>
            </label>
            <div
              v-else
              class="px-4 text-muted-foreground"
            >
              If time runs out → {{ destinations(o) }}
              <span
                v-if="o.description"
                class="block whitespace-pre-wrap"
              >{{ o.description }}</span>
            </div>
          </template>
        </fieldset>
        <fieldset
          v-if="selected && (selected.description || selected.fields.length)"
          :key="selected.key"
          class="space-y-3"
          :disabled="busy"
        >
          <legend class="font-semibold">
            {{ selected.label }}
          </legend>
          <p
            v-if="selected.description"
            class="whitespace-pre-wrap"
          >
            {{ selected.description }}
          </p>
          <label
            v-for="f in selected.fields"
            :key="f.key"
            class="block space-y-1"
          >
            <span>{{ f.label }} ({{ f.required ? 'required' : 'optional' }})</span>
            <textarea
              v-if="f.kind === 'longText'"
              :id="`answer-${f.key}`"
              :value="String(answers[f.key] ?? '')"
              class="answer"
              :required="f.required"
              @input="longText(f.key, $event)"
            />
            <select
              v-else-if="f.kind === 'choice'"
              :id="`answer-${f.key}`"
              v-model="answers[f.key]"
              class="answer"
              :required="f.required"
            >
              <option value="">Select…</option>
              <option
                v-for="c in f.choices"
                :key="c.key"
                :value="c.key"
              >{{ c.label }}</option>
            </select>
            <input
              v-else-if="f.kind === 'checkbox'"
              :id="`answer-${f.key}`"
              v-model="answers[f.key]"
              type="checkbox"
              class="ml-2"
              :required="f.required"
            >
            <input
              v-else-if="f.kind === 'number'"
              :id="`answer-${f.key}`"
              v-model.number="answers[f.key]"
              type="number"
              step="any"
              :min="f.min"
              :max="f.max"
              class="answer"
              :required="f.required"
            >
            <input
              v-else
              :id="`answer-${f.key}`"
              v-model="answers[f.key]"
              :type="f.kind === 'date' ? 'date' : 'text'"
              class="answer"
              :required="f.required"
            >
          </label>
        </fieldset>
        <p
          v-if="validation"
          role="alert"
          class="text-destructive"
        >
          {{ validation }}
        </p>
        <div class="flex justify-end gap-2">
          <Button
            type="button"
            variant="outline"
            :disabled="busy"
            @click="reset()"
          >
            Cancel
          </Button>
          <Button
            type="submit"
            :disabled="busy || !selected"
          >
            Review decision
          </Button>
        </div>
      </form>
      <p class="border-t pt-3 text-xs text-muted-foreground">
        {{ revision }}
      </p>
      <Dialog v-model:open="confirming">
        <DialogContent
          v-if="selected"
          class="max-h-[85vh] overflow-y-auto wrap-anywhere"
        >
          <DialogHeader>
            <DialogTitle>Confirm: {{ selected.label }}</DialogTitle>
            <DialogDescription>{{ row.prompt }} · {{ revision }}</DialogDescription>
          </DialogHeader>
          <p class="whitespace-pre-wrap">
            {{ detail.description }}
          </p>
          <p
            v-for="d in detail.details"
            :key="d.label"
            class="whitespace-pre-wrap"
          >
            {{ d.label }}: {{ d.value.trim() ? d.value : 'Blank' }}
          </p>
          <p>{{ detail.previewError || `Next: ${destinations(selected)}` }}</p>
          <p class="whitespace-pre-wrap">
            {{ selected.description }}
          </p>
          <p
            v-for="f in selected.fields"
            :key="f.key"
            class="whitespace-pre-wrap"
          >
            {{ f.label }}: {{ f.choices.find(c => c.key === answers[f.key])?.label ?? (answers[f.key] === '' ? undefined : answers[f.key]) ?? 'Unanswered' }}
          </p>
          <DialogFooter>
            <Button
              variant="outline"
              :disabled="busy"
              @click="confirming = false"
            >
              Edit decision
            </Button>
            <Button
              :disabled="busy"
              @click="submit"
            >
              Confirm {{ selected.label }}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </template>
  </article>
</template>

<style scoped>
.answer { display: block; width: 100%; padding: .5rem; border: 1px solid var(--input); border-radius: var(--radius); background: var(--background); }
</style>
