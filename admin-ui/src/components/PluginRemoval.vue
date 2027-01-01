<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { errorMessage, pluginClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import {
  PluginRemovalCredential_Reason as Reason, type InspectPluginRemovalResponse,
  type PluginRemovalCredential, type PluginVersion, type PluginReuseTarget,
} from '@/gen/wormation/v1/plugin_pb'

const props = defineProps<{ plugin: PluginVersion; installed: PluginVersion[]; unusedOnly?: boolean }>()
const emit = defineEmits<{ close: []; removed: []; manage: [plugin: PluginVersion]; reload: [] }>()
const installation = defineModel<string>('installation', { required: true })
const identity = { package: props.plugin.package, version: props.plugin.version }
const pin = { ...identity, digest: props.plugin.digest }
const name = `${identity.package} ${identity.version}`
const check = ref<InspectPluginRemovalResponse>()
const rows = ref<PluginRemovalCredential[]>([])
const next = ref('')
const workers = ref(false)
const loading = ref(false)
const deleting = ref(false)
const failure = ref('')
const detailError = ref('')
const changed = ref(false)
let generation = 0
const groups = computed(() => {
  const c = check.value
  if (!c) return []
  function group(count: bigint, label: string, action: string) {
    return { count, title: `${count} ${label}${count === 1n ? '' : 's'}`, action }
  }
  return [
    group(c.draftNodes, 'draft node', 'Replace or remove these nodes in the draft.'),
    group(c.publishedNodes, 'published node', 'Publish the updated flows.'),
    group(c.packageNodes, 'package node', 'Retire package releases that use this version.'),
    { count: c.pendingNodes, title: `${c.pendingNodes} ${c.pendingNodes === 1n ? 'node' : 'nodes'} in unfinished runs`, action: 'Wait for the runs to finish or cancel them.' },
    group(c.dependentPackages, 'dependent plugin version', 'Remove those consumers first.'),
    group(c.dependentCredentials, 'saved credential', props.plugin.credentialProvider
      ? 'Sharing with a consumer does not transfer ownership. Review the accounts and remove dependent consumers before retiring this provider.'
      : 'Review usage before deleting an account, or share it with another compatible enabled version.'),
  ].filter(g => g.count)
})
const blocked = computed(() => groups.value.length > 0)
const draftsOnly = computed(() => !props.unusedOnly && !!check.value?.draftNodes && groups.value.length === 1)
const historyAccepted = ref(false)
const needsAcknowledgement = computed(() => props.unusedOnly && !!check.value?.historicalNodes && !historyAccepted.value)
const acceptMissingNodes = ref(false)
function stale() {
  changed.value = true
  check.value = undefined
  rows.value = []
  failure.value = 'Installation changed. Reload plugins before continuing.'
}
function manage(target: PluginReuseTarget) {
  const plugin = props.installed.find(p => p.package === target.package && p.version === target.version && p.digest === target.digest)
  if (plugin) emit('manage', plugin)
  else stale()
}
async function details() {
  if (!check.value) return
  const current = generation
  loading.value = true
  detailError.value = ''
  try {
    const page = await pluginClient.listPluginRemovalCredentials({ ...pin, installation: check.value.installation, after: next.value })
    if (generation !== current) return
    workers.value = page.workersReady
    rows.value.push(...page.credentials)
    next.value = page.next
    if (!page.credentials.length) detailError.value = 'The list has changed. Check again.'
  } catch (err) {
    if (generation !== current) return
    const code = ConnectError.from(err).code
    if (code === Code.FailedPrecondition) return stale()
    detailError.value = code === Code.PermissionDenied ? 'Credential read permission is required to review the accounts.'
      : code === Code.Unimplemented ? 'Update the server to see individual accounts.' : 'Could not load accounts. Check again to retry.'
  } finally {
    if (generation === current) loading.value = false
  }
}
async function inspect() {
  const current = ++generation
  acceptMissingNodes.value = false
  historyAccepted.value = false
  check.value = undefined
  rows.value = []
  next.value = detailError.value = failure.value = ''
  loading.value = false
  try {
    const result = await pluginClient.inspectPluginRemoval(pin)
    if (generation !== current) return
    if (!result.installation || (installation.value && installation.value !== result.installation)) return stale()
    installation.value = result.installation
    check.value = result
    if (result.dependentCredentials) await details()
  } catch (err) {
    if (generation !== current) return
    if (ConnectError.from(err).code === Code.FailedPrecondition) return stale()
    failure.value = errorMessage(err)
  }
}
async function remove() {
  if (!check.value || deleting.value || failure.value || needsAcknowledgement.value) return
  if (blocked.value && !(draftsOnly.value && acceptMissingNodes.value)) return
  deleting.value = true
  try {
    await pluginClient.deletePlugin({
      ...identity, installation: installation.value, acknowledgeHistory: check.value.historicalNodes > 0n,
      forceDraftNodes: props.unusedOnly ? 0n : check.value.draftNodes,
    })
    emit('removed')
  } catch (err) {
    await inspect()
    if (check.value && (!blocked.value || draftsOnly.value)) failure.value = errorMessage(err)
  } finally {
    deleting.value = false
  }
}
onMounted(inspect)
onUnmounted(() => generation++)
</script>

<template>
  <Dialog
    open
    @update:open="value => { if (!value && !deleting) emit('close') }"
  >
    <DialogContent
      :show-close-button="false"
      class="flex max-h-[90dvh] flex-col overflow-hidden"
    >
      <DialogHeader class="pr-6 text-left">
        <DialogTitle class="wrap-anywhere">
          {{ blocked && !draftsOnly ? 'Cannot remove' : 'Remove' }} {{ name }}
        </DialogTitle>
        <DialogDescription aria-live="polite">
          {{ failure || (!check ? 'Checking usage…' : draftsOnly ? 'Only drafts use this version. Force removal deletes the plugin and its grants but keeps the drafts unchanged.' : blocked ? 'Resolve these dependencies and check again.' : 'Remove this version and its grants? No current nodes use this version.') }}
        </DialogDescription>
      </DialogHeader>
      <div class="min-h-0 space-y-3 overflow-y-auto text-sm wrap-anywhere">
        <p
          v-if="unusedOnly"
          class="font-mono text-xs"
        >
          SHA-256: {{ pin.digest }}
        </p>
        <div
          v-for="group in groups"
          :key="group.title"
        >
          <strong>{{ group.title }}</strong>
          <p>{{ group.action }}</p>
        </div>
        <article
          v-for="row in rows"
          :key="row.id"
          class="space-y-2 border-t pt-3"
        >
          <h4 class="font-semibold">
            {{ row.name }}
          </h4>
          <a
            :href="`/credentials?credential=${encodeURIComponent(row.id)}`"
            target="_blank"
            rel="noopener"
            class="underline"
          >Review credential</a>
          <p v-if="row.reason === Reason.PROVIDER_OWNED">
            This provider owns the account. Sharing it does not transfer ownership.
          </p>
          <p v-else-if="!workers">
            Start a worker and upgrade all live workers before sharing credentials.
          </p>
          <p v-else-if="!row.targets.length">
            No other enabled version can currently use this credential. Install a compatible release or review the credential for deletion.
          </p>
          <template v-else>
            <div
              v-for="target in row.targets"
              :key="target.digest + target.version + target.package"
              class="space-y-1"
            >
              <p>
                {{ target.package }} {{ target.version }}:
                {{ !target.enabled ? 'Enable this version.' : '' }}
                {{ !target.typeApproved ? 'Approve the type.' : '' }}
                {{ !target.destinationApproved ? 'Approve the destination.' : '' }}
                {{ target.routeReview ? 'Review the additional HTTP access.' : '' }}
                {{ target.linked ? 'Existing grant is inactive.' : 'Select Reuse existing credentials and save.' }}
              </p>
              <Button
                size="sm"
                variant="outline"
                @click="manage(target)"
              >
                Manage capabilities
              </Button>
            </div>
            <p v-if="row.moreAvailable">
              More compatible versions are available under Installed.
            </p>
          </template>
        </article>
        <p
          v-if="loading || detailError"
          role="status"
        >
          {{ detailError || 'Loading accounts…' }}
        </p>
        <Button
          v-else-if="next"
          variant="outline"
          @click="details"
        >
          More credentials
        </Button>
        <p
          v-if="check?.historicalNodes"
          class="border-t pt-3"
        >
          {{ check.historicalNodes }} historical node {{ check.historicalNodes === 1n ? 'reference remains' : 'references remain' }}.
          Restoring those revisions or retrying those runs requires reinstalling the exact package.
        </p>
        <label
          v-if="unusedOnly && check?.historicalNodes && !blocked"
          class="flex items-start gap-2"
        >
          <input
            v-model="historyAccepted"
            type="checkbox"
            :disabled="deleting"
          >
          I understand that rollback or replay may require reinstalling this exact version and restoring its grants.
        </label>
        <label
          v-if="draftsOnly && !failure"
          class="flex items-start gap-2 border-t pt-3"
        >
          <input
            v-model="acceptMissingNodes"
            type="checkbox"
            class="mt-1"
            :disabled="deleting"
          >
          I understand that affected drafts cannot be saved or run until I remove or replace the missing nodes or reinstall the exact package and approve access again.
        </label>
      </div>
      <DialogFooter class="flex-row flex-wrap justify-end">
        <Button
          variant="outline"
          :disabled="deleting"
          @click="emit('close')"
        >
          {{ unusedOnly ? 'Keep installed' : 'Close' }}
        </Button>
        <Button
          v-if="changed"
          @click="emit('reload')"
        >
          Reload plugins
        </Button>
        <Button
          v-else-if="!check || blocked || failure"
          :disabled="deleting"
          @click="inspect"
        >
          Check again
        </Button>
        <Button
          v-else
          variant="destructive"
          :disabled="deleting || needsAcknowledgement"
          @click="remove"
        >
          {{ unusedOnly ? 'Remove unused version' : 'Remove' }}
        </Button>
        <Button
          v-if="draftsOnly && !failure"
          variant="destructive"
          :disabled="deleting || !acceptMissingNodes"
          @click="remove"
        >
          Force remove
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
