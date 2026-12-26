<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { Play, StepForward } from '@lucide/vue'
import { computed, ref, useId, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { errorMessage, packageClient } from '@/api/client'
import DataTypeBadge from '@/components/DataTypeBadge.vue'
import EnvironmentSelect from '@/components/EnvironmentSelect.vue'
import JsonTextarea from '@/components/JsonTextarea.vue'
import PackageBindingsForm from '@/components/PackageBindingsForm.vue'
import SimpleSelect, { type Option } from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { packageEditQuery } from '@/composables/usePackageDraftNavigation'
import type { Flow } from '@/gen/wormation/v1/flow_pb'
import { PackageBindingsSchema, type ReviewPackageMemberTestResponse } from '@/gen/wormation/v1/flow_package_pb'

import { parseConfig } from './convert'
import { inputFieldTypes, readInputSchema } from './fields/subflowInputSchema'

const props = defineProps<{
  packageName: string
  flowId: string
  triggers: Option[]
  preferredTrigger?: string
  inputLoad?: { draft: Flow; nodeId: string; items: string; environment: string }
}>()
const emit = defineEmits<{
  close: []
  'input-loaded': [runId: string, trigger: string, items: string, environment: string]
}>()
const router = useRouter()
const route = useRoute()
const environmentId = useId()
const trigger = ref(props.preferredTrigger ?? (props.triggers.length === 1 ? props.triggers[0]?.value : undefined))
const refresh = ref(0)
const pending = ref(false)
const running = ref(false)
const reviewed = ref<ReviewPackageMemberTestResponse>()
const reviewError = ref('')
const runError = ref('')
const submitted = ref(false)
const items = ref(props.inputLoad?.items ?? '[{}]')
const environment = ref(props.inputLoad?.environment ?? 'default')
const bindings = ref(create(PackageBindingsSchema, { environment: 'default' }))
const preview = computed(() => reviewed.value?.preview)
const fields = computed(() => {
  const node = props.inputLoad?.draft.nodes.find((node) => node.id === trigger.value)
  const parsed = readInputSchema(node ? parseConfig(node.configJson).inputSchema : preview.value?.summary?.entries[0]?.inputSchemaJson)
  return 'fields' in parsed ? parsed.fields : []
})
const inputError = computed(() => {
  if (!submitted.value) return ''
  try {
    const parsed: unknown = JSON.parse(items.value)
    if (!Array.isArray(parsed) || !parsed.length || parsed.some((item: unknown) =>
      item === null || typeof item !== 'object' || Array.isArray(item))) {
      return 'Enter a JSON array with at least one object.'
    }
  } catch {
    return 'Enter valid JSON for the input items.'
  }
  return new TextEncoder().encode(items.value).length > 64 * 1024 ? 'Use up to 64 KiB of input JSON.' : ''
})

const target = computed(() => trigger.value
  ? { packageName: props.packageName, flowId: props.flowId, triggerNode: trigger.value }
  : undefined)

watch([target, refresh], async ([selection], _, invalidate) => {
  if (props.inputLoad) return
  const controller = new AbortController()
  invalidate(() => controller.abort())
  reviewed.value = undefined
  reviewError.value = ''
  runError.value = ''
  bindings.value = create(PackageBindingsSchema, { environment: 'default' })
  pending.value = !!selection
  if (!selection) return
  try {
    const result = await packageClient.reviewPackageMemberTest({ target: selection }, { signal: controller.signal })
    if (!controller.signal.aborted) {
      reviewed.value = result
      if (result.suggested) bindings.value = result.suggested
    }
  } catch (failure) {
    if (!controller.signal.aborted) reviewError.value = errorMessage(failure)
  } finally {
    if (!controller.signal.aborted) pending.value = false
  }
}, { immediate: true })

const ready = computed(() => props.inputLoad
  ? !!target.value && !!environment.value.trim()
  : !!preview.value && !preview.value.problems.length
    && bindings.value.credentials.length === preview.value.credentials.length && !!bindings.value.environment.trim())

async function runTest() {
  submitted.value = true
  runError.value = ''
  const selection = target.value
  if (!selection || !ready.value || running.value || inputError.value) return
  running.value = true
  try {
    if (props.inputLoad) {
      const { runId } = await packageClient.testPackageMemberNode({
        target: selection, draft: props.inputLoad.draft, nodeId: props.inputLoad.nodeId,
        input: { case: 'load', value: { itemsJson: items.value, environment: environment.value.trim() } },
      })
      emit('input-loaded', runId, selection.triggerNode, items.value, environment.value.trim())
      emit('close')
      return
    }
    if (!reviewed.value) return
    const { flowId, runId } = await packageClient.testPackageMember({
      target: selection, revision: reviewed.value.revision, bindings: bindings.value, itemsJson: items.value,
    })
    await router.push({
      name: 'flow', params: { id: flowId }, query: { run: runId, draftMember: props.flowId, ...packageEditQuery(route.query) },
    })
    emit('close')
  } catch (failure) {
    if (!props.inputLoad && ConnectError.from(failure).code === Code.FailedPrecondition) {
      reviewed.value = undefined
      reviewError.value = errorMessage(failure)
    } else {
      runError.value = errorMessage(failure)
    }
  } finally {
    running.value = false
  }
}
</script>

<template>
  <Dialog
    :open="true"
    @update:open="(open) => { if (!open && !running) emit('close') }"
  >
    <DialogContent class="max-h-[calc(100dvh-2rem)] overflow-y-auto sm:max-w-2xl">
      <DialogHeader>
        <DialogTitle>{{ inputLoad ? 'Load package node input' : 'Test package flow' }}</DialogTitle>
        <DialogDescription v-if="inputLoad">
          Run the upstream steps on the current canvas and stop before the selected node.
          The test uses the credentials configured on those steps.
        </DialogDescription>
        <DialogDescription v-else>
          Run the saved draft from a Sub-flow trigger and inspect the execution. No entry point or release is needed.
        </DialogDescription>
      </DialogHeader>
      <form
        class="space-y-4"
        @submit.prevent="runTest"
      >
        <div class="space-y-1 text-sm">
          <label for="package-test-trigger">Sub-flow trigger</label>
          <SimpleSelect
            id="package-test-trigger"
            v-model="trigger"
            :options="triggers"
            :disabled="running"
            placeholder="Select a trigger"
          />
        </div>
        <p
          v-if="pending"
          class="text-sm text-muted-foreground"
          role="status"
        >
          Checking the saved flow…
        </p>
        <div
          v-if="reviewError"
          class="space-y-2"
        >
          <p
            class="text-sm text-destructive"
            role="alert"
          >
            {{ reviewError }}
          </p>
          <Button
            type="button"
            size="sm"
            variant="outline"
            @click="refresh += 1"
          >
            Refresh test details
          </Button>
        </div>
        <template v-if="preview || inputLoad">
          <div
            v-if="fields.length"
            class="space-y-2"
          >
            <p class="text-sm font-medium">
              Trigger input fields
            </p>
            <ul class="flex flex-wrap gap-2 text-xs">
              <li
                v-for="field in fields"
                :key="field.name"
                class="flex flex-wrap items-center gap-1.5 rounded-md border px-2 py-1"
              >
                <code class="break-all">{{ field.name }}</code>
                <DataTypeBadge :type="field.type">
                  {{ inputFieldTypes[field.type] }}
                </DataTypeBadge>
                <span
                  v-if="field.required"
                  class="text-muted-foreground"
                >Required</span>
              </li>
            </ul>
          </div>
          <div class="space-y-1 text-sm">
            <label for="package-member-test-input">Test input items (JSON)</label>
            <JsonTextarea
              id="package-member-test-input"
              v-model="items"
              :aria-invalid="!!inputError"
            />
            <p class="text-xs text-muted-foreground">
              Enter an array of objects. Each object becomes one item on the trigger’s output.
            </p>
            <p
              v-if="inputError"
              class="text-xs text-destructive"
              role="alert"
            >
              {{ inputError }}
            </p>
          </div>
          <PackageBindingsForm
            v-if="preview"
            v-model="bindings"
            :sources="reviewed?.suggested"
            :preview="preview"
            bindings-only
          />
          <div
            v-else
            class="block space-y-1 text-sm sm:max-w-xs"
          >
            <label :for="environmentId">Test environment</label>
            <EnvironmentSelect
              :id="environmentId"
              v-model="environment"
              :disabled="running"
            />
          </div>
        </template>
        <p
          v-if="runError"
          class="text-sm text-destructive"
          role="alert"
        >
          {{ runError }}
        </p>
        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            :disabled="running"
            @click="emit('close')"
          >
            Cancel
          </Button>
          <Button
            type="submit"
            :disabled="!ready || running"
          >
            <component :is="inputLoad ? StepForward : Play" />
            {{ running ? 'Starting…' : inputLoad ? 'Load input' : 'Run test' }}
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
