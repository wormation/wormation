<script setup lang="ts">
import { onMounted, onUnmounted, ref, shallowRef } from 'vue'
import { sha256 } from '@noble/hashes/sha2.js'
import { bytesToHex } from '@noble/hashes/utils.js'
import { errorMessage, teamClient } from '@/api/client'
import type { InstallationTenant, ListTenantBackupsResponse, TenantBackup, ValidateTenantBackupResponse } from '@/gen/wormation/v1/team_pb'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'

const emit = defineEmits<{ restored: [] }>()
const panel = ref<HTMLElement>()
const catalog = shallowRef<ListTenantBackupsResponse>()
const selected = shallowRef<InstallationTenant>()
const preview = shallowRef<ValidateTenantBackupResponse>()
const busy = ref(false)
const status = ref('')
const error = ref('')
const operation = ref('')
const slug = ref('')
const name = ref('')
const reviewed = ref('')
const picker = ref<HTMLInputElement>()
let cancelled = false
const controller = new AbortController()
const options = { signal: controller.signal }

async function load() {
  catalog.value = await teamClient.listTenantBackups({}, options)
}
async function run(action: () => Promise<void>) {
  if (busy.value) return
  busy.value = true
  cancelled = false
  error.value = ''
  status.value = ''
  try { await action() }
  catch (e) {
    status.value = ''
    if (!cancelled) error.value = errorMessage(e)
  } finally { busy.value = false }
}
function select(tenant: InstallationTenant) {
  if (busy.value || operation.value) return
  selected.value = tenant
  error.value = ''
  panel.value?.scrollIntoView({ block: 'center' })
  panel.value?.focus({ preventScroll: true })
}
defineExpose({ select, busy })
async function cancel() {
  cancelled = true
  const id = operation.value
  if (id) {
    try { await teamClient.cancelRecoveryOperation({ id }) }
    catch (e) { error.value = errorMessage(e) }
  }
  operation.value = ''
  preview.value = undefined
  selected.value = undefined
  status.value = ''
}
async function backup() {
  if (!selected.value) return
  status.value = 'Waiting for writes to finish…'
  let { operation: op } = await teamClient.startTenantBackup({ tenantId: selected.value.id }, options)
  if (!op) throw new Error('Backup did not start.')
  operation.value = op.id
  if (cancelled) return cancel()
  while (op.phase === 'capturing') {
    status.value = 'Saving and verifying the encrypted backup…'
    await new Promise(resolve => setTimeout(resolve, 1000))
    if (cancelled) return
    const result = await teamClient.getRecoveryOperation({ id: op.id }, options)
    if (cancelled) return
    if (!result.operation) throw new Error('Backup status unavailable.')
    op = result.operation
  }
  operation.value = ''
  if (op.phase !== 'completed') throw new Error(`Backup ${op.phase}. Check storage and retry.`)
  selected.value = undefined
  status.value = 'Backup verified. Tenant writes have resumed.'
  await load()
}
async function validate() {
  status.value = 'Verifying the archive and checking the destination…'
  const result = await teamClient.validateTenantBackup({ id: operation.value, name: name.value, slug: slug.value }, { ...options, timeoutMs: 900_000 })
  if (cancelled) return
  preview.value = result
  name.value = result.name
  slug.value = result.slug
  status.value = ''
}
async function upload(file: File) {
  const limits = catalog.value
  if (!limits || !limits.chunkBytes || !file.size || BigInt(file.size) > limits.maxBytes) throw new Error('Select a nonempty backup within the upload limit.')
  name.value = slug.value = ''
  for (let offset = 0; offset < file.size; offset += limits.chunkBytes) {
    if (cancelled) return
    status.value = `Uploading ${Math.floor(100 * offset / file.size)}%`
    const data = new Uint8Array(await file.slice(offset, offset + limits.chunkBytes).arrayBuffer())
    const result = await teamClient.uploadTenantBackup({ id: operation.value, offset: BigInt(offset), data }, options)
    if (result.operation?.received !== BigInt(offset + data.length)) throw new Error('Upload interrupted. Cancel and select the file again.')
    operation.value = result.operation.id
    if (cancelled) return cancel()
  }
  await validate()
}
function choose() {
  const file = picker.value?.files?.[0]
  if (picker.value) picker.value.value = ''
  if (file) void run(() => upload(file))
}
async function restore() {
  const review = preview.value
  if (!review?.confirmation || name.value !== review.name || slug.value !== review.slug) return
  status.value = 'Restoring into a new, inactive tenant…'
  await teamClient.confirmTenantRestore({ id: operation.value, confirmation: review.confirmation }, { ...options, timeoutMs: 900_000 })
  preview.value = undefined
  operation.value = ''
  status.value = 'Restored. Execution is disabled until you complete the recovery review.'
  emit('restored')
  await load()
}
async function download(item: TenantBackup) {
  const filename = `${item.slug}-${new Date(item.createdAt).toISOString().replaceAll(':', '-')}-${item.archiveId}.wormation-backup`
  const browser: Window & { showSaveFilePicker?: (opts: { suggestedName: string }) => Promise<FileSystemFileHandle> } = window
  const target = await browser.showSaveFilePicker?.({ suggestedName: filename })
  if (!target && item.size > 128n * 1024n * 1024n) throw new Error('Use a browser with a file save picker for backups over 128 MiB.')
  const sink = await target?.createWritable()
  const parts: BlobPart[] = []
  const hash = sha256.create()
  try {
    for (let offset = 0n; offset < item.size;) {
      status.value = `Downloading ${100n * offset / item.size}%`
      const chunk = await teamClient.downloadTenantBackup({ archiveId: item.archiveId, offset }, options)
      if (!chunk.data.length || chunk.nextOffset !== offset + BigInt(chunk.data.length) || chunk.nextOffset > item.size) throw new Error('Incomplete backup download.')
      hash.update(chunk.data)
      if (sink) await sink.write(chunk.data.slice())
      else parts.push(chunk.data.slice())
      offset = chunk.nextOffset
    }
    if (bytesToHex(hash.digest()) !== item.sha256) throw new Error('Backup checksum mismatch. Download again.')
    if (sink) await sink.close()
    else {
      const link = document.createElement('a')
      link.href = URL.createObjectURL(new Blob(parts))
      link.download = filename
      link.click()
      setTimeout(() => URL.revokeObjectURL(link.href), 60_000)
    }
    status.value = 'Download checksum verified.'
  } catch (e) {
    await sink?.abort()
    throw e
  }
}
async function activate(tenantId: string) {
  await teamClient.activateRestoredTenant({ tenantId, reviewedSlug: reviewed.value }, options)
  reviewed.value = ''
  status.value = 'Execution enabled. Republish reviewed flows to register new endpoints.'
  await load()
}
onMounted(() => run(load))
onUnmounted(() => controller.abort())
</script>

