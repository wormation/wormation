<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { ArrowDown, ArrowUp, Plus, X } from '@lucide/vue'
import { computed, ref } from 'vue'

import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import {
  InternalCheckboxGlyph, InternalCheckboxSettingsSchema, InternalColorSwatchSchema, InternalFieldSettingsSchema,
  InternalRatingGlyph, InternalRatingSettingsSchema, InternalSelectOptionSchema,
  type InternalCheckboxSettings, type InternalColorSwatch, type InternalFieldSettings,
  type InternalRatingSettings, type InternalSelectOption,
} from '@/gen/wormation/v1/table_pb'
import TableColorInput from '@/tables/TableColorInput.vue'
import { Kind } from '@/tables/values'

const props = defineProps<{ kind: Kind; lockedKeys: ReadonlySet<string>; disabled?: boolean; existing?: boolean }>()
const model = defineModel<InternalFieldSettings | undefined>()
const current = computed(() => model.value?.presentation)
const decimal = computed(() => current.value?.case === 'decimal' ? current.value.value : undefined)
function setDecimal(field: 'precision' | 'scale', input: string | number) {
  const value = { precision: decimal.value?.precision ?? 19, scale: decimal.value?.scale ?? 4, [field]: Number(input) }
  model.value = create(InternalFieldSettingsSchema, { presentation: { case: 'decimal', value } })
}
const rating = computed(() => current.value?.case === 'rating' ? current.value.value : undefined)
const checkbox = computed(() => current.value?.case === 'checkbox' ? current.value.value : undefined)
const swatches = computed(() => current.value?.case === 'color' ? current.value.value.swatches : [])
const options = computed(() => current.value?.case === 'singleSelect' || current.value?.case === 'multiSelect' ? current.value.value.options : [])
const locks = ref(options.value.map(({ key }) => props.lockedKeys.has(key)))

const ratingGlyphs = [
  { value: String(InternalRatingGlyph.STAR), label: 'Star' },
  { value: String(InternalRatingGlyph.HEART), label: 'Heart' },
  { value: String(InternalRatingGlyph.CIRCLE), label: 'Circle' },
]
const checkboxGlyphs = [
  { value: String(InternalCheckboxGlyph.CHECK), label: 'Checkmark' },
  { value: String(InternalCheckboxGlyph.X), label: 'Cross' },
  { value: String(InternalCheckboxGlyph.DOT), label: 'Dot' },
]

function setRating(patch: Partial<Omit<InternalRatingSettings, '$typeName' | '$unknown'>>) {
  const value = create(InternalRatingSettingsSchema, rating.value)
  model.value = create(InternalFieldSettingsSchema, { presentation: { case: 'rating', value: { ...value, ...patch } } })
}

function setCheckbox(patch: Partial<Omit<InternalCheckboxSettings, '$typeName' | '$unknown'>>) {
  const value = create(InternalCheckboxSettingsSchema, checkbox.value)
  model.value = create(InternalFieldSettingsSchema, { presentation: { case: 'checkbox', value: { ...value, ...patch } } })
}

function setSwatches(next: InternalColorSwatch[]) {
  model.value = create(InternalFieldSettingsSchema, { presentation: { case: 'color', value: { swatches: next } } })
}

function setOptions(next: InternalSelectOption[]) {
  model.value = create(InternalFieldSettingsSchema, { presentation: { case: props.kind === Kind.MULTI_SELECT ? 'multiSelect' : 'singleSelect', value: { options: next } } })
}

function move<T>(items: readonly T[], index: number, step: number) {
  const next = index + step
  if (next < 0 || next >= items.length) return [...items]
  return items.map((item, position) => position === next ? items[index] : position === index ? items[next] : item)
}

function newSwatch() {
  const used = new Set(swatches.value.map(({ color }) => color.toUpperCase()))
  const color = Array.from({ length: 25 }, (_, i) => `#${(0x446680 + i).toString(16).toUpperCase()}`)
    .find((color) => !used.has(color))
  if (color) setSwatches([...swatches.value, create(InternalColorSwatchSchema, { color })])
}

function editSwatch(index: number, patch: Partial<InternalColorSwatch>) {
  setSwatches(swatches.value.map((swatch, i) => i === index ? { ...swatch, ...patch } : swatch))
}

function suggest(label: string) {
  return label.trim().toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^_+|_+$/g, '').slice(0, 64)
}

