<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { useMediaQuery } from '@vueuse/core'
import { computed, nextTick, ref, useTemplateRef, watch } from 'vue'

import { errorMessage, loadTableIconChoices, tableClient } from '@/api/client'
import IconPicker from '@/components/IconPicker.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import {
  InternalCheckboxGlyph, InternalColumnSpecSchema, InternalFieldSettingsSchema, InternalIndexMode as Mode, UpdateInternalColumnSchema,
  UpdateInternalTableSchema, type EditTableRequest, type InternalColumn, type InternalFieldSettings,
  type InternalTable, type InternalTableSchema, type UpdateInternalTable,
} from '@/gen/wormation/v1/table_pb'
import { choiceLabel, columnTypes, settingsIssue, type ColumnChoice, type SettingsIssue } from '@/tables/columnTypes'
import TableColumnTypePicker from '@/tables/TableColumnTypePicker.vue'
import TableFieldSettings from '@/tables/TableFieldSettings.vue'
import TableIndexSelect from '@/tables/TableIndexSelect.vue'
import TableLinkSettings from '@/tables/TableLinkSettings.vue'
import { Kind, selectOptions, supportsIndex } from '@/tables/values'

const props = defineProps<{
  table: InternalTable
  indexedCount: number
  action: { kind: 'add' } | { kind: 'table' } | { kind: 'column'; column: InternalColumn }
}>()
const emit = defineEmits<{ close: []; saved: [schema: InternalTableSchema]; reload: [] }>()
const existingSpec = props.action.kind === 'column' ? props.action.column.spec : undefined
const name = ref(props.action.kind === 'table' ? props.table.name : existingSpec?.name ?? '')
const adding = props.action.kind === 'add'
const choice = ref<ColumnChoice>(Kind.VARCHAR)
const kind = computed(() => existingSpec?.kind ?? (choice.value === 'checkbox' ? Kind.BOOLEAN : choice.value))
const editedSettings = ref<InternalFieldSettings | undefined>(existingSpec?.settings)
// Settings stay with their type until the dialog closes, so trying another type loses nothing.
const drafts = ref(new Map<ColumnChoice, InternalFieldSettings | undefined>([
  ['checkbox', create(InternalFieldSettingsSchema, { presentation: { case: 'checkbox', value: { glyph: InternalCheckboxGlyph.CHECK } } })],
]))
const settings = computed({
  get: () => adding ? drafts.value.get(choice.value) : editedSettings.value,
  set: (next) => {
    issue.value = undefined
    if (!adding) editedSettings.value = next
    else if (kind.value !== Kind.BOOLEAN) drafts.value.set(choice.value, next)
    else if (!next) choice.value = Kind.BOOLEAN
    else if (choice.value === 'checkbox') drafts.value.set('checkbox', next)
    else choice.value = 'checkbox'
  },
})
const lockedKeys = new Set(existingSpec ? selectOptions(existingSpec).map(({ key }) => key) : [])
const currentIndex = props.action.kind === 'column' ? props.action.column.indexMode : undefined
const chosenIndex = ref(currentIndex ?? Mode.NONE)
// The choice survives a type that does not support it.
const indexMode = computed({
  get: () => supportsIndex(kind.value, chosenIndex.value) ? chosenIndex.value : Mode.NONE,
  set: (next) => { chosenIndex.value = next },
})
const icon = ref(props.table.icon)
const length = ref<number | string>(255)
const target = ref('')
const label = ref('none')
const error = ref('')
const conflict = ref(false)
const saving = ref(false)
const issue = ref<SettingsIssue>()
const picking = ref(false)
const panel = ref<'column' | 'settings'>('column')
const form = useTemplateRef<HTMLFormElement>('form')
const fieldSettings = useTemplateRef('fieldSettings')
const type = computed(() => columnTypes.find((entry) => entry.choice === choice.value))
// Where the settings cannot fit below the name and type, they get a panel of their own.
const small = useMediaQuery('(max-height: 34rem), (max-width: 39.99rem) and (max-height: 46rem)')
const configurable = computed(() => [
  Kind.LINK, Kind.BOOLEAN, Kind.RATING, Kind.COLOR, Kind.SINGLE_SELECT, Kind.MULTI_SELECT, Kind.DECIMAL,
].includes(kind.value))
const split = computed(() => adding && small.value && configurable.value)
const showColumn = computed(() => !split.value || panel.value === 'column')
const showSettings = computed(() => !split.value || panel.value === 'settings')
const title = computed(() => props.action.kind === 'add' ? 'Add column' : props.action.kind === 'table' ? 'Edit table' : 'Edit column')

watch([name, length], () => { issue.value = undefined })
// Crossing the size limit must not hide the field that is being edited.
watch(small, () => {
  panel.value = form.value?.querySelector('[data-column-settings]')?.contains(document.activeElement) ? 'settings' : 'column'
})

function focusIn(selector: string) {
  form.value?.querySelector<HTMLElement>(selector)?.focus()
}

async function closePicker() {
  picking.value = false
  await nextTick()
  focusIn('[data-change-type]')
}