<template>
  <section
    ref="panel"
    tabindex="-1"
    aria-label="Tenant recovery"
    class="space-y-3 rounded-lg border p-4 text-sm"
  >
    <div class="flex flex-wrap items-center justify-between gap-2">
      <h2 class="font-semibold">
        Backups
      </h2>
      <input
        ref="picker"
        hidden
        type="file"
        accept=".wormation-backup"
        @change="choose"
      >
      <Button
        size="sm"
        variant="outline"
        :disabled="busy || !!operation || !!selected || !catalog?.recoveryKeyId"
        @click="picker?.click()"
      >
        Restore from file
      </Button>
    </div>
    <p
      v-if="catalog?.recoveryKeyId"
      class="text-muted-foreground"
    >
      Server copies expire after {{ catalog.retentionDays }} days. Store recovery and credential keys separately.
      Upload limit: {{ Number(catalog.maxBytes) / 2 ** 30 }} GiB.
    </p>
    <p v-else-if="catalog">
      Configure private backup storage and a recovery key on the server.
    </p>
    <div
      v-if="selected"
      class="space-y-2 border-l-2 border-primary pl-3"
    >
      <strong>Back up {{ selected.name }}?</strong>
      <p>Writes pause during verification. The file includes flows, tables, history, plugins and encrypted credentials. It excludes user accounts, sessions and live jobs.</p>
      <p class="break-all">
        Recovery key: {{ catalog?.recoveryKeyId }}
      </p>
      <Button
        size="sm"
        :disabled="busy || !catalog?.recoveryKeyId || !!operation"
        @click="run(backup)"
      >
        Start backup
      </Button>
    </div>
    <p
      v-if="status"
      role="status"
    >
      {{ status }}
    </p>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <div
      v-if="preview?.backup"
      class="space-y-3"
    >
      <h3 class="font-medium">
        Restore {{ preview.backup.slug }} from {{ new Date(preview.backup.createdAt).toLocaleString() }}
      </h3>
      <p>Wormation {{ preview.backup.release }} · Initial owner: {{ preview.owner }}</p>
      <details>
        <summary>Archive contents and key IDs</summary>
        <p class="break-all">
          Recovery: {{ preview.backup.recoveryKeyId }}. Credentials: {{ preview.backup.credentialKeys.join(', ') || 'None' }}
        </p>
        <ul class="columns-2">
          <li
            v-for="(count, entry) in preview.backup.counts"
            :key="entry"
          >
            {{ entry }}: {{ count }}
          </li>
        </ul>
      </details>
      <p
        v-for="warning in preview.warnings"
        :key="warning"
      >
        {{ warning }}
      </p>
      <div class="flex flex-wrap gap-3">
        <label>Name<Input
          v-model="name"
          :disabled="busy"
        /></label>
        <label>Slug<Input
          v-model="slug"
          :disabled="busy"
        /></label>
      </div>
      <Button
        v-if="!preview.confirmation || name !== preview.name || slug !== preview.slug"
        :disabled="busy"
        @click="run(validate)"
      >
        Validate destination
      </Button>
      <Button
        v-else
        :disabled="busy"
        @click="run(restore)"
      >
        Restore as new tenant
      </Button>
    </div>
    <Button
      v-if="operation || selected"
      size="sm"
      variant="outline"
      :disabled="busy && !!preview"
      @click="cancel"
    >
      Cancel
    </Button>
    <div
      v-for="review in catalog?.reviews"
      :key="review.tenantId"
      class="space-y-2 border-t pt-3"
    >
      <strong>{{ review.slug }} · Execution disabled</strong>
      <p>Review {{ review.memberships }} membership mappings and {{ review.triggers }} triggers. Reinvite approved users and check credentials, plugins and external destinations. Triggers must be republished.</p>
      <p
        v-if="review.pendingKeys.length"
        class="break-all"
      >
        Waiting for worker keys: {{ review.pendingKeys.join(', ') }}
      </p>
      <template v-else>
        <label>After review, type {{ review.slug }}<Input
          v-model="reviewed"
          class="max-w-xs"
        /></label>
        <Button
          size="sm"
          :disabled="busy || reviewed !== review.slug"
          @click="run(() => activate(review.tenantId))"
        >
          Enable execution
        </Button>
      </template>
    </div>
    <Button
      v-if="catalog?.reviews.length || error"
      size="sm"
      variant="outline"
      :disabled="busy"
      @click="run(load)"
    >
      Refresh backups
    </Button>
    <div
      v-for="item in catalog?.backups"
      :key="item.archiveId"
      class="flex flex-wrap items-center justify-between gap-3 border-t pt-3"
    >
      <div class="min-w-0 flex-1">
        <strong>{{ item.slug }}</strong> · {{ new Date(item.createdAt).toLocaleString() }} · {{ item.size.toLocaleString() }} bytes
        <p class="text-muted-foreground">
          Expires {{ new Date(item.retainUntil).toLocaleString() }}
        </p>
        <p class="break-all text-xs">
          SHA-256: {{ item.sha256 }}
        </p>
      </div>
      <Button
        size="sm"
        variant="outline"
        :disabled="busy"
        @click="run(() => download(item))"
      >
        Download backup
      </Button>
    </div>
  </section>
</template>
