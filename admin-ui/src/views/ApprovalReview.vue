<script setup lang="ts">
import { create, toBinary, type MessageInitShape } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { computed, onMounted, onUnmounted, ref, shallowRef, watch } from 'vue'
import { toast } from 'vue-sonner'
import { errorMessage, runClient } from '@/api/client'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { formatTime } from '@/flow/runview'
import { ApprovalDecision, ApprovalStatus, GetApprovalReviewResponseSchema, SubmitApprovalDecisionRequestSchema, type ApprovalAnswerSchema,
  type ApprovalOutcome, type GetApprovalReviewResponse, type RunApproval } from '@/gen/wormation/v1/run_pb'

const props = defineProps<{ initial: RunApproval; offset: number; filtered: boolean }>()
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
  return ['Unknown', 'Awaiting decision', 'Approved', 'Rejected', 'Timed out', 'Run closed'][result.status]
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
  return o.destinations.map(d => `${d.name && d.name !== d.nodeId ? `${d.name} (${d.nodeId})` : d.nodeId}${d.disabled ? ' · disabled' : ''}`).join(', ')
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
  <article class="min-w-0 space-y-5 py-5 wrap-anywhere md:pl-8">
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
        <p class="text-muted-foreground">
          {{ row.flowName }} / {{ detail.nodeName || row.nodeId }}
        </p>
        <div class="mt-1 flex flex-wrap items-baseline justify-between gap-2">
          <h2 class="text-xl font-semibold whitespace-pre-wrap">
            {{ row.prompt }}
          </h2>
          <Badge
            role="status"
            :variant="pending ? 'default' : 'secondary'"
          >
            {{ status }}
          </Badge>
        </div>
      </header>
      <div>
        <p class="font-medium">
          {{ revision }}
        </p>
        <p v-if="pending">
          Respond by {{ formatTime(row.expiresAt) }}
        </p>
        <p v-else>
          {{ row.decidedBy ? `Recorded by ${row.decidedBy}` : '' }} {{ row.decidedAt ? formatTime(row.decidedAt) : '' }}
        </p>
        <p
          v-if="detail.itemCount"
          class="mt-1 text-xs text-muted-foreground"
        >
          {{ detail.itemCount }} item(s). Review details use the first item.
        </p>
      </div>
      <p
        v-if="detail.description"
        class="whitespace-pre-wrap"
      >
        {{ detail.description }}
      </p>
      <dl
        v-if="detail.details.length"
        class="grid grid-cols-[minmax(5rem,1fr)_2fr] gap-2"
      >
        <template
          v-for="d in detail.details"
          :key="d.label"
        >
          <dt class="text-muted-foreground">
            {{ d.label }}
          </dt><dd class="whitespace-pre-wrap">
            {{ d.value.trim() ? d.value : 'Blank' }}
          </dd>
        </template>
      </dl>
      <form
        class="space-y-4"
        @submit.prevent="review"
      >
        <div class="flex flex-wrap items-baseline justify-between gap-2">
          <h3 class="font-semibold">
            What happens next?
          </h3>
          <RouterLink
            class="text-primary-text underline"
            :to="{ name: 'flow', params: { id: row.flowId }, query: { run: row.runId, approvalNode: row.nodeId, request: row.id, offset, filtered: filtered ? '1' : undefined } }"
          >View execution</RouterLink>
        </div>
        <p
          v-if="detail.previewError"
          role="alert"
        >
          {{ detail.previewError }} Verify the route before deciding.
        </p>
        <fieldset
          :disabled="busy || !pending"
          class="min-w-0 divide-y border-y"
        >
          <legend class="sr-only">
            Choose a decision
          </legend>
          <label
            v-for="o in detail.outcomes"
            :key="o.key"
            class="grid grid-cols-[1rem_minmax(0,1fr)] gap-2 px-2 py-3 sm:grid-cols-[1rem_10rem_minmax(0,1fr)]"
            :class="choice === o.key ? 'bg-muted' : o.key !== 'timeout' && pending ? 'cursor-pointer hover:bg-muted/60' : 'text-muted-foreground'"
          >
            <input
              v-if="pending && o.key !== 'timeout'"
              type="radio"
              name="decision"
              :value="o.key"
              :checked="choice === o.key"
              @change="reset(o.key)"
            >
            <span v-else />
            <span class="font-medium">{{ o.key === 'timeout' ? 'If time runs out' : o.label }}</span>
            <span class="col-start-2 sm:col-start-3">→ {{ destinations(o) }}</span>
            <span
              v-if="o.description && (o.key === 'timeout' || !pending)"
              class="col-start-2 whitespace-pre-wrap sm:col-span-2"
            >{{ o.description }}</span>
          </label>
        </fieldset>
        <fieldset
          v-if="pending && selected"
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
        <div
          v-if="pending"
          class="flex justify-end gap-2"
        >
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
