<script setup lang="ts">
import { computed, onUnmounted, ref, shallowRef, useId, watch } from 'vue'

import { errorMessage, flowClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import type { Flow, NodeReference, ReviewNodeRenameResponse } from '@/gen/wormation/v1/flow_pb'
import { nodeIdProblem } from './nodeId'

const props = defineProps<{
  nodeId: string
  draft: Flow
  /** Changes with every draft edit, so a review never applies to another draft. */
  revision: string
  /** Why the draft cannot change right now. */
  blocked?: string
}>()
const emit = defineEmits<{ apply: [draft: Flow, id: string]; close: [] }>()

const fieldId = useId()
const id = ref(props.nodeId)
const touched = ref(false)
const error = ref('')
const review = shallowRef<{ key: string; result: ReviewNodeRenameResponse }>()
const problem = computed(() => nodeIdProblem(id.value, props.nodeId, props.draft.nodes.map(node => node.id)))
const key = computed(() => JSON.stringify([id.value, props.revision]))
const ready = computed(() => !problem.value && review.value?.key === key.value ? review.value.result : undefined)

let timer: ReturnType<typeof setTimeout> | undefined
let request: AbortController | undefined
function stop() {
  clearTimeout(timer)
  request?.abort()
}
watch(key, (current) => {
  stop()
  error.value = ''
  if (problem.value) return
  timer = setTimeout(async () => {
    const controller = request = new AbortController()
    try {
      const result = await flowClient.reviewNodeRename(
        { flow: props.draft, nodeId: props.nodeId, newId: id.value }, { signal: controller.signal },
      )
      if (!controller.signal.aborted) review.value = { key: current, result }
    } catch (e) {
      if (!controller.signal.aborted) error.value = errorMessage(e)
    }
  }, 250)
})
onUnmounted(stop)

function label({ nodeId, field }: NodeReference) {
  const name = nodeId === id.value ? props.draft.nodes.find(node => node.id === props.nodeId)?.name
    : props.draft.nodes.find(node => node.id === nodeId)?.name
  return `${name || nodeId} · ${field}`
}
const summary = computed(() => {
  const result = ready.value
  if (!result) return ''
  const count = (n: number, one: string) => `${n} ${one}${n === 1 ? '' : 's'}`
  return `Updates ${count(result.connections, 'connection')} and ${count(result.updated.length, 'field')}.`
})
function apply() {
  touched.value = true
  if (ready.value?.flow && !props.blocked) emit('apply', ready.value.flow, id.value)
}
</script>

<template>
  <Dialog
    open
    @update:open="emit('close')"
  >
    <DialogContent class="max-h-[90dvh] overflow-auto">
      <DialogHeader>
        <DialogTitle>Change node ID</DialogTitle>
        <DialogDescription>
          Connections and expressions such as <code>$('{{ nodeId }}')</code> change with it. Undo restores the old ID.
        </DialogDescription>
      </DialogHeader>
      <form
        class="grid min-w-0 gap-3 text-sm"
        @submit.prevent="apply"
      >
        <div class="space-y-1">
          <label
            :for="fieldId"
            class="font-medium"
          >New ID</label>
          <Input
            :id="fieldId"
            v-model="id"
            class="font-mono"
            autocomplete="off"
            autocapitalize="off"
            spellcheck="false"
            :aria-invalid="touched && !!problem"
            :aria-describedby="`${fieldId}-help`"
            @update:model-value="touched = true"
          />
          <p
            :id="`${fieldId}-help`"
            :role="touched && problem ? 'alert' : undefined"
            :class="touched && problem ? 'text-destructive' : 'text-muted-foreground'"
          >
            {{ touched && problem ? problem : 'Start with a letter. Use letters, digits, _ and -.' }}
          </p>
        </div>
        <p
          v-if="error || blocked"
          role="alert"
          class="text-destructive wrap-anywhere"
        >
          {{ error || blocked }}
        </p>
        <div
          role="status"
          class="space-y-3 wrap-anywhere"
        >
          <p v-if="!problem && !ready && !error">
            Checking references…
          </p>
          <template v-if="ready">
            <p>{{ summary }}</p>
            <ul
              v-if="ready.updated.length"
              aria-label="Fields to update"
              class="max-h-40 list-disc overflow-auto ps-5 text-muted-foreground"
            >
              <li
                v-for="(item, index) in ready.updated"
                :key="index"
              >
                {{ label(item) }}
              </li>
            </ul>
            <section
              v-if="ready.check.length"
              class="rounded-md border border-warning/60 bg-warning/10 p-2"
            >
              <h3 class="font-medium">
                Check these yourself
              </h3>
              <p>They may use the old ID and will not change.</p>
              <ul class="max-h-40 list-disc overflow-auto ps-5">
                <li
                  v-for="(item, index) in ready.check"
                  :key="index"
                >
                  {{ label(item) }}
                </li>
              </ul>
            </section>
            <section v-if="ready.warnings.length">
              <h3 class="font-medium">
                When you publish
              </h3>
              <ul class="list-disc ps-5">
                <li
                  v-for="warning in ready.warnings"
                  :key="warning"
                >
                  {{ warning }}
                </li>
              </ul>
            </section>
          </template>
        </div>
        <div class="flex justify-end gap-2">
          <Button
            type="button"
            variant="outline"
            @click="emit('close')"
          >
            Cancel
          </Button>
          <Button
            type="submit"
            :disabled="!ready || !!blocked"
          >
            Change ID
          </Button>
        </div>
      </form>
    </DialogContent>
  </Dialog>
</template>
