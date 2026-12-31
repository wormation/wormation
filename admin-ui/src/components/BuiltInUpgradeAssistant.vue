<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { computed, onMounted, onUnmounted, ref, shallowRef } from 'vue'
import { errorMessage, flowClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import {
  NodeUpdateSource, NodeUpdateState, type FlowNodeUpdates, type NodeUpdate,
  type ReviewBuiltInUpgradeResponse,
} from '@/gen/wormation/v1/flow_pb'

const props = defineProps<{ search: string }>()
const emit = defineEmits<{ close: []; refresh: [] }>()
const controller = new AbortController()
const { signal } = controller
const limit = 25
const query = { source: NodeUpdateSource.BUILT_IN, state: NodeUpdateState.UPDATE_AVAILABLE, limit }
const flows = shallowRef<FlowNodeUpdates[]>([])
const offset = ref(0)
const next = ref<number>()
const selected = ref(new Map<string, Set<string>>())
const busy = ref('')
const error = ref('')
const stopping = ref(false)
const step = ref<'select' | 'prepare' | 'review' | 'apply' | 'results'>('select')
type Draft = { flow: FlowNodeUpdates; nodes: NodeUpdate[] }
type Review = Draft & ({ ready: true; preview: ReviewBuiltInUpgradeResponse } | { ready: false; reason: string })
const reviews = shallowRef<Review[]>([])
const outcomes = ref(new Map<string, string>())
const ready = computed(() => reviews.value.filter(r => r.ready))
const selection = computed(() => flows.value.map(flow => ({
  flow, nodes: flow.nodes.filter(n => selected.value.get(flow.id)?.has(n.id)),
})).filter(d => d.nodes.length))
const count = computed(() => selection.value.reduce((sum, d) => sum + d.nodes.length, 0))
const all = computed(() => flows.value.every(f => selected.value.get(f.id)?.size === f.nodes.length))
const large = computed(() => flows.value.some(f => f.nodes.length > 100))

function toggleFlow(flow: FlowNodeUpdates, checked: boolean) {
  if (checked) selected.value.set(flow.id, new Set(flow.nodes.map(n => n.id)))
  else selected.value.delete(flow.id)
}
function togglePage() {
  const checked = !all.value
  for (const flow of flows.value) toggleFlow(flow, checked)
}
function toggleNode(flow: FlowNodeUpdates, node: NodeUpdate) {
  const ids = selected.value.get(flow.id) ?? new Set<string>()
  if (!ids.delete(node.id) && ids.size < 100) ids.add(node.id)
  selected.value.set(flow.id, ids)
}
async function load(start = 0) {
  step.value = 'select'
  error.value = ''
  busy.value = 'Checking drafts…'
  selected.value.clear()
  flows.value = []
  reviews.value = []
  outcomes.value.clear()
  try {
    const page = await flowClient.listNodeUpdates({ ...query, search: props.search, offset: start }, { signal })
    flows.value = page.flows
    offset.value = start
    next.value = page.nextOffset
  } catch (e) { error.value = errorMessage(e) }
  finally { busy.value = '' }
}
async function more(flow: FlowNodeUpdates) {
  busy.value = 'Loading nodes…'
  error.value = ''
  try {
    const page = await flowClient.listNodeUpdates({
      ...query, search: props.search, flowId: flow.id, nodeOffset: flow.nodes.length,
    }, { signal })
    const current = page.flows[0]
    if (!current?.nodes.length || current.id !== flow.id || current.draftVersion !== flow.draftVersion) {
      throw new Error('Draft changed. Check again before selecting nodes.')
    }
    flows.value = flows.value.map(f => f === flow ? { ...current, nodes: [...f.nodes, ...current.nodes] } : f)
  } catch (e) { error.value = errorMessage(e) }
  finally { busy.value = '' }
}
function request({ flow, nodes }: Draft) {
  return {
    flowId: flow.id, draftVersion: flow.draftVersion,
    selection: nodes.map(n => ({ nodeId: n.id, source: Number(n.currentVersion), target: Number(n.availableVersion) })),
  }
}
async function prepare() {
  step.value = 'prepare'
  error.value = ''
  stopping.value = false
  const results: Review[] = []
  for (const draft of selection.value) {
    if (signal.aborted || stopping.value) break
    busy.value = `Reviewing ${results.length + 1} of ${selection.value.length}: ${draft.flow.name}`
    try {
      const preview = await flowClient.reviewBuiltInUpgrade(request(draft), { signal })
      if (!preview.review || draft.nodes.some(n => !Object.hasOwn(preview.changes, n.id))) {
        throw new Error('Incomplete review. Check again.')
      }
      results.push({ ...draft, ready: true, preview })
    } catch (e) {
      const reason = ConnectError.from(e).code === Code.Unimplemented
        ? 'Update the server to review built-in upgrades.' : errorMessage(e)
      results.push({ ...draft, ready: false, reason })
    }
  }
  reviews.value = results
  step.value = stopping.value ? 'select' : 'review'
  busy.value = ''
}
async function apply() {
  step.value = 'apply'
  stopping.value = false
  for (const [index, draft] of ready.value.entries()) {
    if (signal.aborted) return
    const { id, name } = draft.flow
    if (stopping.value) {
      outcomes.value.set(id, 'Skipped')
      continue
    }
    busy.value = `Saving ${index + 1} of ${ready.value.length}: ${name}`
    try {
      const saved = await flowClient.applyBuiltInUpgrade({
        request: request(draft), review: draft.preview.review,
      }, { signal })
      outcomes.value.set(id, `Saved draft v${saved.draftVersion}`)
    } catch (e) {
      const conflict = [Code.FailedPrecondition, Code.Aborted].includes(ConnectError.from(e).code)
      outcomes.value.set(id, `${conflict ? 'Conflict' : 'Check the current revision'}: ${errorMessage(e)}`)
    }
  }
  step.value = 'results'
  busy.value = ''
  emit('refresh')
}
onMounted(() => load())
onUnmounted(() => controller.abort())
</script>

<template>
  <Dialog
    open
    @update:open="open => { if (!open && !busy) emit('close') }"
  >
    <DialogContent
      :show-close-button="false"
      class="flex max-h-[92dvh] flex-col gap-0 overflow-hidden p-0 sm:max-w-3xl"
    >
      <DialogHeader class="border-b p-5 text-left">
        <DialogTitle>Built-in upgrade assistant</DialogTitle>
        <DialogDescription class="wrap-anywhere">
          <template v-if="step === 'results'">
            Test saved drafts before publishing. To undo an upgrade, restore the previous draft in Versions.
          </template>
          <template v-else-if="step === 'review' || step === 'apply'">
            {{ ready.length }} of {{ reviews.length }} drafts ready. Check downstream expressions and output shapes before publishing.
          </template>
          <template v-else>
            Choose built-in nodes in saved drafts<span v-if="search"> matching “{{ search }}”</span>.
            Review changes before saving. Published flows stay unchanged.
          </template>
        </DialogDescription>
      </DialogHeader>
      <div class="min-h-0 overflow-y-auto p-5 text-sm wrap-anywhere">
        <p
          v-if="error"
          role="alert"
          class="text-destructive"
        >
          {{ error }}
        </p>
        <fieldset
          v-if="step === 'select' || step === 'prepare'"
          :disabled="!!busy"
          class="min-w-0 divide-y"
        >
          <p v-if="!flows.length && !busy && !error">
            No built-in draft updates on this page.
          </p>
          <label
            v-if="flows.length && !large"
            class="flex items-center gap-2 pb-3 font-medium"
          >
            <input
              type="checkbox"
              :checked="all"
              :indeterminate="count > 0 && !all"
              @change="togglePage"
            >
            Select all shown
          </label>
          <Button
            v-else-if="large"
            variant="outline"
            size="sm"
            :disabled="!count"
            @click="selected.clear()"
          >
            Clear selection
          </Button>
          <section
            v-for="flow in flows"
            :key="flow.id"
            class="space-y-2 py-3"
          >
            <label class="flex items-center gap-2 font-medium">
              <input
                type="checkbox"
                :checked="selected.get(flow.id)?.size === flow.nodes.length"
                :indeterminate="!!selected.get(flow.id)?.size && selected.get(flow.id)?.size !== flow.nodes.length"
                :disabled="flow.nodes.length > 100 && !selected.get(flow.id)?.size"
                @change="toggleFlow(flow, flow.nodes.length <= 100 && selected.get(flow.id)?.size !== flow.nodes.length)"
              >
              {{ flow.name }} · Draft v{{ flow.draftVersion }}
            </label>
            <p
              v-if="flow.nodeCount > 100"
              class="pl-5 text-muted-foreground"
            >
              Select up to 100 of {{ flow.nodeCount }} nodes per draft.
            </p>
            <label
              v-for="node in flow.nodes"
              :key="node.id"
              class="flex items-baseline gap-2 pl-5"
            >
              <input
                type="checkbox"
                :checked="selected.get(flow.id)?.has(node.id)"
                :disabled="selected.get(flow.id)?.size === 100 && !selected.get(flow.id)?.has(node.id)"
                @change="toggleNode(flow, node)"
              >
              <span class="min-w-0 grow">
                {{ node.name || node.id }}
                <span class="text-muted-foreground">{{ node.typeName }}{{ node.disabled ? ' · Disabled' : '' }}{{ node.published ? ' · Published' : '' }}</span>
              </span>
              <span class="shrink-0 tabular-nums">v{{ node.currentVersion }} → v{{ node.availableVersion }}</span>
            </label>
            <Button
              v-if="flow.nodeCount > flow.nodes.length"
              variant="outline"
              size="sm"
              @click="more(flow)"
            >
              Show more nodes
            </Button>
          </section>
          <div
            v-if="offset || next !== undefined"
            class="flex flex-wrap items-center gap-2 pt-3"
          >
            <Button
              variant="outline"
              :disabled="!offset"
              @click="load(offset - limit)"
            >
              Previous
            </Button>
            <Button
              variant="outline"
              :disabled="next === undefined"
              @click="load(next)"
            >
              Next
            </Button>
            Selection applies to this page only.
          </div>
        </fieldset>
        <div
          v-else
          class="divide-y"
        >
          <section
            v-for="draft in reviews"
            :key="draft.flow.id"
            class="space-y-2 py-3 first:pt-0"
          >
            <h3 class="font-semibold">
              <a
                class="underline"
                :href="`/flows/${draft.flow.id}`"
                target="_blank"
                rel="noopener"
              >{{ draft.flow.name }}</a> · v{{ draft.flow.draftVersion }} ·
              {{ outcomes.get(draft.flow.id) ?? (draft.ready ? 'Ready' : 'Skipped') }}
            </h3>
            <p
              v-if="!draft.ready"
              class="text-destructive"
            >
              {{ draft.reason }}
            </p>
            <div
              v-for="node in draft.nodes"
              :key="node.id"
            >
              <a
                :href="`/flows/${draft.flow.id}?focusNode=${encodeURIComponent(node.id)}`"
                target="_blank"
                rel="noopener"
                class="underline"
              >{{ node.name || node.id }}</a> · {{ node.typeName }} v{{ node.currentVersion }} → v{{ node.availableVersion }}
              <p
                v-if="draft.ready"
                class="text-muted-foreground"
              >
                {{ draft.preview.changes[node.id] }}
              </p>
            </div>
          </section>
        </div>
      </div>
      <DialogFooter class="flex-wrap items-center gap-2 border-t p-4">
        <template v-if="busy">
          <span
            role="status"
            class="min-w-0 wrap-anywhere"
          >{{ busy }}</span>
          <Button
            v-if="step === 'prepare' || step === 'apply'"
            variant="outline"
            :disabled="stopping"
            @click="stopping = true"
          >
            Stop after this draft
          </Button>
        </template>
        <template v-else>
          <Button
            variant="ghost"
            @click="emit('close')"
          >
            Close
          </Button>
          <template v-if="step === 'review'">
            <Button
              variant="outline"
              @click="step = 'select'"
            >
              Change selection
            </Button>
            <Button
              :disabled="!ready.length"
              @click="apply"
            >
              Apply to selected drafts ({{ ready.length }})
            </Button>
          </template>
          <template v-else>
            <Button
              variant="outline"
              @click="load()"
            >
              Check again
            </Button>
            <Button
              v-if="step === 'select'"
              :disabled="!count || !!error"
              @click="prepare"
            >
              Prepare migrations ({{ count }})
            </Button>
          </template>
        </template>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
