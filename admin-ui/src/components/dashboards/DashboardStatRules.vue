<script setup lang="ts">
import { computed } from 'vue'
import type { StatOptions } from '@/lib/dashboards'
import StatRuleLabel from './StatRuleLabel.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'

const options = defineModel<StatOptions>()
const props = defineProps<{ kv: boolean }>()
const fallbacks = computed(() => {
  const keys: ('null' | 'missing' | 'property_missing')[] = ['null']
  if (props.kv) keys.push('missing', 'property_missing')
  return keys
})
const names = { null: 'Null value', missing: 'Missing or expired key', property_missing: 'Missing property' }
function mappingType(event: Event, item: StatOptions['mappings'][number]) {
  if (event.target instanceof HTMLSelectElement) {
    item.value = event.target.value === 'number' ? 0 : event.target.value === 'boolean' ? true : ''
  }
}
</script>

<template>
  <section class="space-y-3 border-t pt-4 text-sm">
    <label class="flex items-center gap-2 font-medium">
      <input
        type="checkbox"
        :checked="!!options"
        @change="options = options ? undefined : { mappings: [], thresholds: [] }"
      >
      Single value formatting
    </label>
    <template v-if="options">
      <p class="text-xs text-muted-foreground">
        Exact mappings take priority over numeric thresholds. Exports keep the source reading.
      </p>
      <div
        v-for="(item, i) in options.mappings"
        :key="i"
        class="grid grid-cols-[1fr_auto_auto] gap-1"
      >
        <select
          class="rounded-md border bg-background p-1"
          :value="typeof item.value"
          aria-label="Match type"
          @change="mappingType($event, item)"
        >
          <option value="string">
            Text
          </option>
          <option value="number">
            Number
          </option>
          <option value="boolean">
            Boolean
          </option>
        </select>
        <select
          v-if="typeof item.value === 'boolean'"
          v-model="item.value"
          class="rounded-md border bg-background"
          aria-label="Match Boolean"
        >
          <option :value="true">
            True
          </option>
          <option :value="false">
            False
          </option>
        </select>
        <Input
          v-else-if="typeof item.value === 'number'"
          :model-value="Number.isFinite(item.value) ? item.value : ''"
          type="number"
          aria-label="Match number"
          @update:model-value="item.value = $event === '' ? Number.NaN : Number($event)"
        />
        <Input
          v-else
          v-model="item.value"
          aria-label="Match text"
          placeholder="success"
        />
        <Button
          size="sm"
          variant="ghost"
          aria-label="Remove mapping"
          @click="options.mappings.splice(i, 1)"
        >
          ×
        </Button>
        <StatRuleLabel v-model="item.show" />
      </div>
      <Button
        size="sm"
        variant="outline"
        :disabled="options.mappings.length >= 32"
        @click="options.mappings.push({ value: '', show: { label: '' } })"
      >
        Add mapping
      </Button>
      <template v-if="!options.date_format && !options.stale_seconds">
        <div
          v-if="options.base"
          class="grid grid-cols-[1fr_auto_auto] gap-1"
        >
          <span class="col-span-3">Below the first threshold</span>
          <StatRuleLabel v-model="options.base" />
          <Button
            size="sm"
            variant="ghost"
            aria-label="Remove base"
            @click="delete options.base"
          >
            ×
          </Button>
        </div>
        <div
          v-for="(band, i) in options.thresholds"
          :key="i"
          class="grid grid-cols-[1fr_auto_auto] gap-1"
        >
          <label class="col-span-3 flex items-center gap-2">From
            <Input
              v-model.number="band.from"
              type="number"
            />
          </label>
          <StatRuleLabel v-model="band.show" />
          <Button
            size="sm"
            variant="ghost"
            aria-label="Remove threshold"
            @click="options.thresholds.splice(i, 1)"
          >
            ×
          </Button>
        </div>
        <div class="flex flex-wrap gap-2">
          <Button
            v-if="!options.base"
            size="sm"
            variant="outline"
            @click="options.base = { label: 'Normal', color: 'green' }"
          >
            Add base
          </Button>
          <Button
            size="sm"
            variant="outline"
            :disabled="options.thresholds.length >= 32"
            @click="options.thresholds.push({ from: (options.thresholds.at(-1)?.from ?? 0) + 1, show: { label: '', color: 'orange' } })"
          >
            Add threshold
          </Button>
        </div>
      </template>
      <template v-if="!options.thresholds.length && !options.base">
        <label class="flex items-center justify-between gap-2">Date display
          <select
            v-model="options.date_format"
            class="rounded-md border bg-background p-1"
          >
            <option :value="undefined">Default</option>
            <option value="iso">ISO</option>
            <option value="localized">Localized</option>
            <option value="relative">Relative time</option>
          </select>
        </label>
        <label class="flex items-center gap-2">Stale after (seconds)
          <Input
            class="w-32"
            type="number"
            min="1"
            max="31536000"
            placeholder="Off"
            :model-value="options.stale_seconds"
            @update:model-value="options.stale_seconds = $event === '' ? undefined : Number($event)"
          />
        </label>
      </template>
      <div
        v-for="key in fallbacks"
        :key="key"
        class="grid grid-cols-[1fr_auto_auto] gap-1"
      >
        <label class="col-span-3 flex items-center gap-2">
          <input
            type="checkbox"
            :checked="!!options[key]"
            @change="options[key] = options[key] ? undefined : { label: names[key] }"
          >
          {{ names[key] }}
        </label>
        <StatRuleLabel
          v-if="options[key]"
          v-model="options[key]"
        />
      </div>
    </template>
  </section>
</template>