async function focusSettings() {
  panel.value = 'settings'
  await nextTick()
  if (fieldSettings.value) fieldSettings.value.focusFirst()
  else focusIn('[data-column-settings] :is(input, button)')
}

async function choose(next: ColumnChoice) {
  if (!conflict.value) error.value = ''
  issue.value = undefined
  choice.value = next
  if (configurable.value || next === Kind.VARCHAR) {
    picking.value = false
    await focusSettings()
  } else {
    panel.value = 'column'
    await closePicker()
  }
}

async function showPanel(next: 'column' | 'settings') {
  if (next === 'settings') return focusSettings()
  panel.value = 'column'
  await nextTick()
  focusIn('[data-change-type]')
}

/** Returns whether the draft can be sent. Otherwise shows and focuses the first invalid field. */
async function checkDraft() {
  if (!adding) return true
  if (kind.value === Kind.VARCHAR) {
    const count = Number(length.value)
    if (Number.isInteger(count) && count >= 1 && count <= 4096) return true
    issue.value = { field: 'length', message: 'Maximum characters must be a whole number from 1 to 4096.' }
    focusIn('#column-length')
    return false
  }
  issue.value = settingsIssue(kind.value, settings.value)
  if (!issue.value) return true
  panel.value = 'settings'
  await nextTick()
  await fieldSettings.value?.focusField(issue.value.field, issue.value.index)
  return false
}

function escape(event: KeyboardEvent) {
  if (!picking.value) return
  event.preventDefault()
  void closePicker()
}