function editOption(index: number, patch: Partial<InternalSelectOption>) {
  setOptions(options.value.map((option, i) => {
    if (i !== index) return option
    const key = patch.label !== undefined && !locks.value[index] && (!option.key || option.key === suggest(option.label))
      ? suggest(patch.label) : option.key
    return { ...option, key, ...patch }
  }))
}

function addOption() {
  locks.value.push(false)
  setOptions([...options.value, create(InternalSelectOptionSchema)])
}

function moveOption(index: number, step: number) {
  locks.value = move(locks.value, index, step)
  setOptions(move(options.value, index, step))
}

function removeOption(index: number) {
  locks.value.splice(index, 1)
  setOptions(options.value.filter((_, i) => i !== index))
}

function setRatingGlyph(value?: string) {
  if (value === String(InternalRatingGlyph.STAR)) setRating({ glyph: InternalRatingGlyph.STAR })
  else if (value === String(InternalRatingGlyph.HEART)) setRating({ glyph: InternalRatingGlyph.HEART })
  else if (value === String(InternalRatingGlyph.CIRCLE)) setRating({ glyph: InternalRatingGlyph.CIRCLE })
}

function setCheckboxGlyph(value?: string) {
  if (value === String(InternalCheckboxGlyph.CHECK)) setCheckbox({ glyph: InternalCheckboxGlyph.CHECK })
  else if (value === String(InternalCheckboxGlyph.X)) setCheckbox({ glyph: InternalCheckboxGlyph.X })
  else if (value === String(InternalCheckboxGlyph.DOT)) setCheckbox({ glyph: InternalCheckboxGlyph.DOT })
}
</script>

