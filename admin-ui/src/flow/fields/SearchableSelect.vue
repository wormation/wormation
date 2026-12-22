<script setup lang="ts">
import { computed, ref } from 'vue'
import { ChevronDown } from '@lucide/vue'
import { ComboboxRoot, ComboboxAnchor, ComboboxTrigger, ComboboxPortal, ComboboxContent, ComboboxInput, ComboboxViewport, ComboboxItem, ComboboxVirtualizer } from 'reka-ui'
import { Button } from '@/components/ui/button'
import { type Choice, searchChoices } from '../schema'

defineOptions({ inheritAttrs: false })
const props = defineProps<{ id: string; label: string; disabled?: boolean; options: Choice[]; placeholder?: string; virtual?: boolean }>()
const model = defineModel<string>()
const query = ref('')
const selected = computed(() => props.options.find(o => o.value === model.value))
const results = computed(() => searchChoices(props.options, query.value))
const values = computed(() => results.value.map(o => `:${o.value}`))
// Prefix even the empty wire value so it can be selected explicitly.
function choose(value: unknown) {
  if (typeof value !== 'string') return
  const choice = results.value.find(o => `:${o.value}` === value && !o.disabled)
  if (choice) model.value = choice.value
}
</script>

<template>
  <ComboboxRoot
    :model-value="model == null ? undefined : `:${model}`"
    :disabled="disabled"
    ignore-filter
    class="min-w-0"
    @update:model-value="choose"
    @update:open="query = ''"
  >
    <ComboboxAnchor as-child>
      <ComboboxTrigger
        as-child
        tabindex="0"
      >
        <Button
          v-bind="$attrs"
          :id="id"
          :aria-label="label"
          type="button"
          variant="outline"
          size="sm"
          class="w-full justify-between font-normal"
        >
          <span class="truncate">{{ selected?.label ?? (model || placeholder || 'Select…') }}</span>
          <ChevronDown class="opacity-50" />
        </Button>
      </ComboboxTrigger>
    </ComboboxAnchor>
    <ComboboxPortal>
      <ComboboxContent
        position="popper"
        :side-offset="4"
        class="z-50 max-h-(--reka-combobox-content-available-height) w-(--reka-combobox-trigger-width) overflow-hidden rounded-md border bg-popover text-popover-foreground shadow-md"
      >
        <ComboboxInput
          v-model="query"
          auto-focus
          :aria-label="`Search ${label}`"
          :placeholder="`Search ${label}…`"
          :display-value="() => ''"
          class="h-9 w-full border-b px-3 text-sm outline-none"
        />
        <p
          role="status"
          class="px-3 py-1 text-xs text-muted-foreground"
        >
          {{ results.length ? `${results.length} ${results.length === 1 ? 'result' : 'results'}` : 'No matching options' }}
        </p>
        <ComboboxViewport class="max-h-60 p-1">
          <ComboboxVirtualizer
            v-if="virtual"
            v-slot="{ option, virtualItem }"
            :options="values"
            :estimate-size="36"
          >
            <ComboboxItem
              :value="option"
              :disabled="results[virtualItem.index]?.disabled"
              :title="results[virtualItem.index]?.label"
              class="flex h-[36px] w-full items-center rounded-sm px-2 text-sm data-highlighted:bg-accent data-[state=checked]:font-semibold data-disabled:opacity-50"
            >
              <slot :value="option.slice(1)">
                {{ results[virtualItem.index]?.label }}
              </slot>
            </ComboboxItem>
          </ComboboxVirtualizer>
          <template v-else>
            <ComboboxItem
              v-for="option in results"
              :key="option.value"
              :value="`:${option.value}`"
              :disabled="option.disabled"
              class="rounded-sm px-2 py-1.5 text-sm wrap-anywhere data-highlighted:bg-accent data-[state=checked]:font-semibold data-disabled:opacity-50"
            >
              {{ option.label }}
            </ComboboxItem>
          </template>
        </ComboboxViewport>
      </ComboboxContent>
    </ComboboxPortal>
  </ComboboxRoot>
</template>
