<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { errorMessage, versionClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Input } from '@/components/ui/input'
import type { RetentionPolicy } from '@/gen/wormation/v1/version_pb'

// `layout` is for Flow settings, which owns the actions: a summary, or the limits to edit.
const props = defineProps<{ flowId?: string; readonly?: boolean; compact?: boolean; layout?: 'summary' | 'limits' }>()
const reviewing = ref(false)
const policy = ref<RetentionPolicy>()
const pending = ref<Record<string, string>>({})
const offset = ref(0)
const busy = ref(false)
const error = ref('')
const saved = ref(false)
const fields = [
  { key: 'successDays', label: 'Successful snapshots', unit: 'days' },
  { key: 'successCount', label: 'Successful snapshots', unit: 'per flow' },
  { key: 'failureDays', label: 'Failed and cancelled', unit: 'days' },
  { key: 'failureCount', label: 'Failed and cancelled', unit: 'per flow' },
  { key: 'revisions', label: 'Saved revisions', unit: 'per flow', special: 'unlimited', suggestion: '20' },
  { key: 'flowMB', label: 'Snapshot storage per flow', unit: 'MB', special: 'off', suggestion: '100' },
  { key: 'tenantGB', label: 'Tenant snapshot storage', unit: 'GB', special: 'off', suggestion: '20' },
]
const shown = computed(() => fields.filter(field => !props.flowId || field.key !== 'tenantGB'))
const editable = computed(() => !props.readonly && !(props.flowId && policy.value?.legacy))
const changes = computed(() => Object.fromEntries(shown.value.flatMap(({ key }) => {
  const value = pending.value[key] ?? 'inherit'
  return value === (policy.value?.overrides[key] ?? 'inherit') ? [] : [[key, value]]
})))
const dirty = computed(() => Object.keys(changes.value).length > 0)
function size(bytes: bigint) {
  return `${(Number(bytes) / 1e6).toLocaleString(undefined, { maximumFractionDigits: 2 })} MB`
}
function setPolicy(value?: RetentionPolicy) {
  if (!value) throw new Error('Retention settings unavailable.')
  policy.value = value
  pending.value = { ...value.overrides }
}
async function load(page = 0) {
  const flowId = props.flowId
  busy.value = true
  error.value = ''
  saved.value = false
  try {
    const result = await versionClient.getRetention({ flowId, offset: page })
    if (flowId !== props.flowId) return
    setPolicy(result.policy)
    offset.value = page
  } catch (cause) {
    if (flowId === props.flowId) error.value = errorMessage(cause)
  } finally {
    if (flowId === props.flowId) busy.value = false
  }
}
watch(() => props.flowId, () => {
  reviewing.value = false
  policy.value = undefined
  void load()
}, { immediate: true })

type Field = (typeof fields)[number]
const outcomes = [
  { label: 'Successful runs', keys: ['successDays', 'successCount'] },
  { label: 'Failed or cancelled runs', keys: ['failureDays', 'failureCount'] },
  { label: 'Saved revisions', keys: ['revisions'] },
  { label: 'Snapshot storage', keys: ['flowMB'] },
].map(({ label, keys }) => ({ label, fields: keys.flatMap(key => fields.filter(field => field.key === key)) }))
const units: Record<string, string> = { 'per flow': 'runs' }
function unit(field: Field) {
  return field.key === 'revisions' ? 'revisions' : units[field.unit] ?? field.unit
}
function amount(field: Field, value = '') {
  return value === field.special ? 'No limit' : `${value} ${unit(field)}`
}
function mode(field: Field) {
  const value = pending.value[field.key]
  return value === undefined ? 'inherit' : value === field.special ? 'special' : 'custom'
}
function modes(field: Field) {
  return [
    { value: 'inherit', label: `Default (${amount(field, policy.value?.defaults[field.key])})` },
    { value: 'custom', label: 'Custom' },
    ...(field.special ? [{ value: 'special', label: 'No limit' }] : []),
  ]
}
function setMode(field: Field, next?: string) {
  if (next === 'inherit') delete pending.value[field.key]
  else if (next === 'special') pending.value[field.key] = field.special ?? ''
  else {
    const inherited = policy.value?.defaults[field.key]
    pending.value[field.key] = field.suggestion && (!inherited || inherited === field.special) ? field.suggestion : inherited ?? ''
  }
}
function review(open: boolean) {
  reviewing.value = open && editable.value && dirty.value && !busy.value
}
function discard() {
  reviewing.value = false
  pending.value = { ...policy.value?.overrides }
}

/** Returns whether the reviewed limits were stored. */
async function save() {
  const current = policy.value
  const flowId = props.flowId
  if (!current || !editable.value || busy.value) return false
  const adopt = current.legacy
  if (!reviewing.value) return false
  reviewing.value = false
  busy.value = true
  error.value = ''
  saved.value = false
  try {
    const result = await versionClient.updateRetention({ flowId, changes: changes.value, revision: current.revision, adopt })
    if (flowId !== props.flowId) return false
    setPolicy(result.policy)
    offset.value = 0
    saved.value = true
    return true
  } catch (cause) {
    if (flowId === props.flowId) error.value = errorMessage(cause)
    return false
  } finally {
    if (flowId === props.flowId) busy.value = false
  }
}

