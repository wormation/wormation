<script setup lang="ts">
import { computed, ref, shallowRef } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, tableClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import type { InternalColumn, InternalTable, PreviewTableImportResponse } from '@/gen/wormation/v1/table_pb'

const props = defineProps<{ table: InternalTable; columns: InternalColumn[] }>()
const emit = defineEmits<{ close: []; imported: [] }>()
const delimiter = ref(',')
const mapping = ref<string[]>([])
const discovery = shallowRef<PreviewTableImportResponse>()
const preview = shallowRef<PreviewTableImportResponse>()
const busy = ref<'reading' | 'checking' | 'importing'>()
const error = ref('')
let csv = ''

const ready = computed(() => {
  const targets = mapping.value.filter(id => id !== 'ignore')
  return targets.length > 0 && targets.every(Boolean) && new Set(targets).size === targets.length
})

function source(targets: string[]) {
  return { tableId: props.table.id, revision: props.table.revision, csv, delimiter: delimiter.value, mapping: targets }
}

function invalidate() {
  preview.value = undefined
  error.value = ''
}

async function discover(file?: File) {
  invalidate()
  discovery.value = undefined
  mapping.value = []
  busy.value = 'reading'
  try {
    if (file) {
      csv = ''
      if (file.size > 10 * 1024 * 1024) throw new Error('Choose a CSV file up to 10 MiB.')
      csv = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(await file.arrayBuffer())
      if (!csv) throw new Error('Choose a file with headers and data.')
    }
    if (!csv) return
    discovery.value = await tableClient.previewTableImport({ source: source([]) })
    mapping.value = [...discovery.value.suggestions]
  } catch (failure) {
    error.value = failure instanceof TypeError ? 'Choose a UTF-8 encoded CSV file.' : errorMessage(failure)
  } finally {
    busy.value = undefined
  }
}

function selectFile(event: Event) {
  if (!(event.target instanceof HTMLInputElement)) return
  csv = ''
  void discover(event.target.files?.[0])
}

async function check() {
  if (!ready.value || busy.value) return
  invalidate()
  busy.value = 'checking'
  try {
    preview.value = await tableClient.previewTableImport({ source: source(mapping.value) })
  } catch (failure) {
    error.value = errorMessage(failure)
  } finally {
    busy.value = undefined
  }
}

async function save() {
  if (busy.value || !preview.value || preview.value.errors.length || !ready.value) return
  busy.value = 'importing'
  try {
    const { count } = await tableClient.importTableRows({ source: source(mapping.value) })
    toast.success(`Imported ${count} rows into ${props.table.name}`, { description: 'Active filters may hide imported rows.' })
    emit('imported')
    emit('close')
  } catch (failure) {
    invalidate()
    error.value = `${errorMessage(failure)} Check the table before retrying to avoid duplicate rows.`
  } finally {
    busy.value = undefined
  }
}
</script>

