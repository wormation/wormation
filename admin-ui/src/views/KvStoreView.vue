<script setup lang="ts">
import { Copy, Plus } from '@lucide/vue'
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { onBeforeRouteLeave } from 'vue-router'
import { toast } from 'vue-sonner'
import { errorMessage, kvClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { useConfirm } from '@/composables/useConfirm'
import type { KvMetadata } from '@/gen/wormation/v1/kv_pb'
import { encodeTypedValue } from '@/lib/typedValue'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const confirm = useConfirm()
const tenant = computed(() => auth.switchingTenant || auth.tenantContextStale ? undefined : auth.user?.tenantId)
const live = ref(false)
const mode = computed(() => live.value ? 'Live runs' : 'Test runs')
const prefix = ref('')
const rows = ref<KvMetadata[]>([])
const cursors = ref([''])
const next = ref('')
const loading = ref(false)
const listProblem = ref('')
const open = ref(false)
const saving = ref(false)
const dirty = ref(false)
const reading = ref(false)
const problem = ref('')
const key = ref('')
const original = ref<KvMetadata>()
const kind = ref('Text')
const text = ref('')
const expiry = ref('never')
const ttl = ref('3600')
const encoded = computed(() => encodeTypedValue(kind.value, text.value))
const bytes = computed(() => new TextEncoder().encode(encoded.value ?? text.value).length)
const invalid = computed(() => {
  if (!/^[\w][\w.:/-]{0,254}$/.test(key.value)) return 'Use 1–255 letters, digits or underscores. After the first character you can also use . : / -'
  if (encoded.value === undefined) return `Enter a valid ${kind.value.toLowerCase()} value.`
  if (bytes.value > 16384) return 'Value exceeds 16 KiB.'
  if (expiry.value === 'ttl' && (!/^\d+$/.test(ttl.value) || Number(ttl.value) < 1 || Number(ttl.value) > 31536000)) return 'Enter 1–31536000 whole seconds.'
  return ''
})
const date = (s: string) => s ? new Date(s).toLocaleString() : 'Never'
let listing: AbortController | undefined
let generation = 0

async function load(reset = false) {
  listing?.abort()
  if (reset) cursors.value = ['']
  rows.value = []
  next.value = ''
  listProblem.value = ''
  if (!tenant.value) return
  const { signal } = listing = new AbortController()
  loading.value = true
  try {
    const result = await kvClient.listKeys({ live: live.value, prefix: prefix.value, after: cursors.value.at(-1) }, { signal })
    if (signal.aborted) return
    rows.value = result.entries
    next.value = result.next
  } catch (e) {
    if (!signal.aborted) listProblem.value = errorMessage(e)
  } finally {
    if (!signal.aborted) loading.value = false
  }
}

function resetEditor() {
  generation++
  reading.value = saving.value = dirty.value = open.value = false
  key.value = text.value = problem.value = ''
  kind.value = 'Text'
  expiry.value = 'never'
  ttl.value = '3600'
  original.value = undefined
}
watch(tenant, () => {
  resetEditor()
  prefix.value = ''
  live.value = false
  void load(true)
}, { immediate: true })
watch(live, resetEditor)
watch([prefix, live], () => { void load(true) })
onBeforeUnmount(() => { listing?.abort(); generation++ })

async function discard() {
  return !saving.value && (!dirty.value || await confirm({ title: 'Discard changes?', message: `Discard edits to ${key.value || 'this key'} in ${mode.value}?`, confirmLabel: 'Discard' }))
}
onBeforeRouteLeave(discard)
async function close() {
  if (await discard()) resetEditor()
}
async function edit(name = '') {
  const previous = generation
  if (!await discard() || previous !== generation || !tenant.value) return
  resetEditor()
  open.value = true
  if (!name) return
  const current = generation
  reading.value = true
  key.value = name
  try {
    const result = await kvClient.getKey({ key: name, live: live.value })
    if (current !== generation) return
    if (!result.metadata) throw new Error('Key unavailable. Refresh the list.')
    const value: unknown = JSON.parse(result.valueJson)
    original.value = result.metadata
    kind.value = typeof value === 'string' ? 'Text' : typeof value === 'boolean' ? 'Boolean' : typeof value === 'number' ? 'Number' : value === null ? 'Null' : Array.isArray(value) ? 'Array' : 'Object'
    text.value = typeof value === 'string' ? value : JSON.stringify(value, null, 2)
    expiry.value = result.metadata.expiresAt ? 'keep' : 'never'
  } catch (e) {
    if (current === generation) problem.value = errorMessage(e)
  } finally {
    if (current === generation) reading.value = false
  }
}
async function save(remove = false) {
  const valueJson = encoded.value
  if (!auth.editor || !tenant.value || saving.value || reading.value || (!remove && (invalid.value || valueJson === undefined))) return
  const args = { key: key.value, live: live.value, revision: original.value?.revision ?? '' }
  const current = generation
  if (remove && (!args.revision || !await confirm({ title: 'Delete key?', message: `Delete ${args.key} from ${mode.value}?`, destructive: true, confirmLabel: 'Delete' }))) return
  if (current !== generation) return
  saving.value = true
  problem.value = ''
  try {
    if (remove) await kvClient.deleteKey(args)
    else await kvClient.setKey({ ...args, valueJson, preserveExpiry: expiry.value === 'keep', ttlSeconds: expiry.value === 'ttl' ? Number(ttl.value) : undefined })
    if (current !== generation) return
    resetEditor()
    toast.success(remove ? 'Key deleted' : 'Key saved')
    if (remove && rows.value.length === 1 && cursors.value.length > 1) cursors.value.pop()
    await load()
  } catch (e) {
    if (current === generation) problem.value = errorMessage(e)
  } finally {
    if (current === generation) saving.value = false
  }
}
async function copy(name: string) {
  try {
    await navigator.clipboard.writeText(`{{ kv('${name}') }}`)
    toast.success('Expression copied. It reads the executing flow’s mode.')
  } catch { toast.error('Clipboard access unavailable') }
}
</script>

<template>
  <section class="space-y-4 p-5">
    <header class="flex flex-wrap items-center justify-between gap-3">
      <div>
        <h1 class="text-2xl font-semibold">
          Key-Value Store
        </h1>
        <p class="text-sm text-muted-foreground">
          {{ auth.activeTenant?.name }} · Shared by {{ live ? 'triggered flows' : 'manual runs and previews' }}.
          {{ auth.editor ? 'Keep secrets in Credentials.' : 'Read-only access.' }}
        </p>
      </div>
      <Button
        v-if="auth.editor"
        @click="edit()"
      >
        <Plus /> New key
      </Button>
    </header>
    <div class="flex flex-wrap items-center gap-2">
      <div class="flex rounded-md border p-1">
        <Button
          v-for="option in [false, true]"
          :key="String(option)"
          :variant="live === option ? 'secondary' : 'ghost'"
          size="sm"
          :aria-pressed="live === option"
          @click="live = option"
        >
          {{ option ? 'Live runs' : 'Test runs' }}
        </Button>
      </div>
      <Input
        v-model="prefix"
        type="search"
        class="max-w-sm"
        aria-label="Key prefix"
        placeholder="Search by key prefix"
      />
      <Button
        variant="outline"
        @click="load()"
      >
        Refresh
      </Button>
    </div>
    <p
      v-if="listProblem"
      role="alert"
    >
      {{ listProblem }} <Button
        variant="outline"
        @click="load()"
      >
        Retry
      </Button>
    </p>
    <p
      v-else-if="loading"
      role="status"
    >
      Loading keys…
    </p>
    <p
      v-else-if="!rows.length"
      class="rounded-md border p-6 text-sm text-muted-foreground"
    >
      {{ prefix ? 'No matching keys.' : `No keys for ${mode} yet.` }}
    </p>
    <div
      v-else
      class="overflow-x-auto rounded-md border"
    >
      <table class="w-full text-left text-sm">
        <thead class="bg-muted">
          <tr><th>Key</th><th>Type</th><th>Size</th><th>Writer</th><th>Updated</th><th>Expires</th><th /></tr>
        </thead>
        <tbody>
          <tr
            v-for="row in rows"
            :key="row.key"
            class="border-t"
          >
            <td>
              <button
                class="max-w-xs text-left font-mono break-all hover:underline"
                @click="edit(row.key)"
              >
                {{ row.key }}
              </button>
            </td>
            <td>{{ row.kind }}</td><td>{{ row.bytes }} B</td><td>{{ row.writer }}</td><td>{{ date(row.updatedAt) }}</td><td>{{ date(row.expiresAt) }}</td>
            <td>
              <Button
                variant="ghost"
                size="sm"
                @click="copy(row.key)"
              >
                <Copy /> Copy expression
              </Button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <div
      v-if="next || cursors.length > 1"
      class="flex items-center gap-2"
    >
      <Button
        variant="outline"
        :disabled="loading || cursors.length === 1"
        @click="cursors.pop(); load()"
      >
        Previous
      </Button>
      Page {{ cursors.length }}
      <Button
        variant="outline"
        :disabled="loading || !next"
        @click="cursors.push(next); load()"
      >
        Next
      </Button>
    </div>
    <Dialog
      :open="open"
      @update:open="visible => { if (!visible) close() }"
    >
      <DialogContent class="max-h-[90vh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{{ original || reading ? 'Key details' : 'New key' }}</DialogTitle>
          <DialogDescription>{{ auth.activeTenant?.name }} · {{ mode }}. Changes affect subsequent reads immediately.</DialogDescription>
        </DialogHeader>
        <p
          v-if="problem"
          role="alert"
        >
          {{ problem }} <Button
            variant="outline"
            @click="edit(key)"
          >
            Reload
          </Button>
        </p>
        <p v-if="reading">
          Loading…
        </p>
        <form
          v-else-if="original || !problem || dirty"
          class="space-y-4"
          @submit.prevent="save()"
        >
          <fieldset
            :disabled="saving || !auth.editor"
            class="space-y-3"
            @input="dirty = true"
            @change="dirty = true"
          >
            <label>Key<Input
              v-model="key"
              :readonly="!!original"
              placeholder="orders.pageSize"
              maxlength="255"
            /></label>
            <label>Type
              <select
                v-model="kind"
                @change="text = kind === 'Boolean' ? 'false' : ''"
              >
                <option
                  v-for="item in ['Text','Number','Boolean','Null','Object','Array']"
                  :key="item"
                >{{ item }}</option>
              </select>
            </label>
            <label v-if="kind === 'Boolean'">Value<select v-model="text"><option>false</option><option>true</option></select></label>
            <label v-else-if="kind !== 'Null'">Value<textarea
              v-model="text"
              class="min-h-24 rounded-md border bg-background p-2 font-mono"
            /></label>
            <p class="text-xs text-muted-foreground">
              {{ bytes }} / 16384 bytes
            </p>
            <label>Expiry
              <select v-model="expiry">
                <option
                  v-if="original?.expiresAt"
                  value="keep"
                >Keep {{ date(original.expiresAt) }}</option>
                <option value="never">Never</option><option value="ttl">After a duration</option>
              </select>
            </label>
            <label v-if="expiry === 'ttl'">Seconds<Input
              v-model="ttl"
              inputmode="numeric"
            /></label>
            <p
              v-if="dirty && invalid"
              role="alert"
              class="text-sm text-destructive"
            >
              {{ invalid }}
            </p>
          </fieldset>
          <div class="flex gap-2">
            <Button
              v-if="original && auth.editor"
              variant="destructive"
              type="button"
              :disabled="saving"
              @click="save(true)"
            >
              Delete
            </Button>
            <Button
              type="button"
              variant="outline"
              class="ml-auto"
              @click="close()"
            >
              Close
            </Button>
            <Button
              v-if="auth.editor"
              type="submit"
              :disabled="saving || !!invalid"
            >
              Save
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  </section>
</template>

<style scoped>
th, td { padding: .6rem .8rem; }
label { display: grid; gap: .3rem; font-size: .875rem; }
select { background: var(--background); border: 1px solid var(--input); border-radius: var(--radius); padding: .5rem; }
</style>
