<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { useConfirm } from '@/composables/useConfirm'
import type { Config, Field } from '../schema'
import { useEditorTimezone } from '../timezone'
import FieldInput from './FieldInput.vue'
import { cron, days, guided, intervals, preset, repeats, scheduleError, summary } from './schedule'

const props = defineProps<{ nodeId: string; config: Config; zoneField: Field; readonly?: boolean; failure?: string }>()
const emit = defineEmits<{ change: [Config] }>()
const confirm = useConfirm()
const raw = computed(() => String(props.config.expression ?? '*/15 * * * *'))
const timezone = useEditorTimezone()
const zone = computed(() => String(props.config.timezone ?? timezone.value.effective))
const parsed = computed(() => guided(raw.value))
const form = ref(guided(raw.value) ?? preset())
const advanced = ref(!parsed.value)
const invalid = computed(() => scheduleError(form.value))
const zoneError = computed(() => props.failure?.includes('time zone'))
watch(raw, value => {
  if (!parsed.value) advanced.value = true
  else if (cron(form.value) !== value) form.value = { ...parsed.value }
})
watch(form, value => {
  const expression = cron(value)
  if (!advanced.value && expression && expression !== raw.value) emit('change', { expression })
}, { deep: true })
function useGuided() {
  if (!parsed.value) return
  form.value = { ...parsed.value }
  advanced.value = false
}
async function replace() {
  if (!await confirm({ title: 'Replace with preset?', message: 'Replace the current expression with every 15 minutes?', confirmLabel: 'Replace with preset' })) return
  advanced.value = false
  form.value = preset()
}
function toggle(day: string) {
  form.value.days = days.filter(d => form.value.days.includes(d) !== (d === day))
}
</script>

<template>
  <div class="space-y-3 text-sm">
    <div class="flex flex-wrap gap-1">
      <Button
        size="sm"
        :variant="advanced ? 'outline' : 'secondary'"
        :aria-pressed="!advanced"
        :disabled="!parsed || readonly"
        @click="useGuided"
      >
        Guided
      </Button>
      <Button
        size="sm"
        :variant="advanced ? 'secondary' : 'outline'"
        :aria-pressed="advanced"
        :disabled="readonly"
        @click="advanced = true"
      >
        Advanced (cron)
      </Button>
    </div>
    <template v-if="advanced">
      <label class="grid gap-1">Cron expression
        <Input
          :model-value="raw"
          class="font-mono"
          @update:model-value="emit('change', { expression: String($event) })"
        />
      </label>
      <p class="text-xs text-muted-foreground">
        Minute, hour, day of month, month, day of week. Optionally add seconds first. Examples: <code>0 9 * * MON</code> or <code>30 0 9 * * *</code>.
      </p>
      <p
        v-if="![5, 6].includes(raw.trim().split(/\s+/).length)"
        role="alert"
        class="text-destructive"
      >
        Enter five or six fields.
      </p>
      <template v-if="!parsed">
        <p>Guided cannot reproduce this expression exactly.</p>
        <Button
          size="sm"
          variant="outline"
          @click="replace"
        >
          Replace with preset
        </Button>
      </template>
    </template>
    <template v-else>
      <label class="grid gap-1">Repeat
        <select
          v-model="form.repeat"
          class="h-8 rounded-md border bg-background px-2"
        >
          <option
            v-for="name in repeats"
            :key="name"
          >{{ name }}</option>
        </select>
      </label>
      <label
        v-if="form.repeat === 'Every N minutes'"
        class="grid gap-1"
      >Minutes
        <select
          v-model="form.interval"
          class="h-8 rounded-md border bg-background px-2"
        >
          <option
            v-for="n in intervals"
            :key="n"
            :value="n"
          >{{ n }}</option>
        </select>
        <span class="text-xs text-muted-foreground">Intervals start on the hour.</span>
      </label>
      <label
        v-else-if="form.repeat === 'Hourly'"
        class="grid gap-1"
      >Minute
        <input
          v-model="form.minute"
          class="h-8 rounded-md border px-2"
          inputmode="numeric"
          maxlength="2"
        >
      </label>
      <template v-else>
        <div
          v-if="form.repeat === 'Weekly'"
          class="space-y-1"
        >
          <div class="flex flex-wrap items-center gap-1">
            Days
            <Button
              size="sm"
              variant="ghost"
              @click="form.days = days.slice(0, 5)"
            >
              Weekdays
            </Button>
            <Button
              size="sm"
              variant="ghost"
              @click="form.days = [...days]"
            >
              Every day
            </Button>
          </div>
          <div class="flex flex-wrap gap-1">
            <Button
              v-for="day in days"
              :key="day"
              size="sm"
              class="px-2 capitalize"
              :aria-pressed="form.days.includes(day)"
              :variant="form.days.includes(day) ? 'default' : 'outline'"
              @click="toggle(day)"
            >
              {{ day.toLowerCase() }}
            </Button>
          </div>
        </div>
        <label
          v-if="form.repeat === 'Monthly'"
          class="grid gap-1"
        >Day of month
          <input
            v-model="form.day"
            class="h-8 rounded-md border px-2"
            inputmode="numeric"
            maxlength="2"
          >
          <span class="text-xs text-muted-foreground">Months without this day are skipped.</span>
        </label>
        <label class="grid gap-1">At
          <input
            v-model="form.time"
            type="time"
            class="h-8 rounded-md border px-2"
          >
        </label>
      </template>
      <p
        v-if="invalid"
        role="alert"
        class="text-destructive"
      >
        {{ invalid }} The previous schedule still applies.
      </p>
    </template>
    <p
      v-if="failure && !zoneError"
      role="alert"
      class="text-destructive"
    >
      {{ failure }}
    </p>
    <div class="space-y-1">
      <label :for="`${nodeId}-timezone`">Time zone</label>
      <FieldInput
        :field="zoneField"
        :input-id="`${nodeId}-timezone`"
        :node-id="nodeId"
        :readonly="readonly"
        :model-value="config.timezone"
        inherit-timezone
        @update:model-value="emit('change', { timezone: $event })"
      />
      <p
        v-if="zoneError"
        role="alert"
        class="text-destructive"
      >
        {{ failure }}
      </p>
    </div>
    <p
      v-if="!advanced && !invalid"
      aria-live="polite"
    >
      {{ summary(form, zone) }}
      <span class="text-muted-foreground">{{ config.timezone ? 'Schedule override' : timezone.source }}</span>
    </p>
  </div>
</template>