<template>
  <Dialog
    :open="true"
    @update:open="open => { if (!open && !busy) emit('close') }"
  >
    <DialogContent class="max-h-[90dvh] overflow-y-auto sm:max-w-3xl">
      <DialogHeader>
        <DialogTitle>Import CSV into {{ table.name }}</DialogTitle>
        <DialogDescription>
          Rows are appended across all environments. Importing the same file again creates duplicates.
        </DialogDescription>
      </DialogHeader>
      <fieldset
        :disabled="!!busy"
        class="min-w-0 space-y-4 text-sm"
      >
        <div class="flex flex-wrap gap-3">
          <label class="min-w-0 flex-1 space-y-1">
            CSV file
            <input
              type="file"
              accept=".csv,text/csv"
              class="block w-full rounded-md border p-2 file:mr-3 file:font-medium"
              @change="selectFile"
            >
          </label>
          <label class="space-y-1">
            Delimiter
            <select
              v-model="delimiter"
              class="block rounded-md border bg-background p-2"
              @change="discover()"
            >
              <option value=",">Comma</option>
              <option value=";">Semicolon</option>
              <option :value="'\t'">Tab</option>
            </select>
          </label>
        </div>
        <p class="text-muted-foreground">
          UTF-8 with headers · Up to 10,000 rows, 64 columns and 10 MiB
        </p>
        <template v-if="discovery">
          <div class="max-h-60 overflow-auto rounded-md border">
            <table class="w-full text-left">
              <thead class="sticky top-0 bg-muted">
                <tr>
                  <th class="p-2">
                    CSV header
                  </th><th>First record</th><th>Destination</th>
                </tr>
              </thead>
              <tbody>
                <tr
                  v-for="(header, i) in discovery.headers"
                  :key="header"
                  class="border-t"
                >
                  <th class="max-w-48 break-words p-2 font-medium">
                    {{ header }}
                  </th>
                  <td class="max-w-48 truncate pr-2">
                    {{ discovery.samples[0]?.cells[i] || '—' }}
                  </td>
                  <td class="py-1 pr-2">
                    <select
                      v-model="mapping[i]"
                      :aria-label="`Destination for ${header}`"
                      class="w-full max-w-60 rounded-md border bg-background p-1.5"
                      @change="invalidate"
                    >
                      <option
                        value=""
                        disabled
                      >
                        Choose column
                      </option>
                      <option value="ignore">
                        Ignore
                      </option>
                      <option
                        v-for="column in columns"
                        :key="column.id"
                        :value="column.id"
                      >
                        {{ column.spec?.name }} ({{ column.key }})
                      </option>
                    </select>
                  </td>
                </tr>
              </tbody>
            </table>
          </div>
          <p v-if="!ready">
            Choose a different destination for each field or select Ignore. Map at least one field.
          </p>
          <p v-else>
            {{ discovery.count }} records · {{ mapping.filter(id => id === 'ignore').length }} ignored columns
          </p>
        </template>
        <template v-if="preview">
          <div
            v-if="preview.errors.length"
            role="alert"
            class="max-h-40 overflow-auto text-destructive"
          >
            <p
              v-for="(message, index) in preview.errors"
              :key="index"
            >
              {{ message }}
            </p>
            <p v-if="preview.truncated">
              Showing the first 20 errors. Correct them and preview again.
            </p>
          </div>
          <div
            v-else
            class="max-h-60 overflow-auto rounded-md border"
          >
            <table class="w-full text-left">
              <caption class="p-2 text-left">
                First {{ preview.samples.length }} converted rows · — means empty
              </caption>
              <thead class="bg-muted">
                <tr>
                  <template
                    v-for="(id, i) in mapping"
                    :key="i"
                  >
                    <th
                      v-if="id !== 'ignore'"
                      class="p-2"
                    >
                      {{ columns.find(column => column.id === id)?.spec?.name }}
                    </th>
                  </template>
                </tr>
              </thead>
              <tbody>
                <tr
                  v-for="(row, index) in preview.samples"
                  :key="index"
                  class="border-t"
                >
                  <template
                    v-for="(cell, i) in row.cells"
                    :key="i"
                  >
                    <td
                      v-if="mapping[i] !== 'ignore'"
                      class="whitespace-pre p-2"
                    >
                      {{ cell || '—' }}
                    </td>
                  </template>
                </tr>
              </tbody>
            </table>
          </div>
        </template>
      </fieldset>
      <p
        v-if="error"
        role="alert"
        class="text-sm text-destructive"
      >
        {{ error }}
      </p>
      <DialogFooter>
        <Button
          variant="outline"
          :disabled="!!busy"
          @click="emit('close')"
        >
          Cancel
        </Button>
        <Button
          v-if="preview && !preview.errors.length"
          :disabled="!!busy"
          @click="save"
        >
          {{ busy ? 'Importing…' : `Import ${preview.count} rows` }}
        </Button>
        <Button
          v-else
          :disabled="!!busy || !ready"
          @click="check"
        >
          {{ busy ? 'Checking…' : 'Preview' }}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
