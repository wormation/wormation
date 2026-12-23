<script setup lang="ts">
import { ArrowDown, ArrowUp, Plus, Trash2 } from '@lucide/vue'
import { onBeforeUnmount, ref } from 'vue'

import { errorMessage } from '@/api/client'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import type { InternalColumn, InternalRowSort } from '@/gen/wormation/v1/table_pb'
import { Direction, isSortable, SORT_LIMIT, sortLevel } from '@/tables/gridSort'

const props = defineProps<{
  columns: InternalColumn[]; active: InternalRowSort[]
  apply: (sort: InternalRowSort[], signal: AbortSignal) => Promise<boolean>
}>()
const emit = defineEmits<{ close: [] }>()
const columns = props.columns.filter(isSortable).map(({ id, spec }) => ({ value: id, label: spec?.name ?? id }))
const directions = [
  { value: String(Direction.ASCENDING), label: 'Ascending' },
  { value: String(Direction.DESCENDING), label: 'Descending' },
]
let nextKey = 0
const levels = ref(props.active.map(({ columnId, direction }) => ({ key: nextKey++, columnId, direction })))
const applying = ref(false)
const error = ref('')
const abort = new AbortController()
onBeforeUnmount(() => abort.abort())

function available(current?: string) {
  return columns.filter(({ value }) => value === current || !levels.value.some(({ columnId }) => columnId === value))
}

function add() {
  const column = available()[0]
  if (column) levels.value.push({ key: nextKey++, columnId: column.value, direction: Direction.ASCENDING })
}

function move(index: number, offset: -1 | 1) {
  const [level] = levels.value.splice(index, 1)
  if (level) levels.value.splice(index + offset, 0, level)
}

async function submit() {
  if (applying.value) return
  applying.value = true
  error.value = ''
  try {
    if (await props.apply(levels.value.map(({ columnId, direction }) => sortLevel(columnId, direction)), abort.signal)) emit('close')
  } catch (failure) {
    if (!abort.signal.aborted) error.value = errorMessage(failure)
  } finally {
    applying.value = false
  }
}
</script>

<template>
  <Dialog
    :open="true"
    @update:open="(open) => { if (!open) emit('close') }"
  >
    <DialogContent class="max-h-[90dvh] overflow-y-auto sm:max-w-xl">
      <DialogHeader>
        <DialogTitle>Sort rows</DialogTitle>
        <DialogDescription>Sort by up to three columns. Empty cells always come last.</DialogDescription>
      </DialogHeader>
      <form
        class="space-y-4"
        @submit.prevent="submit"
      >
        <p
          v-if="!levels.length"
          class="text-sm text-muted-foreground"
        >
          {{ columns.length ? 'Without a sort, rows appear in the order they were added.' : 'This table has no columns that can be sorted.' }}
        </p>
        <ol
          v-else
          class="space-y-2"
        >
          <li
            v-for="(level, index) in levels"
            :key="level.key"
            class="flex flex-wrap items-center gap-2"
          >
            <span class="w-14 text-sm text-muted-foreground">{{ index ? 'Then by' : 'Sort by' }}</span>
            <SimpleSelect
              :model-value="level.columnId"
              :options="available(level.columnId)"
              :disabled="applying"
              :aria-label="`Sort ${index + 1} column`"
              class="min-w-32 flex-1"
              @update:model-value="level.columnId = $event ?? level.columnId"
            />
            <SimpleSelect
              :model-value="String(level.direction)"
              :options="directions"
              :disabled="applying"
              :aria-label="`Sort ${index + 1} direction`"
              class="w-36"
              @update:model-value="level.direction = Number($event ?? level.direction)"
            />
            <div class="flex items-center">
              <Button
                type="button"
                size="icon-sm"
                variant="ghost"
                :disabled="applying || !index"
                :aria-label="`Move sort ${index + 1} up`"
                @click="move(index, -1)"
              >
                <ArrowUp />
              </Button>
              <Button
                type="button"
                size="icon-sm"
                variant="ghost"
                :disabled="applying || index === levels.length - 1"
                :aria-label="`Move sort ${index + 1} down`"
                @click="move(index, 1)"
              >
                <ArrowDown />
              </Button>
              <Button
                type="button"
                size="icon-sm"
                variant="ghost"
                :disabled="applying"
                :aria-label="`Remove sort ${index + 1}`"
                @click="levels.splice(index, 1)"
              >
                <Trash2 />
              </Button>
            </div>
          </li>
        </ol>
        <Button
          type="button"
          size="sm"
          variant="outline"
          :disabled="applying || levels.length >= SORT_LIMIT || !available().length"
          @click="add"
        >
          <Plus /> Add column
        </Button>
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
            @click="emit('close')"
          >
            Cancel
          </Button>
          <Button
            type="submit"
            :disabled="applying"
          >
            {{ applying ? 'Applying…' : 'Apply sort' }}
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