defineExpose({ dirty, reviewing, busy, editable: computed(() => !!policy.value && editable.value), review, discard, save })
</script>

<template>
  <section
    class="space-y-4 text-sm"
    :class="{ 'p-5': !flowId && !compact }"
  >
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
      <Button
        variant="link"
        @click="load()"
      >
        Reload settings
      </Button>
    </p>
    <p v-if="!policy && busy">
      Loading retention…
    </p>
    <template v-if="policy && layout">
      <p v-if="policy.legacy">
        Current policy: {{ policy.legacyDays }} days or {{ policy.legacyCount }} snapshots per flow across all outcomes. Unlimited revisions.
        A tenant administrator can switch to separate limits.
      </p>
      <dl
        v-else-if="layout === 'summary'"
        class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1"
      >
        <template
          v-for="row in outcomes"
          :key="row.label"
        >
          <dt class="text-muted-foreground">
            {{ row.label }}
          </dt>
          <dd>{{ row.fields.map(field => amount(field, policy?.effective[field.key])).join(' or ') }}</dd>
        </template>
      </dl>
      <div
        v-else-if="reviewing"
        role="group"
        aria-label="Confirm history limits"
        class="space-y-3 rounded-md border border-destructive/40 p-3"
      >
        <strong>Change history limits for “{{ policy.name }}”?</strong>
        <ul class="list-inside list-disc">
          <template
            v-for="row in outcomes"
            :key="row.label"
          >
            <li
              v-for="field in row.fields.filter(({ key }) => key in changes)"
              :key="field.key"
            >
              {{ row.label }}: {{ amount(field, policy.effective[field.key]) }} → {{ amount(field, pending[field.key] ?? policy.defaults[field.key]) }}{{ pending[field.key] === undefined ? ' (tenant default)' : '' }}
            </li>
          </template>
        </ul>
        <p>Shorter limits permanently delete older snapshots or restore points during cleanup. Increasing limits later cannot recover them. Execution statistics remain.</p>
      </div>
      <fieldset
        v-else
        :disabled="busy || !editable"
        class="space-y-3"
      >
        <legend class="mb-2 text-muted-foreground">
          The first limit reached removes the oldest history.
        </legend>
        <div
          v-for="row in outcomes"
          :key="row.label"
          role="group"
          :aria-label="row.label"
          class="grid items-center gap-x-3 gap-y-1 sm:grid-cols-2 md:grid-cols-[9rem_1fr_1fr]"
        >
          <p class="font-medium sm:max-md:col-span-2">
            {{ row.label }}
          </p>
          <div
            v-for="field in row.fields"
            :key="field.key"
            class="flex min-w-0 items-center gap-1"
          >
            <SimpleSelect
              :model-value="mode(field)"
              :options="modes(field)"
              :disabled="busy || !editable"
              :aria-label="`${row.label}: ${unit(field)}`"
              @update:model-value="setMode(field, $event)"
            >
              <template #selected="{ option }">
                <span class="truncate">{{ option.value === 'custom' ? unit(field).replace(/^./, c => c.toUpperCase()) : option.label }}</span>
              </template>
            </SimpleSelect>
            <Input
              v-if="mode(field) === 'custom'"
              v-model="pending[field.key]"
              class="h-8 w-20 shrink-0"
              inputmode="numeric"
              :aria-label="`${row.label}: number of ${unit(field)}`"
            />
          </div>
        </div>
      </fieldset>
      <p
        v-if="!reviewing"
        class="text-xs text-muted-foreground"
      >
        Estimated size: {{ size(policy.bytes) }} · {{ policy.measured }} of {{ policy.snapshots }} snapshots measured.
        <span v-if="policy.measured < policy.snapshots">Storage cleanup waits for accounting to finish.</span>
      </p>
      <p
        v-if="saved && !dirty"
        role="status"
      >
        History limits saved.
      </p>
    </template>
    <template v-else-if="policy">
      <template v-if="!compact">
        <h1 class="text-2xl font-semibold">
          Retention for {{ policy.name }}
        </h1>
        <p class="max-w-prose text-muted-foreground">
          The first limit reached expires execution details. Storage pressure can shorten either outcome’s history.
          Statistics remain for the life of the flow. The current published version stays available even outside the revision limit.
        </p>
      </template>
      <p v-if="policy.legacy">
        Current policy: {{ policy.legacyDays }} days or {{ policy.legacyCount }} snapshots per flow across all outcomes. Unlimited revisions.
        <span v-if="!flowId">Review the proposed limits below before switching.</span>
      </p>
      <p
        v-else-if="compact"
        class="text-muted-foreground"
      >
        Success: {{ policy.effective.successDays }} days / {{ policy.effective.successCount }} snapshots.
        Failed or cancelled: {{ policy.effective.failureDays }} days / {{ policy.effective.failureCount }} snapshots.
        Revisions: {{ policy.effective.revisions }}. Flow budget: {{ policy.effective.flowMB === 'off' ? 'off' : `${policy.effective.flowMB} MB` }}.
      </p>
      <template v-if="!compact">
        <fieldset
          :disabled="busy || reviewing"
          class="divide-y"
        >
          <div
            v-for="field in shown"
            :key="field.key"
            class="flex flex-wrap items-center justify-between gap-2 py-3"
          >
            <div>
              <div class="font-medium">
                {{ field.label }} ({{ field.unit }})
              </div>
              <small class="text-muted-foreground">
                Built-in default: {{ policy.defaults[field.key] }}
                <template v-if="!policy.legacy"> · Current: {{ policy.effective[field.key] }} ({{ policy.overrides[field.key] ? 'override' : 'inherited' }})</template>
              </small>
            </div>
            <div
              v-if="editable"
              class="flex flex-wrap items-center gap-2"
            >
              <Button
                size="sm"
                variant="outline"
                @click="pending[field.key] === undefined ? pending[field.key] = policy.defaults[field.key] : delete pending[field.key]"
              >
                {{ pending[field.key] === undefined ? 'Override' : 'Use built-in default' }}
              </Button>
              <template v-if="pending[field.key] !== undefined">
                <Button
                  v-if="field.special"
                  size="sm"
                  variant="secondary"
                  @click="pending[field.key] = pending[field.key] === field.special ? field.suggestion ?? '' : field.special"
                >
                  {{ pending[field.key] === field.special ? 'Set limit' : field.special }}
                </Button>
                <span v-if="pending[field.key] === field.special">{{ field.special }}</span>
                <Input
                  v-else
                  v-model="pending[field.key]"
                  class="w-28"
                  inputmode="numeric"
                  :aria-label="`${field.label} (${field.unit})`"
                />
              </template>
            </div>
          </div>
        </fieldset>
        <Button
          v-if="editable && !reviewing"
          :disabled="busy || (!dirty && !policy.legacy)"
          @click="reviewing = true"
        >
          {{ policy.legacy ? dirty ? 'Adopt edited limits' : 'Adopt recommended limits' : 'Save retention' }}
        </Button>
        <div
          v-if="reviewing"
          role="group"
          aria-label="Confirm retention"
          class="space-y-3 rounded-md border border-destructive/40 p-3"
        >
          <strong>Change retention for tenant “{{ policy.name }}”?</strong>
          <p>
            Only inherited fields change. The tenant storage limit applies to all flows.
          </p>
          <p>Shorter limits permanently delete older snapshots or restore points during cleanup. Increasing limits later cannot recover them. Execution statistics remain.</p>
          <Button
            variant="outline"
            @click="reviewing = false"
          >
            Cancel
          </Button>
          <Button
            variant="destructive"
            class="ms-2"
            @click="save"
          >
            {{ policy.legacy ? 'Adopt limits' : 'Save retention' }}
          </Button>
        </div>
        <span
          v-if="saved && !dirty"
          role="status"
          class="ms-2"
        >Retention saved.</span>
        <h2 class="font-semibold">
          Estimated snapshot size
        </h2>
        <p>
          {{ size(policy.bytes) }}
          <template v-if="policy.effective.tenantGB && policy.effective.tenantGB !== 'off'">
            of {{ policy.effective.tenantGB }} GB
          </template>
          · {{ policy.measured }} of {{ policy.snapshots }} snapshots measured.
          <span v-if="policy.measured < policy.snapshots">Storage cleanup waits for accounting to finish.</span>
        </p>
        <div class="divide-y">
          <div
            v-for="row in policy.usage"
            :key="row.flowId"
            class="flex flex-wrap justify-between gap-2 py-2"
          >
            <RouterLink
              class="underline"
              :to="{ name: 'flow', params: { id: row.flowId }, query: { retention: '1' } }"
            >{{ row.name }}</RouterLink>
            <span class="tabular-nums">{{ row.snapshots }} snapshots · {{ size(row.bytes) }} · {{ row.flowMb === 'off' ? 'No flow budget' : `${row.flowMb} MB budget` }}</span>
          </div>
          <div
            v-if="offset || policy.more"
            class="flex gap-2 pt-2"
          >
            <Button
              :disabled="busy || dirty || !offset"
              variant="outline"
              @click="load(offset - 20)"
            >
              Previous
            </Button>
            <Button
              :disabled="busy || dirty || !policy.more"
              variant="outline"
              @click="load(offset + 20)"
            >
              Next
            </Button>
          </div>
        </div>
      </template>
    </template>
  </section>
</template>
