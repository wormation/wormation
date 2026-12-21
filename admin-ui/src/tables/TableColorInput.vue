<script setup lang="ts">
import { Pipette } from '@lucide/vue'
import { PopoverContent, PopoverPortal, PopoverRoot, PopoverTrigger } from 'reka-ui'
import { computed, ref, useId } from 'vue'

import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { normalizeColor } from '@/tables/values'

const props = defineProps<{
  label: string
  id?: string
  disabled?: boolean
  invalid?: boolean
  swatches?: readonly { color: string; name?: string }[]
}>()
const model = defineModel<string>({ required: true })
const open = ref(false)
const pickerId = useId()
const defaults = ['#111827', '#64748B', '#DC2626', '#EA580C', '#CA8A04', '#16A34A', '#0891B2', '#2563EB', '#7C3AED', '#DB2777', '#F3F4F6', '#FFFFFF']
const palette = computed(() => [
  ...defaults.map((color) => ({ color, name: undefined })),
  ...(props.swatches ?? []),
])
const valid = computed(() => normalizeColor(model.value))

function choose(color: string) {
  model.value = color
  open.value = false
}

function chooseNative(event: Event) {
  if (event.target instanceof HTMLInputElement) model.value = normalizeColor(event.target.value) ?? ''
}
</script>

<template>
  <div class="flex min-w-0 items-center gap-1">
    <Input
      :id="id"
      v-model="model"
      :aria-label="label"
      :disabled="disabled"
      :aria-invalid="invalid || undefined"
      placeholder="#RRGGBB"
      class="min-w-0 font-mono"
    />
    <PopoverRoot v-model:open="open">
      <PopoverTrigger as-child>
        <Button
          type="button"
          variant="outline"
          size="icon-sm"
          :aria-label="`Choose color for ${label}`"
          :disabled="disabled"
        >
          <span
            v-if="valid"
            class="size-4 rounded-sm border shadow-xs"
            :style="{ backgroundColor: valid }"
            aria-hidden="true"
          />
          <Pipette
            v-else
            aria-hidden="true"
          />
        </Button>
      </PopoverTrigger>
      <PopoverPortal>
        <PopoverContent
          align="end"
          :side-offset="4"
          class="z-60 w-52 space-y-3 rounded-md border bg-popover p-3 text-popover-foreground shadow-md"
        >
          <div class="grid grid-cols-6 gap-1">
            <Button
              v-for="(swatch, index) in palette"
              :key="`${index}-${swatch.color}`"
              type="button"
              variant="ghost"
              size="icon-sm"
              class="size-6"
              :aria-label="swatch.name ? `${swatch.name} ${swatch.color}` : swatch.color"
              :title="swatch.name ? `${swatch.name} ${swatch.color}` : swatch.color"
              @click="choose(swatch.color)"
            >
              <span
                class="size-4 rounded-sm border shadow-xs"
                :style="{ backgroundColor: swatch.color }"
                aria-hidden="true"
              />
            </Button>
          </div>
          <label
            :for="pickerId"
            class="flex items-center justify-between gap-2 text-sm"
          >
            Custom color
            <input
              :id="pickerId"
              type="color"
              :value="valid ?? '#000000'"
              class="size-7 cursor-pointer rounded-sm border"
              @input="chooseNative"
            >
          </label>
        </PopoverContent>
      </PopoverPortal>
    </PopoverRoot>
  </div>
</template>
