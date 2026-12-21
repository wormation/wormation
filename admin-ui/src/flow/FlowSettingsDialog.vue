<script setup lang="ts">
import { clone } from '@bufbuild/protobuf'
import { Archive, ArrowLeft } from '@lucide/vue'
import { useMediaQuery } from '@vueuse/core'
import { computed, nextTick, onBeforeUnmount, onMounted, ref, useTemplateRef } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, flowClient, loadFlowIconChoices } from '@/api/client'
import EnvironmentSelect from '@/components/EnvironmentSelect.vue'
import FormFieldRow from '@/components/FormFieldRow.vue'
import IconPicker from '@/components/IconPicker.vue'
import RetentionPolicy from '@/components/RetentionPolicy.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import TimezoneSelect from '@/components/TimezoneSelect.vue'
import WorkflowVariables from '@/components/WorkflowVariables.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import { Tabs, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { useConfirm } from '@/composables/useConfirm'
import { type FlowFolder, type FlowSettings, FlowSettingsSchema } from '@/gen/wormation/v1/flow_pb'
import { notifyError } from '@/lib/errorNotifications'
import { dataPolicies } from './dataPolicy'
import FlowIcon from './FlowIcon.vue'
import { changedSections, joinTimeout, parseConcurrency, type Section, splitTimeout, timeoutUnits, validKeyPath } from './flowSettings'
import FolderPicker from './FolderPicker.vue'
import TagPicker from './TagPicker.vue'
import type { SaveOutcome } from './useDraftSync'

const props = defineProps<{
  flowId: string
  flowName: string
  settings: FlowSettings
  folders: readonly FlowFolder[]
  loadingFolders: boolean
  knownTags: readonly string[]
  timezone: { source: string; effective: string }
  tenantZone: string
  packageMember: boolean
  readonly: boolean
  /** The canvas has unsaved edits, which saving the draft includes. */
  canvasChanged: boolean
  archiving: boolean
  openLimits: boolean
  saveDraft: (settings: FlowSettings, progress: (message: string) => void) => Promise<SaveOutcome>
}>()
const icon = defineModel<string | undefined>('icon')
const folderId = defineModel<string>('folderId', { required: true })
const emit = defineEmits<{ close: []; keep: [settings: FlowSettings]; archive: [] }>()
const confirm = useConfirm()
const wide = useMediaQuery('(min-width: 40rem)')

const pending = ref(clone(FlowSettingsSchema, props.settings))
const pendingIcon = ref(icon.value)
const pendingFolder = ref(folderId.value)
const initialTimeout = splitTimeout(props.settings.timeoutMs)
const timeout = ref(initialTimeout.amount)
const timeoutUnit = ref(initialTimeout.unit)
const units = timeoutUnits.filter(({ value }) => value !== 'ms' || initialTimeout.unit === 'ms')
const concurrency = ref(props.settings.maxConcurrentRuns ? String(props.settings.maxConcurrentRuns) : '')

const section = ref<Section>(props.openLimits ? 'history' : 'general')
const subview = ref<'icon' | 'limits' | undefined>(props.openLimits ? 'limits' : undefined)
const sections = computed(() => [
  { value: 'general' as const, label: 'General' },
  { value: 'runs' as const, label: 'Runs' },
  { value: 'history' as const, label: 'History' },
])
const content = useTemplateRef<HTMLElement>('content')
const tagPicker = useTemplateRef('tagPicker')
const retention = useTemplateRef<InstanceType<typeof RetentionPolicy>>('retention')
// Limits can be read-only under a legacy tenant policy. Then only the summary is shown.
const limits = computed(() => subview.value === 'limits' && (!retention.value || retention.value.busy || retention.value.editable))
const view = computed(() => subview.value === 'limits' && !limits.value ? undefined : subview.value)

const errors = ref<Partial<Record<'timeout' | 'concurrency' | 'keyPath' | 'tags', string>>>({})
const busy = ref(false)
const progress = ref('')
// Keeping settings in the draft must not drop a folder or icon that still has to be saved.
const canKeep = computed(() => pendingFolder.value === folderId.value && pendingIcon.value === icon.value)
const problem = ref<{ message: string; keep: boolean }>()
const stored = ref<string[]>([])

