<script setup lang="ts">
import { create } from '@bufbuild/protobuf'

import SimpleSelect from '@/components/SimpleSelect.vue'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Switch } from '@/components/ui/switch'
import { Backoff, type NodeSettings, NodeSettingsSchema, OnError, type RetrySettings, RetrySettingsSchema } from '@/gen/wormation/v1/flow_pb'

const props = defineProps<{ settings?: NodeSettings; canEmitEmptySuccess: boolean; filtersRows?: boolean; readonly?: boolean }>()
const emit = defineEmits<{ update: [settings: NodeSettings] }>()
const onError = [
  { value: String(OnError.STOP), label: 'Stop the run', mode: OnError.STOP },
  { value: String(OnError.CONTINUE), label: 'Continue on the main output', mode: OnError.CONTINUE },
  { value: String(OnError.ERROR_OUTPUT), label: 'Send failures to the error output', mode: OnError.ERROR_OUTPUT },
]
const backoffs = [
  { value: String(Backoff.FIXED), label: 'Fixed', mode: Backoff.FIXED },
  { value: String(Backoff.EXPONENTIAL), label: 'Exponential', mode: Backoff.EXPONENTIAL },
]
const retryFields = [
  { key: 'maxAttempts', label: 'Maximum attempts', min: 1, max: 10 },
  { key: 'delayMs', label: 'Initial delay (ms)', min: 0, max: 86_400_000 },
  { key: 'maxDelayMs', label: 'Maximum delay (ms)', min: 0, max: 86_400_000 },
] as const

function update(changes: Partial<NodeSettings>) {
  emit('update', { ...(props.settings ?? create(NodeSettingsSchema)), ...changes })
}

function changeRetry(enabled: boolean) {
  update({ retry: enabled ? create(RetrySettingsSchema, { maxAttempts: 3, delayMs: 1000, maxDelayMs: 60_000, backoff: Backoff.FIXED }) : undefined })
}

function updateRetry(changes: Partial<RetrySettings>) {
  update({ retry: { ...(props.settings?.retry ?? create(RetrySettingsSchema)), ...changes } })
}

function chooseError(value: string | undefined) {
  const selected = onError.find((option) => option.value === value)
  if (selected) update({ onError: selected.mode })
}

function chooseBackoff(value: string | undefined) {
  const selected = backoffs.find((option) => option.value === value)
  if (selected) updateRetry({ backoff: selected.mode })
}
</script>

<template>
  <fieldset
    class="space-y-4"
    :disabled="readonly"
  >
    <div class="space-y-1">
      <Label for="node-on-error">On error</Label>
      <SimpleSelect
        id="node-on-error"
        :model-value="String(settings?.onError || OnError.STOP)"
        :options="onError"
        :disabled="readonly"
        @update:model-value="chooseError"
      />
      <p
        v-if="filtersRows && settings?.onError === OnError.CONTINUE"
        role="alert"
        class="text-xs text-destructive"
      >
        If the check fails, all items pass the filter.
      </p>
    </div>
    <div
      v-if="canEmitEmptySuccess"
      class="space-y-1"
    >
      <div class="flex items-center gap-2">
        <Switch
          id="node-empty-success"
          :model-value="!!settings?.emitEmptySuccess"
          :disabled="readonly"
          aria-describedby="node-empty-success-description"
          @update:model-value="update({ emitEmptySuccess: $event })"
        />
        <Label for="node-empty-success">Emit an item on empty success</Label>
      </div>
      <p
        id="node-empty-success-description"
        class="text-xs text-muted-foreground"
      >
        Send one empty object to the main output when the node succeeds without producing any items.
      </p>
    </div>
    <div class="space-y-1">
      <Label for="node-timeout">Timeout (ms)</Label>
      <Input
        id="node-timeout"
        type="number"
        min="0"
        max="86400000"
        placeholder="No limit"
        :model-value="settings?.timeoutMs || ''"
        @update:model-value="update({ timeoutMs: Number($event) })"
      />
    </div>
    <div class="flex items-center gap-2">
      <Switch
        id="node-retry"
        :model-value="!!settings?.retry"
        :disabled="readonly"
        @update:model-value="changeRetry"
      />
      <Label for="node-retry">Retry on failure</Label>
    </div>
    <template v-if="settings?.retry">
      <div class="space-y-1">
        <Label for="node-backoff">Backoff</Label>
        <SimpleSelect
          id="node-backoff"
          :model-value="String(settings.retry.backoff || Backoff.FIXED)"
          :options="backoffs"
          :disabled="readonly"
          @update:model-value="chooseBackoff"
        />
      </div>
      <div
        v-for="field in retryFields"
        :key="field.key"
        class="space-y-1"
      >
        <Label :for="`node-retry-${field.key}`">{{ field.label }}</Label>
        <Input
          :id="`node-retry-${field.key}`"
          :model-value="settings.retry[field.key]"
          type="number"
          :min="field.min"
          :max="field.max"
          @update:model-value="updateRetry({ [field.key]: Number($event) })"
        />
      </div>
    </template>
  </fieldset>
</template>
