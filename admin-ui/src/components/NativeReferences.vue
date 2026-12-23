<script setup lang="ts">
import { onUnmounted, ref, shallowRef } from 'vue'
import { errorMessage, flowClient } from '@/api/client'
import type { ListNativeReferencesResponse } from '@/gen/wormation/v1/flow_pb'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'

const open = ref(false)
const page = shallowRef<ListNativeReferencesResponse>()
const busy = ref(false)
const failure = ref('')
const documents = ref(0)
const blockers = ref(0)
const incomplete = ref(0)
const pins = ref(0)
let request: AbortController | undefined
onUnmounted(() => request?.abort())

async function load(cursor = '') {
  request?.abort()
  request = new AbortController()
  const { signal } = request
  busy.value = true
  failure.value = ''
  open.value = true
  if (!cursor) {
    page.value = undefined
    documents.value = blockers.value = incomplete.value = pins.value = 0
  }
  try {
    do {
      const result = await flowClient.listNativeReferences({ cursor }, { signal })
      if (signal.aborted) return
      documents.value += result.documents
      for (const row of result.references) {
        if (row.status === 'blocked') blockers.value++
        else if (row.status === 'artifact') pins.value++
        else incomplete.value++
      }
      page.value = result
      cursor = result.nextCursor
    } while (cursor && !page.value.references.length)
  } catch (error) {
    if (!signal.aborted) failure.value = errorMessage(error)
  } finally {
    if (!signal.aborted) busy.value = false
  }
}

function close() {
  request?.abort()
  open.value = false
}
</script>

<template>
  <Button
    variant="outline"
    @click="load()"
  >
    Native integrations
  </Button>
  <Dialog
    :open="open"
    @update:open="close"
  >
    <DialogContent class="max-h-[85vh] overflow-y-auto sm:max-w-3xl">
      <DialogHeader>
        <DialogTitle>Native integrations</DialogTitle>
        <DialogDescription>
          Review saved nodes in this tenant. Changing a draft leaves publications,
          restorable versions, package releases and run snapshots unchanged.
          Copies with removed native actions cannot run on this version.
        </DialogDescription>
      </DialogHeader>
      <p
        role="status"
        class="text-sm"
      >
        {{ failure ? 'Scan stopped' : busy || page?.nextCursor ? 'Scan in progress' : 'Scan complete' }} ·
        {{ documents }} documents · {{ blockers }} blockers · {{ incomplete }} incomplete · {{ pins }} plugin pins
      </p>
      <p
        v-if="failure"
        role="alert"
        class="text-sm text-destructive"
      >
        Scan incomplete: {{ failure }}
      </p>
      <ul class="divide-y text-sm">
        <li
          v-for="row in page?.references"
          :key="[row.source, row.objectId, row.revision, row.member, row.nodeId].join(':')"
          class="space-y-1 py-3 wrap-anywhere"
        >
          <strong>{{ row.kind || 'Incomplete reference' }}</strong>
          <span v-if="row.behavior"> v{{ row.behavior }} {{ row.implicit ? '(implicit)' : '(explicit)' }}</span>
          · {{ row.status }}
          <p class="font-mono text-xs text-muted-foreground">
            {{ row.source }} {{ row.objectId }}
            <span v-if="row.revision"> · revision {{ row.revision }}</span>
            <span v-if="row.member"> · member {{ row.member }}</span>
            <span v-if="row.nodeId"> · node {{ row.nodeId }}</span>
          </p>
          <p>{{ row.action }}</p>
          <RouterLink
            v-if="row.editable"
            :to="{ name: 'flow', params: { id: row.objectId }, query: { focusNode: row.nodeId } }"
            class="text-primary underline"
          >
            Review replacement
          </RouterLink>
        </li>
      </ul>
      <div class="flex justify-end gap-2">
        <Button
          variant="outline"
          :disabled="busy"
          @click="load()"
        >
          Scan again
        </Button>
        <Button
          v-if="page?.nextCursor && !failure"
          :disabled="busy"
          @click="load(page.nextCursor)"
        >
          Next references
        </Button>
      </div>
    </DialogContent>
  </Dialog>
</template>
