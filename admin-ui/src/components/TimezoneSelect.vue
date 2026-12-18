<script setup lang="ts">
import { ChevronDown, X } from '@lucide/vue'
import { ComboboxRoot, ComboboxAnchor, ComboboxTrigger, ComboboxPortal, ComboboxContent, ComboboxViewport, ComboboxInput, ComboboxItem } from 'reka-ui'
import { computed, ref } from 'vue'
import zones from '@/lib/timezones.json'
import { Button } from '@/components/ui/button'

const props = defineProps<{
  id: string; label: string; disabled?: boolean; clearable?: boolean
  inherit?: { value: 'tenant' | 'flow'; zone: string }
}>()
const inheritLabel = computed(() => props.inherit && `Use ${props.inherit.value} default (${props.inherit.zone})`)
const zone = defineModel<string>({ default: '' })
const query = ref('')
const normalize = (s: string) => s.trim().toLowerCase().replace(/[\s_]+/g, ' ')
const options = ['UTC', ...zones.filter(z => z !== 'UTC')]
const filtered = computed(() => {
  const search = normalize(query.value)
  return options.filter(z => normalize(z).includes(search))
})
</script>

<template>
  <div class="flex min-w-0 items-center gap-1">
    <ComboboxRoot
      v-model="zone"
      :disabled="disabled"
      ignore-filter
      class="min-w-0 flex-1"
      @update:open="query = ''"
    >
      <ComboboxAnchor as-child>
        <ComboboxTrigger
          as-child
          tabindex="0"
        >
          <Button
            :id="id"
            :aria-label="label"
            type="button"
            variant="outline"
            size="sm"
            class="w-full justify-between font-normal"
          >
            <span class="truncate">{{ inherit && zone === inherit.value ? inheritLabel : zone || 'Select time zone…' }}</span>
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
            aria-label="Search time zones"
            placeholder="Region, city or identifier…"
            :display-value="() => ''"
            class="h-9 w-full border-b px-3 text-sm outline-none"
          />
          <ComboboxViewport class="max-h-60 p-1">
            <ComboboxItem
              v-if="inherit && !query.trim()"
              :value="inherit.value"
              class="mb-1 border-b px-2 py-1.5 text-sm wrap-anywhere data-highlighted:bg-accent data-[state=checked]:font-semibold"
            >
              {{ inheritLabel }}
            </ComboboxItem>
            <p
              v-if="!filtered.length"
              role="status"
              class="p-2 text-sm text-muted-foreground"
            >
              No matching time zones.
            </p>
            <ComboboxItem
              v-for="item in filtered"
              :key="item"
              :value="item"
              class="rounded-sm px-2 py-1.5 text-sm wrap-anywhere data-highlighted:bg-accent data-[state=checked]:font-semibold"
            >
              {{ item }}
            </ComboboxItem>
          </ComboboxViewport>
        </ComboboxContent>
      </ComboboxPortal>
    </ComboboxRoot>
    <Button
      v-if="clearable && zone"
      type="button"
      variant="ghost"
      size="icon-sm"
      aria-label="Clear time zone"
      :disabled="disabled"
      @click="zone = ''"
    >
      <X />
    </Button>
  </div>
</template>