const draft = computed(() => {
  const next = clone(FlowSettingsSchema, pending.value)
  // An invalid entry still counts as an edit; saving validates it first.
  next.timeoutMs = joinTimeout(timeout.value, timeoutUnit.value) ?? -1
  next.maxConcurrentRuns = parseConcurrency(concurrency.value) ?? -1
  next.tags.sort()
  next.admissionKeyPath = pending.value.admissionKeyPath.trim()
  return next
})
const edited = computed(() => {
  const result = changedSections(props.settings, draft.value)
  if (pendingIcon.value !== icon.value || pendingFolder.value !== folderId.value || tagPicker.value?.pending) result.add('general')
  return result
})
const changed = computed(() => edited.value.size > 0)
const dirty = computed(() => changed.value || !!retention.value?.dirty)

const errorFlows = ref<{ value: string; label: string }[]>([])
const errorFlowOptions = computed(() => {
  const selected = pending.value.errorFlowId
  const options = [{ value: 'none', label: 'None' }, ...errorFlows.value]
  if (selected && !options.some(({ value }) => value === selected)) options.push({ value: selected, label: 'Unavailable flow' })
  return options
})
const policyOptions = dataPolicies.map(({ choice, policy }) => ({ label: choice, value: String(policy) }))

let mounted = true
onBeforeUnmount(() => { mounted = false })
onMounted(async () => {
  if (props.readonly) return
  try {
    const { flows } = await flowClient.listFlows({})
    errorFlows.value = flows.filter((flow) => flow.hasErrorTrigger && flow.id !== props.flowId)
      .map((flow) => ({ value: flow.id, label: flow.name }))
  } catch (error) {
    if (mounted) notifyError('Could not load error flows', { error })
  }
})

function selectPolicy(value?: string) {
  const option = dataPolicies.find(({ policy }) => String(policy) === value)
  if (option) pending.value.dataPolicy = option.policy
}

async function focus(id: string) {
  await nextTick()
  content.value?.querySelector<HTMLElement>(`#${id}`)?.focus()
}

function askDiscard(what: string) {
  return confirm({ title: 'Discard changes?', message: what, confirmLabel: 'Discard' })
}

/** Returns to the section, keeping its pending edits. Only limit edits can be lost here. */
async function closeSubview() {
  const from = subview.value
  if (from === 'limits') {
    if (retention.value?.busy) return false
    if (retention.value?.reviewing) {
      retention.value.review(false)
      return false
    }
    if (retention.value?.dirty && !await askDiscard('Your edits to the history limits will be lost.')) return false
    retention.value?.discard()
  }
  subview.value = undefined
  if (from) await focus(from === 'limits' ? 'flow-edit-limits' : 'flow-change-icon')
  return true
}

async function showSection(next: unknown) {
  const target = sections.value.find(({ value }) => value === next)?.value
  if (!target || busy.value) return
  while (subview.value) {
    const reviewing = retention.value?.reviewing
    if (!await closeSubview() && !reviewing) return
  }
  // Keep a typed tag when its field is about to disappear.
  if (section.value === 'general' && target !== 'general' && !commitTag()) return
  section.value = target
}

async function openIcon() {
  subview.value = 'icon'
  await focus('flow-settings-back')
}

async function openLimitsView() {
  subview.value = 'limits'
  await nextTick()
  content.value?.querySelector<HTMLElement>('fieldset button, fieldset input')?.focus()
}

async function saveLimits() {
  if (await retention.value?.save()) {
    subview.value = undefined
    await focus('flow-edit-limits')
  }
}

function commitTag() {
  const reason = tagPicker.value?.commit()
  errors.value.tags = reason
  if (reason) void focus('flow-tags')
  return !reason
}