async function save() {
  if (saving.value) return
  error.value = ''
  if (!await checkDraft()) return
  saving.value = true
  let change: EditTableRequest['change']
  if (props.action.kind === 'table') {
    const iconChange: UpdateInternalTable['iconChange'] | undefined = icon.value === props.table.icon ? undefined
      : icon.value ? { case: 'setIcon', value: icon.value } : { case: 'clearIcon', value: true }
    change = { case: 'updateTable', value: create(UpdateInternalTableSchema, { name: name.value, iconChange }) }
  }
  else if (props.action.kind === 'column') {
    change = { case: 'updateColumn', value: create(UpdateInternalColumnSchema, {
      id: props.action.column.id, name: name.value, settings: settings.value,
    }) }
  } else {
    change = { case: 'addColumn', value: create(InternalColumnSpecSchema, {
      name: name.value, kind: kind.value,
      length: kind.value === Kind.VARCHAR ? Number(length.value) : undefined,
      targetTable: kind.value === Kind.LINK ? target.value : '',
      labelColumn: kind.value === Kind.LINK && label.value !== 'none' ? label.value : '',
      settings: settings.value,
    }) }
  }
  // Unspecified keeps the current index.
  const indexChange = props.action.kind === 'table' || indexMode.value === (currentIndex ?? Mode.NONE) ? undefined : indexMode.value
  try {
    const { schema } = await tableClient.editTable({ tableId: props.table.id, revision: props.table.revision, change, indexMode: indexChange })
    if (schema) emit('saved', schema)
  } catch (failure) {
    error.value = errorMessage(failure)
    conflict.value = ConnectError.from(failure).code === Code.FailedPrecondition
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <Dialog
    :open="true"
    @update:open="(open) => { if (!open && !saving) emit('close') }"
  >
    <DialogContent
      class="max-h-[calc(100dvh-2rem)]"
      :class="[
        adding ? 'flex flex-col max-sm:p-4 [@media(max-height:30rem)]:gap-2 [@media(max-height:30rem)]:p-4' : 'overflow-y-auto',
        { 'sm:max-w-3xl': action.kind !== 'table' },
      ]"
      @escape-key-down="escape"
    >
      <DialogHeader class="min-w-0">
        <DialogTitle>{{ title }}</DialogTitle>
        <DialogDescription class="wrap-anywhere">
          <template v-if="picking">
            Choose a type for {{ name.trim() ? `“${name.trim()}”` : 'this column' }}.
          </template>
          <template v-else>
            {{ adding ? 'Existing rows start empty.' : 'Changes keep the existing table and column bindings.' }}
          </template>
        </DialogDescription>
      </DialogHeader>
      <template v-if="adding && picking">
        <div
          data-fit-body
          class="-m-1 min-h-0 overflow-y-auto p-1"
        >
          <TableColumnTypePicker
            :current="choice"
            @select="choose"
          />
        </div>
        <div class="flex shrink-0 justify-end gap-2">
          <Button
            type="button"
            variant="outline"
            @click="emit('close')"
          >
            Cancel
          </Button>
          <Button
            type="button"
            variant="outline"
            @click="closePicker"
          >
            Back
          </Button>
        </div>
      </template>
      <form
        v-else-if="adding"
        ref="form"
        novalidate
        class="flex min-h-0 flex-col gap-4 [@media(max-height:40rem)]:gap-3 [@media(max-height:30rem)]:gap-2"
        @submit.prevent="save"
      >
        <div
          data-fit-body
          class="-m-1 min-h-0 space-y-4 overflow-y-auto p-1 [@media(max-height:40rem)]:space-y-2"
        >
          <div
            v-if="showColumn"
            class="grid gap-3 sm:grid-cols-[2fr_3fr]"
          >
            <div class="space-y-1">
              <label
                for="column-name"
                class="block text-sm font-medium"
              >Name</label>
              <Input
                id="column-name"
                v-model="name"
                maxlength="100"
                autocomplete="off"
                required
                :readonly="saving"
              />
            </div>
            <div
              v-if="type"
              role="group"
              aria-labelledby="column-type"
              class="space-y-1"
            >
              <p
                id="column-type"
                class="text-sm font-medium"
              >
                Column type
              </p>
              <div class="flex items-center gap-2 rounded-md border p-2">
                <span class="grid size-7 shrink-0 place-items-center rounded-sm bg-primary/15 text-primary-text">
                  <component
                    :is="type.icon"
                    class="size-4"
                    aria-hidden="true"
                  />
                </span>
                <div class="min-w-0 flex-1">
                  <p class="text-sm leading-5 font-medium">
                    {{ choiceLabel(type.choice) }}
                  </p>
                  <p class="font-mono text-xs leading-4 wrap-anywhere text-muted-foreground">
                    <span class="sr-only">Example: </span>{{ type.example }}
                  </p>
                </div>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  data-change-type
                  :disabled="saving"
                  @click="picking = true"
                >
                  Change type
                </Button>
              </div>
            </div>
          </div>
          <div
            v-if="showSettings"
            data-column-settings
          >
            <div
              v-if="kind === Kind.VARCHAR"
              class="space-y-1"
            >
              <label
                for="column-length"
                class="block text-sm font-medium"
              >Maximum characters</label>
              <Input
                id="column-length"
                v-model="length"
                type="number"
                step="1"
                min="1"
                max="4096"
                required
                :aria-invalid="issue?.field === 'length' || undefined"
                :readonly="saving"
              />
            </div>
            <TableLinkSettings
              v-else-if="kind === Kind.LINK"
              v-model:target="target"
              v-model:label="label"
              :table-id="table.id"
              :disabled="saving"
            />
            <TableFieldSettings
              v-else
              ref="fieldSettings"
              :key="kind"
              v-model="settings"
              :kind="kind"
              :locked-keys="lockedKeys"
              :issue="issue"
              :disabled="saving"
              paged
            />
          </div>
          <TableIndexSelect
            v-if="showColumn"
            v-model="indexMode"
            :kind="kind"
            :current="currentIndex"
            :indexed-count="indexedCount"
            :disabled="saving"
          />
        </div>
        <p
          v-if="issue || error"
          role="alert"
          class="shrink-0 text-sm text-destructive"
        >
          {{ issue?.message ?? error }}
        </p>
        <div class="flex shrink-0 flex-wrap justify-end gap-2">
          <Button
            type="button"
            variant="outline"
            :disabled="saving"
            @click="emit('close')"
          >
            Cancel
          </Button>
          <Button
            v-if="split"
            type="button"
            variant="outline"
            :disabled="saving"
            @click="showPanel(showSettings ? 'column' : 'settings')"
          >
            {{ showSettings ? 'Back' : 'Next' }}
          </Button>
          <Button
            v-if="conflict"
            type="button"
            variant="outline"
            :disabled="saving"
            @click="emit('reload')"
          >
            Reload table
          </Button>
          <Button
            type="submit"
            :disabled="saving || conflict || !name.trim() || (kind === Kind.LINK && !target)"
          >
            Save
          </Button>
        </div>
      </form>
      <form
        v-else
        class="space-y-4"
        @submit.prevent="save"
      >
        <Input
          v-model="name"
          aria-label="Name"
          placeholder="Name"
          maxlength="100"
          required
        />
        <IconPicker
          v-if="action.kind === 'table'"
          v-model="icon"
          label="Table icon"
          search-label="Search table icons"
          default-label="Default table icon"
          fallback="table-2"
          :load-choices="loadTableIconChoices"
          :disabled="saving"
        />
        <TableFieldSettings
          v-if="action.kind !== 'table'"
          :key="kind"
          v-model="settings"
          :kind="kind"
          :locked-keys="lockedKeys"
          :existing="action.kind === 'column'"
          :disabled="saving"
        />
        <TableIndexSelect
          v-if="action.kind === 'column'"
          v-model="indexMode"
          :kind="kind"
          :current="currentIndex"
          :indexed-count="indexedCount"
          :disabled="saving"
        />
        <p
          v-if="error"
          role="alert"
          class="text-sm text-destructive"
        >
          {{ error }}
        </p>
        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            :disabled="saving"
            @click="emit('close')"
          >
            Cancel
          </Button>
          <Button
            v-if="conflict"
            type="button"
            variant="outline"
            :disabled="saving"
            @click="emit('reload')"
          >
            Reload table
          </Button>
          <Button
            type="submit"
            :disabled="saving || conflict || !name.trim()"
          >
            Save
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
