<script setup lang="ts">
import { onBeforeUnmount, ref } from 'vue'

import { errorMessage, tableClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import type { InternalRowSort, InternalTableView } from '@/gen/wormation/v1/table_pb'
import type { GridFilters } from '@/tables/gridFilters'

const props = defineProps<{ tableId: string; filters: GridFilters; sort: InternalRowSort[] }>()
const emit = defineEmits<{ close: []; saved: [view: InternalTableView] }>()
const name = ref('')
const error = ref('')
const saving = ref(false)
const abort = new AbortController()
onBeforeUnmount(() => abort.abort())

async function save() {
  if (saving.value || !name.value.trim()) return
  saving.value = true
  error.value = ''
  try {
    const tableId = props.tableId
    const options = { signal: abort.signal }
    const { view } = props.filters.kind === 'group'
      ? await tableClient.createFilterView({ tableId, name: name.value, filterGroup: props.filters.group, sort: props.sort }, options)
      : await tableClient.editView({
        tableId,
        change: { case: 'create', value: { name: name.value, filters: props.filters.filters, sort: props.sort } },
      }, options)
    if (view && !abort.signal.aborted) emit('saved', view)
  } catch (failure) {
    if (!abort.signal.aborted) error.value = errorMessage(failure)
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
    <DialogContent>
      <DialogHeader>
        <DialogTitle>Save as view</DialogTitle>
        <DialogDescription>Save the current filters and sort for everyone who can read this table.</DialogDescription>
      </DialogHeader>
      <form
        class="space-y-4"
        @submit.prevent="save"
      >
        <div class="space-y-1">
          <label
            for="table-view-name"
            class="text-sm font-medium"
          >View name</label>
          <Input
            id="table-view-name"
            v-model="name"
            maxlength="100"
            required
            :disabled="saving"
          />
        </div>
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
            type="submit"
            :disabled="saving || !name.trim()"
          >
            Save view
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