/** Checks every section. Otherwise opens the first affected one and focuses its field. */
async function validate() {
  errors.value = {
    timeout: draft.value.timeoutMs < 0 ? 'Enter up to 24 hours, or leave empty for no limit.' : undefined,
    concurrency: draft.value.maxConcurrentRuns < 0 ? 'Enter a whole number up to 10,000, or leave empty for no limit.' : undefined,
    keyPath: validKeyPath(pending.value.admissionKeyPath) ? undefined : 'Use a dotted path such as body.customer_id with up to 16 parts.',
  }
  if (!commitTag()) {
    subview.value = undefined
    await focus('flow-tags')
    return false
  }
  const target = errors.value.timeout ? 'flow-timeout' : errors.value.concurrency ? 'flow-concurrency'
    : errors.value.keyPath ? 'flow-admission-key' : undefined
  if (!target) return true
  subview.value = undefined
  section.value = 'runs'
  await focus(target)
  return false
}

async function save() {
  if (busy.value || props.archiving || props.readonly || !changed.value) return
  problem.value = undefined
  if (!await validate()) return
  busy.value = true
  let failure = 'Could not move the flow'
  try {
    // Folder and icon are stored outside the draft. A retry skips what already succeeded.
    if (pendingFolder.value !== folderId.value) {
      await flowClient.moveFlow({ id: props.flowId, folderId: pendingFolder.value })
      folderId.value = pendingFolder.value
      stored.value.push('Folder')
    }
    failure = 'Could not update the flow icon'
    if (!props.packageMember && pendingIcon.value !== icon.value) {
      await flowClient.updateFlowIcon({
        id: props.flowId,
        change: pendingIcon.value === undefined ? { case: 'clearIcon', value: true } : { case: 'setIcon', value: pendingIcon.value },
      })
      icon.value = pendingIcon.value
      stored.value.push('Icon')
    }
    failure = 'Could not save the settings'
    if (!mounted) return
    const outcome = await props.saveDraft(draft.value, (message) => { progress.value = message })
    if (!mounted) return
    if (outcome.status === 'saved') {
      toast.success('Flow settings saved')
      emit('close')
    } else problem.value = { message: `${failure}: ${outcome.message}`, keep: true }
  } catch (error) {
    if (mounted) problem.value = { message: `${failure}: ${errorMessage(error)}`, keep: false }
  } finally {
    busy.value = false
    progress.value = ''
  }
}

/** Hands the settings to the canvas as unsaved edits. */
async function keep() {
  if (busy.value || await validate()) emit('keep', draft.value)
}

/** Ctrl/⌘+S continues with the action the footer shows. */
function shortcut() {
  if (limits.value && retention.value?.dirty) retention.value.review(true)
  else void save()
}

async function requestClose() {
  if (busy.value || retention.value?.busy) return
  if (!dirty.value || await askDiscard('Your changes to the flow settings will be lost.')) emit('close')
}

function escape(event: KeyboardEvent) {
  if (busy.value) event.preventDefault()
  else if (view.value && !props.readonly) {
    event.preventDefault()
    void closeSubview()
  }
}

defineExpose({ dirty, busy, shortcut })
</script>