<template>
  <fieldset
    v-if="[Kind.BOOLEAN, Kind.RATING, Kind.COLOR, Kind.SINGLE_SELECT, Kind.MULTI_SELECT, Kind.DECIMAL].includes(kind)"
    :disabled="disabled"
    class="space-y-3 rounded-md border p-3"
  >
    <legend class="px-1 text-sm font-medium">
      Field settings
    </legend>
    <template v-if="kind === Kind.DECIMAL">
      <div class="grid grid-cols-2 gap-3 text-sm">
        <label>Precision
          <Input
            type="number"
            min="1"
            max="38"
            required
            :disabled="existing"
            :model-value="decimal?.precision ?? 19"
            @update:model-value="setDecimal('precision', $event)"
          />
        </label>
        <label>Scale
          <Input
            type="number"
            min="0"
            :max="decimal?.precision ?? 19"
            required
            :disabled="existing"
            :model-value="decimal?.scale ?? 4"
            @update:model-value="setDecimal('scale', $event)"
          />
        </label>
      </div>
      <p class="text-xs text-muted-foreground">
        Precision counts all digits. Scale counts fractional digits. Both are fixed when you create the column.
      </p>
    </template>
    <template v-else-if="kind === Kind.RATING">
      <div class="grid gap-3 sm:grid-cols-3">
        <label class="space-y-1 text-sm">
          Maximum rating
          <Input
            :model-value="rating?.max ?? 5"
            type="number"
            min="2"
            max="10"
            step="1"
            required
            @update:model-value="setRating({ max: Number($event) })"
          />
        </label>
        <div class="space-y-1 text-sm">
          <p>Glyph</p>
          <SimpleSelect
            :model-value="String(rating?.glyph || InternalRatingGlyph.STAR)"
            :options="ratingGlyphs"
            aria-label="Rating glyph"
            @update:model-value="setRatingGlyph"
          />
        </div>
        <div class="space-y-1 text-sm">
          <p>Color <span class="text-muted-foreground">(optional)</span></p>
          <TableColorInput
            :model-value="rating?.color ?? ''"
            label="Rating color"
            @update:model-value="setRating({ color: $event || undefined })"
          />
        </div>
      </div>
    </template>
    <template v-else-if="kind === Kind.BOOLEAN">
      <SimpleSelect
        :model-value="checkbox ? 'checkbox' : 'yes-no'"
        :options="[{ value: 'yes-no', label: 'Yes / No' }, { value: 'checkbox', label: 'Checkbox' }]"
        aria-label="Boolean presentation"
        @update:model-value="$event === 'checkbox' ? setCheckbox({ glyph: InternalCheckboxGlyph.CHECK }) : model = undefined"
      />
      <div
        v-if="checkbox"
        class="grid gap-2 sm:grid-cols-2"
      >
        <div class="space-y-1 text-sm">
          <p>Checked glyph</p>
          <SimpleSelect
            :model-value="String(checkbox.glyph || InternalCheckboxGlyph.CHECK)"
            :options="checkboxGlyphs"
            aria-label="Checked glyph"
            @update:model-value="setCheckboxGlyph"
          />
        </div>
        <div class="space-y-1 text-sm">
          <p>Color <span class="text-muted-foreground">(optional)</span></p>
          <TableColorInput
            :model-value="checkbox.color ?? ''"
            label="Checkbox color"
            @update:model-value="setCheckbox({ color: $event || undefined })"
          />
        </div>
      </div>
    </template>
    <template v-else-if="kind === Kind.COLOR">
      <p class="text-sm text-muted-foreground">
        Add shortcuts to the default palette. Any hex color is still allowed.
      </p>
      <div
        v-for="(swatch, index) in swatches"
        :key="index"
        class="flex flex-wrap items-center gap-1"
      >
        <Input
          :model-value="swatch.name ?? ''"
          :aria-label="`Swatch ${index + 1} name`"
          placeholder="Swatch name (optional)"
          maxlength="60"
          class="min-w-32 flex-1"
          @update:model-value="editSwatch(index, { name: String($event) })"
        />
        <div class="w-36">
          <TableColorInput
            :model-value="swatch.color"
            :label="`Swatch ${index + 1} color`"
            @update:model-value="editSwatch(index, { color: $event })"
          />
        </div>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          :aria-label="`Move swatch ${index + 1} up`"
          :disabled="index === 0"
          @click="setSwatches(move(swatches, index, -1))"
        >
          <ArrowUp />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          :aria-label="`Move swatch ${index + 1} down`"
          :disabled="index === swatches.length - 1"
          @click="setSwatches(move(swatches, index, 1))"
        >
          <ArrowDown />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          :aria-label="`Remove swatch ${index + 1}`"
          @click="setSwatches(swatches.filter((_, i) => i !== index))"
        >
          <X />
        </Button>
      </div>
      <Button
        type="button"
        variant="outline"
        size="sm"
        :disabled="swatches.length >= 24"
        @click="newSwatch"
      >
        <Plus /> Add swatch
      </Button>
    </template>
    <template v-else>
      <p class="text-sm text-muted-foreground">
        Workflow values use the key. After saving, archive an option to prevent new assignments.
      </p>
      <div
        v-for="(option, index) in options"
        :key="index"
        class="space-y-2 rounded-md border p-2"
      >
        <div class="grid gap-2 sm:grid-cols-3">
          <Input
            :model-value="option.label"
            :aria-label="`Option ${index + 1} label`"
            placeholder="Label"
            maxlength="100"
            required
            @update:model-value="editOption(index, { label: String($event) })"
          />
          <Input
            :model-value="option.key"
            :aria-label="`Option ${index + 1} key`"
            placeholder="Workflow key"
            pattern="[a-z0-9][a-z0-9_\-]{0,63}"
            maxlength="64"
            required
            :readonly="locks[index]"
            @update:model-value="editOption(index, { key: String($event) })"
          />
          <TableColorInput
            :model-value="option.color ?? ''"
            :label="`Option ${index + 1} color`"
            @update:model-value="editOption(index, { color: $event || undefined })"
          />
        </div>
        <div class="flex flex-wrap items-center gap-1">
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            :aria-label="`Move option ${index + 1} up`"
            :disabled="index === 0"
            @click="moveOption(index, -1)"
          >
            <ArrowUp />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            :aria-label="`Move option ${index + 1} down`"
            :disabled="index === options.length - 1"
            @click="moveOption(index, 1)"
          >
            <ArrowDown />
          </Button>
          <Button
            v-if="locks[index]"
            type="button"
            variant="outline"
            size="sm"
            @click="editOption(index, { archived: !option.archived })"
          >
            {{ option.archived ? 'Restore option' : 'Archive option' }}
          </Button>
          <Button
            v-else
            type="button"
            variant="ghost"
            size="icon-sm"
            :aria-label="`Remove option ${index + 1}`"
            @click="removeOption(index)"
          >
            <X />
          </Button>
          <span
            v-if="option.archived"
            class="text-xs text-muted-foreground"
          >Archived</span>
        </div>
      </div>
      <Button
        type="button"
        variant="outline"
        size="sm"
        :disabled="options.length >= 100"
        @click="addOption"
      >
        <Plus /> Add option
      </Button>
    </template>
  </fieldset>
</template>
