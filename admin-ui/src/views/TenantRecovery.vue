<script setup lang="ts">
import { nextTick, onMounted, onUnmounted, ref, shallowRef } from 'vue'
import type { PreviewTenantDeletionResponse, RecoveryOperation } from '@/gen/wormation/v1/team_pb'
import { useAuthStore } from '@/stores/auth'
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
const approveLegacyKv = ref(false)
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
  if (busy.value || operation.value || deletion.value) return
  selected.value = tenant
  error.value = ''
  panel.value?.scrollIntoView({ block: 'center' })
  panel.value?.focus({ preventScroll: true })
}
const auth = useAuthStore()
const deletion = shallowRef<{tenantId: string, info: PreviewTenantDeletionResponse, op?: RecoveryOperation}>()
const typedSlug = ref('')
const cancelButton = ref<HTMLButtonElement>()
const confirming = ref(false)
function reviewDeletion(tenantId: string, pending?: RecoveryOperation) {
  if (operation.value || selected.value || deletion.value) return
  void run(async () => {
    const info = await teamClient.previewTenantDeletion({tenantId}, options)
    typedSlug.value = ''
    deletion.value = { tenantId, info }
    panel.value?.scrollIntoView({block:'center'})
    if (pending) await waitForDeletion(pending)
    await nextTick()
    cancelButton.value?.focus()
  })
}
async function prepareDeletion() {
  if (!deletion.value) return
  const { operation: op } = await teamClient.prepareTenantDeletion({ tenantId: deletion.value.tenantId }, options)
  if (!op) throw new Error('Deletion preparation failed.')
  await waitForDeletion(op)
}
async function waitForDeletion(initial: RecoveryOperation) {
  operation.value = initial.id
  if (cancelled) return cancel()
  let op = initial
  while (op.phase === 'capturing') {
    status.value = 'Writes paused. Saving and verifying a fresh recovery point…'
    await new Promise(resolve => setTimeout(resolve, 1000))
    if (cancelled) return
    const result = await teamClient.getRecoveryOperation({ id: op.id }, options)
    if (cancelled) return
    if (!result.operation) throw new Error('Preparation status unavailable.')
    op = result.operation
  }
  status.value = ''
  if (op.phase !== 'ready' || (!op.skipBackup && !op.receipt)) {
    await cancel()
    error.value = 'Preparation failed or expired. Check storage and start again.'
    return
  }
  const info = await teamClient.previewTenantDeletion({tenantId: op.deletionTarget}, options)
  if (cancelled) return
  deletion.value = { tenantId: op.deletionTarget, info, op }
  typedSlug.value = ''
  await nextTick()
  cancelButton.value?.focus()
}
function downloadReceipt() {
  const receipt = deletion.value?.op?.receipt
  if (receipt) void run(() => download(receipt))
}
async function confirmDeletion() {
  const current = deletion.value
  if (!current?.op || typedSlug.value !== current.info.slug || current.info.blocker) return
  confirming.value = true
  try {
    const { tenantId } = await teamClient.confirmTenantDeletion({ id: current.op.id, tenantId: current.tenantId, slug: typedSlug.value, sha256: current.op.receipt?.sha256 ?? '' }, { ...options, timeoutMs: 600_000 })
    auth.tenants = auth.tenants.filter(t => t.id !== tenantId)
    deletion.value = undefined
    operation.value = ''
    typedSlug.value = ''
    status.value = 'Tenant permanently deleted.'
    emit('restored')
    await load()
  } finally { confirming.value = false }
}
defineExpose({ select, reviewDeletion, busy })
async function cancel() {
  cancelled = true
  const id = operation.value
  if (id) {
    try { await teamClient.cancelRecoveryOperation({ id }) }
    catch (e) { error.value = errorMessage(e) }
  }
  operation.value = ''
  deletion.value = undefined
  typedSlug.value = ''
  if (id) await load().catch(e => { error.value = errorMessage(e) })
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
  approveLegacyKv.value = false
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
  await teamClient.confirmTenantRestore({ id: operation.value, confirmation: review.confirmation, approveLegacyKv: approveLegacyKv.value }, { ...options, timeoutMs: 900_000 })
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
        :disabled="busy || !!operation || !!selected || !!deletion || !catalog?.recoveryKeyId"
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
      v-if="deletion"
      class="space-y-3 border-l-2 border-destructive pl-3"
    >
      <strong>Delete {{ deletion.info.name }} ({{ deletion.info.slug }})?</strong>
      <p class="break-all">
        {{ deletion.tenantId }}
      </p>
      <p>{{ deletion.info.members }} members · {{ deletion.info.credentials }} credentials · {{ deletion.info.flows }} flows · {{ deletion.info.runs }} runs · {{ deletion.info.binaryBytes.toLocaleString() }} binary bytes</p>
      <p>Preparation pauses writes and rejects incoming events. Deletion is permanent. External actions cannot be undone. Download a verified backup within seven days to restore as a new tenant.</p>
      <p
        v-if="deletion.info.blocker"
        role="alert"
      >
        {{ deletion.info.blocker }}
      </p>
      <template v-if="deletion.op">
        <p
          v-if="deletion.op.skipBackup"
          class="font-medium"
        >
          No backup: this tenant has no credentials or flows. All tables, settings and other data will be permanently lost.
        </p>
        <template v-else-if="deletion.op.receipt">
          <p class="break-all">
            Verified {{ deletion.op.receipt.archiveId }} · {{ new Date(deletion.op.receipt.createdAt).toLocaleString() }} · {{ deletion.op.receipt.size.toLocaleString() }} bytes · retained until {{ new Date(deletion.op.receipt.retainUntil).toLocaleString() }} · SHA-256: {{ deletion.op.receipt.sha256 }}
          </p>
          <Button
            size="sm"
            variant="outline"
            :disabled="busy"
            @click="downloadReceipt"
          >
            Download backup
          </Button>
        </template>
        <p>Confirmation expires {{ new Date(deletion.op.expiresAt).toLocaleString() }}.</p>
        <label>Type {{ deletion.info.slug }} to confirm<Input
          v-model="typedSlug"
          class="max-w-xs"
          autocomplete="off"
          @keydown.enter.prevent
        /></label>
      </template>
      <div class="flex gap-2">
        <button
          ref="cancelButton"
          type="button"
          class="rounded-md border px-3 py-1"
          :disabled="confirming"
          @click="cancel"
        >
          Cancel
        </button>
        <Button
          v-if="!deletion.op"
          size="sm"
          :disabled="busy || !!operation || !!deletion.info.blocker"
          @click="run(prepareDeletion)"
        >
          Prepare deletion
        </Button>
        <Button
          v-else
          type="button"
          size="sm"
          variant="destructive"
          :disabled="busy || !!deletion.info.blocker || typedSlug !== deletion.info.slug"
          @click="run(confirmDeletion)"
        >
          Permanently delete tenant
        </Button>
      </div>
    </div>
    <template v-else>
      <Button
        v-for="op in catalog?.pendingDeletions"
        :key="op.id"
        variant="outline"
        size="sm"
        :disabled="busy || !!operation || !!selected"
        @click="reviewDeletion(op.deletionTarget, op)"
      >
        Resume deletion · {{ op.deletionTarget }}
      </Button>
    </template>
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
      <div v-if="preview.legacyKvReview.length">
        <p>Manual and triggered runs will share these keys.</p>
        <ul class="max-h-48 overflow-auto break-all">
          <li
            v-for="decision in preview.legacyKvReview"
            :key="decision"
          >
            {{ decision }}
          </li>
        </ul>
        <label><input
          v-model="approveLegacyKv"
          type="checkbox"
          :disabled="busy"
        > I approve these KV Store changes.</label>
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
        :disabled="busy || (!!preview.legacyKvReview.length && !approveLegacyKv)"
        @click="run(restore)"
      >
        Restore as new tenant
      </Button>
    </div>
    <Button
      v-if="!deletion && (operation || selected)"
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