<template>
  <Dialog
    :open="true"
    @update:open="(open) => { if (!open) requestClose() }"
  >
    <DialogContent
      class="flex max-h-[calc(100dvh-2rem)] flex-col sm:max-w-3xl [@media(max-height:30rem)]:gap-2 [@media(max-height:30rem)]:p-4 max-sm:p-4"
      :class="{ 'sm:h-[35rem]': !readonly }"
      data-flow-settings
      @escape-key-down="escape"
    >
      <DialogHeader class="shrink-0">
        <DialogTitle>Flow settings</DialogTitle>
        <DialogDescription class="sr-only">
          {{ readonly ? 'View the time zone and current history limits.' : 'Organize the flow and configure how it runs.' }}
        </DialogDescription>
      </DialogHeader>
      <template v-if="readonly">
        <div class="-m-1 min-h-0 space-y-4 overflow-y-auto p-1 text-sm">
          <p>{{ timezone.source }}: {{ timezone.effective }}</p>
          <template v-if="!packageMember">
            <h3 class="font-medium">
              History limits
            </h3>
            <RetentionPolicy
              :flow-id="flowId"
              layout="summary"
              readonly
            />
            <WorkflowVariables
              :flow-id="flowId"
              :flow-name="flowName"
              readonly
            />
          </template>
        </div>
        <div class="flex shrink-0 justify-end">
          <Button
            variant="outline"
            @click="emit('close')"
          >
            Close
          </Button>
        </div>
      </template>
      <template v-else>
        <div class="flex min-h-0 flex-1 flex-col gap-4 sm:flex-row sm:gap-6 [@media(max-height:30rem)]:gap-2">
          <Tabs
            v-if="wide"
            :model-value="section"
            orientation="vertical"
            class="w-36 shrink-0"
            @update:model-value="showSection"
          >
            <TabsList
              aria-label="Settings sections"
              class="h-auto w-full flex-col items-stretch"
            >
              <TabsTrigger
                v-for="item in sections"
                :id="`flow-settings-tab-${item.value}`"
                :key="item.value"
                :value="item.value"
                :disabled="busy"
                aria-controls="flow-settings-panel"
                class="h-9 flex-none justify-between"
              >
                {{ item.label }}
                <span
                  v-if="edited.has(item.value)"
                  class="size-2 rounded-full bg-primary"
                  title="Unsaved changes"
                ><span class="sr-only">(edited)</span></span>
              </TabsTrigger>
            </TabsList>
          </Tabs>
          <SimpleSelect
            v-else
            :model-value="section"
            :options="sections.map(item => edited.has(item.value) ? { ...item, label: `${item.label} (edited)` } : item)"
            :disabled="busy"
            size="default"
            aria-label="Settings section"
            class="shrink-0"
            @update:model-value="showSection"
          />
          <div
            id="flow-settings-panel"
            ref="content"
            :role="wide ? 'tabpanel' : 'group'"
            :aria-labelledby="wide ? `flow-settings-tab-${section}` : undefined"
            :aria-label="wide ? undefined : sections.find(item => item.value === section)?.label"
            class="-m-1 min-h-0 min-w-0 flex-1 overflow-y-auto p-1"
            data-settings-body
          >
            <div
              v-if="view"
              class="mb-3 flex items-center gap-2"
            >
              <Button
                v-if="view === 'icon'"
                id="flow-settings-back"
                type="button"
                variant="ghost"
                size="sm"
                :disabled="busy"
                @click="closeSubview"
              >
                <ArrowLeft /> Back
              </Button>
              <h3 class="text-sm font-medium">
                {{ view === 'icon' ? 'Change icon' : 'History limits' }}
              </h3>
            </div>
            <IconPicker
              v-if="view === 'icon'"
              v-model="pendingIcon"
              label="Flow icon"
              search-label="Search flow icons"
              default-label="Default flow icon"
              fallback="workflow"
              :load-choices="loadFlowIconChoices"
              :disabled="busy"
            />
            <!-- Hidden, not removed, so a typed tag survives the icon subview. -->
            <fieldset
              v-if="section === 'general'"
              v-show="!view"
              :disabled="busy"
              class="grid content-start gap-4 md:grid-cols-2"
            >
              <template v-if="!packageMember">
                <FormFieldRow
                  v-slot="{ control }"
                  input-id="flow-change-icon"
                  label="Icon"
                >
                  <Button
                    id="flow-change-icon"
                    v-bind="control"
                    type="button"
                    variant="outline"
                    class="justify-start"
                    aria-label="Change icon"
                    @click="openIcon"
                  >
                    <FlowIcon :icon="pendingIcon" /> Change icon
                  </Button>
                </FormFieldRow>
                <FormFieldRow
                  v-slot="{ control }"
                  input-id="flow-folder"
                  label="Folder"
                >
                  <FolderPicker
                    id="flow-folder"
                    v-model="pendingFolder"
                    v-bind="control"
                    size="default"
                    :folders="folders"
                    :disabled="loadingFolders || busy"
                  />
                </FormFieldRow>
              </template>
              <FormFieldRow
                input-id="flow-tags"
                label="Tags"
                class="md:col-span-2 [&_[data-tag-list]]:max-h-20 [&_[data-tag-list]]:overflow-y-auto"
                :error="errors.tags"
              >
                <TagPicker
                  ref="tagPicker"
                  v-model="pending.tags"
                  input-id="flow-tags"
                  :suggestions="knownTags"
                  :disabled="busy"
                />
              </FormFieldRow>
              <FormFieldRow
                v-slot="{ control }"
                input-id="flow-timezone"
                label="Time zone"
                description="Default for schedules and dates."
                class="md:col-span-2"
              >
                <TimezoneSelect
                  id="flow-timezone"
                  v-bind="control"
                  :model-value="pending.timezone ?? 'UTC'"
                  label="Flow time zone"
                  :inherit="{ value: 'tenant', zone: tenantZone }"
                  :disabled="busy"
                  @update:model-value="pending.timezone = $event"
                />
              </FormFieldRow>
              <div
                v-if="!packageMember"
                class="border-t pt-4 md:col-span-2"
              >
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  :disabled="busy || archiving"
                  @click="emit('archive')"
                >
                  <Archive /> Archive flow
                </Button>
              </div>
            </fieldset>
            <fieldset
              v-else-if="section === 'runs'"
              :disabled="busy"
              class="grid content-start gap-4 md:grid-cols-2"
            >
              <template v-if="!packageMember">
                <FormFieldRow
                  v-slot="{ control }"
                  input-id="flow-environment"
                  label="Environment"
                  description="Provides $vars for each run."
                >
                  <EnvironmentSelect
                    id="flow-environment"
                    v-model="pending.environment"
                    v-bind="control"
                    :disabled="busy"
                    empty-is-default
                  />
                </FormFieldRow>
                <div class="flex flex-col items-start gap-1">
                  <p class="text-sm font-medium">
                    Variables
                  </p>
                  <WorkflowVariables
                    :flow-id="flowId"
                    :flow-name="flowName"
                  />
                  <p class="text-xs text-muted-foreground">
                    Changes to variables save immediately.
                  </p>
                </div>
              </template>
              <FormFieldRow
                v-slot="{ control }"
                input-id="flow-timeout"
                label="Run timeout"
                :error="errors.timeout"
              >
                <div class="flex gap-2">
                  <Input
                    id="flow-timeout"
                    v-model="timeout"
                    v-bind="control"
                    inputmode="decimal"
                    autocomplete="off"
                    placeholder="No limit"
                    @update:model-value="errors.timeout = undefined"
                  />
                  <SimpleSelect
                    v-model="timeoutUnit"
                    :options="units"
                    :disabled="busy"
                    size="default"
                    aria-label="Run timeout unit"
                    @update:model-value="errors.timeout = undefined"
                  />
                </div>
              </FormFieldRow>
              <FormFieldRow
                v-slot="{ control }"
                input-id="flow-concurrency"
                label="Max concurrent runs"
                description="Extra runs wait in the queue."
                :error="errors.concurrency"
              >
                <Input
                  id="flow-concurrency"
                  v-model="concurrency"
                  v-bind="control"
                  inputmode="numeric"
                  autocomplete="off"
                  placeholder="No limit"
                  @update:model-value="errors.concurrency = undefined"
                />
              </FormFieldRow>
              <FormFieldRow
                v-if="!packageMember"
                v-slot="{ control }"
                input-id="flow-admission-key"
                label="Run in order by"
                description="Triggered runs with the same input value run one at a time."
                :error="errors.keyPath"
              >
                <Input
                  id="flow-admission-key"
                  v-model="pending.admissionKeyPath"
                  v-bind="control"
                  maxlength="256"
                  autocomplete="off"
                  placeholder="body.customer_id"
                  @update:model-value="errors.keyPath = undefined"
                />
              </FormFieldRow>
              <FormFieldRow
                v-if="!packageMember || pending.errorFlowId || settings.errorFlowId"
                v-slot="{ control }"
                input-id="flow-error-target"
                label="Error flow"
              >
                <SimpleSelect
                  id="flow-error-target"
                  v-bind="control"
                  size="default"
                  :model-value="pending.errorFlowId || 'none'"
                  :options="errorFlowOptions"
                  :disabled="busy"
                  @update:model-value="pending.errorFlowId = $event === 'none' ? '' : ($event ?? '')"
                />
              </FormFieldRow>
              <FormFieldRow
                v-slot="{ control }"
                input-id="flow-parallel-nodes"
                label="Run nodes in parallel"
                description="Up to two independent nodes at once."
                inline
              >
                <Switch
                  id="flow-parallel-nodes"
                  v-model="pending.parallelNodes"
                  v-bind="control"
                  :disabled="busy"
                />
              </FormFieldRow>
            </fieldset>
            <template v-else>
              <fieldset
                v-if="!limits"
                :disabled="busy"
                class="mb-5"
              >
                <FormFieldRow
                  v-slot="{ control }"
                  input-id="flow-data-policy"
                  label="Keep node data for"
                  description="Runs started in the editor always keep their data."
                >
                  <SimpleSelect
                    id="flow-data-policy"
                    v-bind="control"
                    size="default"
                    :model-value="String(pending.dataPolicy)"
                    :options="policyOptions"
                    :disabled="busy"
                    @update:model-value="selectPolicy"
                  />
                </FormFieldRow>
              </fieldset>
              <template v-if="!packageMember">
                <div
                  v-if="!limits"
                  class="mb-2 flex items-center justify-between gap-2"
                >
                  <h3 class="text-sm font-medium">
                    History limits
                  </h3>
                  <Button
                    v-if="retention?.editable"
                    id="flow-edit-limits"
                    type="button"
                    variant="outline"
                    size="sm"
                    :disabled="busy"
                    @click="openLimitsView"
                  >
                    Edit limits
                  </Button>
                </div>
                <RetentionPolicy
                  ref="retention"
                  :flow-id="flowId"
                  :layout="limits ? 'limits' : 'summary'"
                />
              </template>
            </template>
          </div>
        </div>
        <div
          v-if="problem"
          role="alert"
          class="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1 text-sm"
        >
          <span class="min-w-0 flex-1 wrap-anywhere text-destructive">
            <template v-if="stored.length">{{ stored.join(' and ') }} saved. </template>{{ problem.message }}
          </span>
          <Button
            v-if="problem.keep && canKeep"
            type="button"
            size="sm"
            variant="outline"
            title="Close and keep these settings as unsaved changes on the canvas"
            @click="keep"
          >
            Keep in draft
          </Button>
        </div>
        <div class="flex shrink-0 flex-wrap items-center justify-end gap-2">
          <p
            role="status"
            class="min-w-0 flex-1 text-xs text-muted-foreground"
          >
            <template v-if="busy">
              {{ progress || 'Saving…' }}
            </template>
            <template v-else-if="limits && retention?.dirty">
              Unsaved limits
            </template>
            <template v-else-if="changed">
              Unsaved changes<template v-if="canvasChanged">
                . Also saves your canvas changes.
              </template>
            </template>
          </p>
          <template v-if="limits">
            <Button
              type="button"
              variant="outline"
              :disabled="retention?.busy"
              @click="closeSubview"
            >
              Back
            </Button>
            <Button
              v-if="retention?.reviewing"
              type="button"
              variant="destructive"
              @click="saveLimits"
            >
              Save limits
            </Button>
            <Button
              v-else
              type="button"
              :disabled="!retention?.dirty || retention.busy"
              @click="retention?.review(true)"
            >
              Review changes
            </Button>
          </template>
          <template v-else>
            <Button
              v-if="busy && progress"
              type="button"
              variant="outline"
              @click="keep"
            >
              Keep in draft
            </Button>
            <Button
              type="button"
              variant="outline"
              :disabled="busy || archiving"
              @click="emit('close')"
            >
              Cancel
            </Button>
            <Button
              type="button"
              aria-keyshortcuts="Control+S Meta+S"
              :disabled="busy || archiving || !changed"
              @click="save"
            >
              Save settings
            </Button>
          </template>
        </div>
      </template>
    </DialogContent>
  </Dialog>
</template>
