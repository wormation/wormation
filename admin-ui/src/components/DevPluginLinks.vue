<script setup lang="ts">
import { FolderPlus } from '@lucide/vue'
import { computed, onUnmounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import { errorMessage, pluginClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { useConfirm } from '@/composables/useConfirm'
import type { DevPlugin, PreviewDevPluginResponse } from '@/gen/wormation/v1/plugin_pb'
import DirectoryPicker from './DirectoryPicker.vue'
import { ServerDirectoryProvider } from './ServerDirectoryProvider'

const props = defineProps<{ manage: boolean }>()
const route = useRoute()
const section = ref<HTMLElement>()
watch([section, () => props.manage, () => route.hash], ([element, manage, hash]) => {
  if (manage && hash === '#linked-directories') element?.scrollIntoView({ block: 'nearest' })
}, { flush: 'post' })
const emit = defineEmits<{ present: [boolean] }>()
const links = ref<DevPlugin[]>([])
const path = ref('')
const picker = ref<InstanceType<typeof DirectoryPicker>>()
const browsing = ref(false)
const componentPath = ref('')
const hosts = ref('')
const adding = ref(false)
const saveError = ref('')
// Protocol 0.3.0 projects show their access before the link is saved.
const preview = ref<PreviewDevPluginResponse>()
const trusted = ref(false)
const confirm = useConfirm()
const pathError = computed(() => {
  const value = path.value
  if (!value) return ''
  if (!/^(?:\/(?!\/)|[a-z]:[\\/])/i.test(value)) return 'Enter an absolute path on the server, such as /projects/my-plugin.'
  if (value.split(/[\\/]/).includes('..')) return 'Use the full directory path without .. segments.'
  if (/^(?:[a-z]:)?[\\/]+$/i.test(value)) return 'Choose a plugin directory, not the filesystem root.'
  if (links.value.some(link => link.path === value)) return 'This directory is already linked.'
  return ''
})
watch([path, componentPath, hosts], () => {
  saveError.value = ''
  preview.value = undefined
  trusted.value = false
})
function setAdding(open: boolean) {
  if (busy.value) return
  path.value = ''
  browsing.value = false
  componentPath.value = ''
  hosts.value = ''
  saveError.value = ''
  preview.value = undefined
  trusted.value = false
  adding.value = open
}
const busy = ref(false)
const error = ref('')
const statusError = ref('')
const controller = new AbortController()
let timer: number | undefined
let generation = 0

async function refresh() {
  window.clearTimeout(timer)
  const current = ++generation
  try {
    const data = await pluginClient.listDevPlugins({}, { signal: controller.signal })
    if (current !== generation) return
    links.value = data.links
    emit('present', !!data.links.length)
    statusError.value = ''
  } catch (e) {
    statusError.value = errorMessage(e)
  } finally {
    if (!controller.signal.aborted && current === generation) timer = window.setTimeout(refresh, 1500)
  }
}
void refresh()
onUnmounted(() => {
  controller.abort()
  window.clearTimeout(timer)
})

async function act(action: () => Promise<unknown>) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    await action()
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    busy.value = false
    await refresh()
  }
}
function source() {
  return {
    path: path.value, componentPath: componentPath.value,
    tenantHosts: hosts.value.split(',').map(h => h.trim()).filter(Boolean),
  }
}
async function link() {
  if (busy.value || browsing.value || !path.value || pathError.value) return
  if (preview.value && !trusted.value) return
  busy.value = true
  saveError.value = ''
  try {
    if (!preview.value) {
      const checked = await pluginClient.previewDevPlugin(source())
      if (checked.confirmation) {
        // Never infer consent: show the access and wait for explicit trust.
        preview.value = checked
        return
      }
    }
    await pluginClient.linkDevPlugin({ ...source(), confirmation: preview.value?.confirmation ?? '' })
    adding.value = false
    preview.value = undefined
    error.value = ''
    await refresh()
  } catch (e) {
    saveError.value = errorMessage(e)
    // Files may have changed during review. Require a new preview.
    preview.value = undefined
    trusted.value = false
  } finally {
    busy.value = false
  }
}
async function review(item: DevPlugin, approve: boolean) {
  const pending = item.review
  if (!pending?.confirmation) return
  if (approve && !await confirm({
    title: `Approve changes to ${item.package}?`,
    message: `Build ${pending.pendingDigest.slice(0, 12)} will run with: ${pending.changes.join('; ')}. Future builds within this access run automatically.`,
    confirmLabel: 'Approve changes',
  })) return
  await act(() => pluginClient.reviewDevPlugin({ package: item.package, confirmation: pending.confirmation, approve }))
}
function requirements(list: string[]) {
  return list.length ? list.join(', ') : 'No host capabilities'
}
</script>

<template>
  <section
    v-if="manage || links.length || statusError"
    id="linked-directories"
    ref="section"
    class="space-y-3 rounded-xl border bg-card p-4 text-sm"
  >
    <div class="flex flex-wrap items-center gap-x-3">
      <h2 class="font-semibold">
        Linked directories
      </h2>
      <span class="mr-auto text-xs text-muted-foreground">{{ links.length }} linked</span>
      <Dialog
        v-if="manage"
        :open="adding"
        @update:open="setAdding"
      >
        <DialogTrigger as-child>
          <Button
            variant="link"
            size="sm"
            class="px-0"
            :disabled="busy"
          >
            <FolderPlus /> Add plugin directory
          </Button>
        </DialogTrigger>
        <DialogContent
          class="max-h-[90dvh] overflow-y-auto"
          :show-close-button="!busy"
          @escape-key-down="browsing && ($event.preventDefault(), picker?.cancel())"
        >
          <DialogHeader>
            <DialogTitle>Add plugin directory</DialogTitle>
            <DialogDescription>Enter the absolute path to a project on the server. Wormation checks its manifest and built component before saving.</DialogDescription>
          </DialogHeader>
          <form
            class="space-y-4 text-sm"
            @submit.prevent="link"
          >
            <DirectoryPicker
              ref="picker"
              v-model.trim="path"
              v-model:browsing="browsing"
              :provider="ServerDirectoryProvider"
              label="Project directory on the server"
              required
              :disabled="busy"
              :error-id="pathError ? 'plugin-path-error' : undefined"
              placeholder="/absolute/path/to/plugin-adobe-commerce"
            />
            <p
              v-if="pathError"
              id="plugin-path-error"
              role="alert"
              class="text-destructive"
            >
              {{ pathError }}
            </p>
            <details>
              <summary class="cursor-pointer font-medium">
                Component path and tenant hosts
              </summary>
              <div class="mt-2 flex flex-wrap gap-2">
                <label class="grow">Relative component or bundle
                  <Input
                    v-model.trim="componentPath"
                    :disabled="busy"
                    placeholder="plugin.wasm"
                  />
                </label>
                <label class="grow">Additional tenant hosts
                  <Input
                    v-model="hosts"
                    :disabled="busy"
                    placeholder="Optional, comma-separated"
                  />
                </label>
              </div>
            </details>
            <section
              v-if="preview"
              aria-labelledby="dev-preview-title"
              class="space-y-2 rounded-md border p-3"
            >
              <h3
                id="dev-preview-title"
                class="font-semibold"
              >
                Review {{ preview.package }} {{ preview.version }}
              </h3>
              <p class="text-xs text-muted-foreground">
                Protocol {{ preview.protocol }} · build <code :title="preview.digest">{{ preview.digest.slice(0, 12) }}</code>
              </p>
              <table class="w-full text-left text-xs">
                <thead>
                  <tr>
                    <th>Node kind</th>
                    <th>Capabilities</th>
                    <th>Automatic retry</th>
                  </tr>
                </thead>
                <tbody>
                  <tr
                    v-for="kind in preview.kinds"
                    :key="kind.kind"
                  >
                    <td class="font-mono">
                      {{ kind.kind }}
                    </td>
                    <td>{{ requirements(kind.requires) }}</td>
                    <td>{{ kind.automaticRetry ? 'Yes' : 'No' }}</td>
                  </tr>
                </tbody>
              </table>
              <p>
                Destinations: {{ [...preview.hosts, ...preview.tenantHosts].join(', ') || 'None' }}<template v-if="preview.hostsFromCredentials">
                  , plus the origin of each selected credential
                </template>
              </p>
              <p v-if="preview.credentials.length || preview.httpCredential">
                Credential access:
                <template
                  v-for="(credential, index) in preview.credentials"
                  :key="credential.id"
                >
                  {{ index ? '; ' : '' }}{{ credential.label }} ({{ credential.origin || 'origin from the account' }}, {{ credential.required ? 'required' : 'optional' }})
                </template>
                <template v-if="preview.httpCredential">
                  {{ preview.credentials.length ? '; ' : '' }}generic HTTP credentials for these hosts
                </template>
              </p>
              <p class="text-xs text-muted-foreground">
                After you link the project, every rebuild that stays within this access runs automatically, including new code. A change of capabilities, retries, hosts or credentials waits for your review. Use dedicated development credentials. Private addresses require the tenant network allowlist.
              </p>
              <label class="flex items-start gap-2">
                <input
                  v-model="trusted"
                  type="checkbox"
                  class="mt-1"
                  :disabled="busy"
                >
                <span>I trust this project and allow this access</span>
              </label>
            </section>
            <p
              v-else
              class="text-xs text-muted-foreground"
            >
              Only link trusted projects. Protocol 0.3.0 projects show their access for review before they are saved. Protocol 0.2.0 builds automatically receive manifest permissions and follow the worker’s private-network setting.
            </p>
            <p
              v-if="saveError"
              role="alert"
              class="break-words text-destructive"
            >
              {{ saveError }}
            </p>
            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                :disabled="busy"
                @click="setAdding(false)"
              >
                Cancel
              </Button>
              <Button
                type="submit"
                :disabled="busy || browsing || !path || !!pathError || (!!preview && !trusted)"
              >
                {{ busy ? 'Validating…' : preview ? 'Trust and link' : 'Save directory' }}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </div>
    <p
      v-if="manage && !links.length"
      class="text-muted-foreground"
    >
      Link a local plugin project to pick up new builds automatically.
    </p>
    <p
      v-if="error || statusError"
      role="alert"
      class="text-destructive"
    >
      {{ error || statusError }}
    </p>
    <article
      v-for="item in links"
      :key="item.package"
      class="space-y-2 border-t pt-3"
    >
      <div class="flex flex-wrap items-center gap-2">
        <strong>{{ item.package }}</strong>
        <span class="rounded bg-muted px-2 text-xs">Dev</span>
        <span
          v-if="item.protocol"
          class="rounded bg-muted px-2 text-xs"
        >Protocol {{ item.protocol }}</span>
        <span
          v-if="item.review?.status === 'pending'"
          class="rounded bg-warning/20 px-2 text-xs text-foreground"
        >Review changes</span>
        <span
          v-if="item.compileStatus === 'compiling'"
          class="rounded bg-warning/20 px-2 text-xs text-foreground"
        >Compiling</span>
        <code
          :title="`Active build ${item.digest}`"
          :aria-label="`Active build ${item.digest.slice(0, 12)}`"
        >{{ item.digest.slice(0, 12) }}</code>
        <span class="mr-auto text-muted-foreground">{{ new Date(item.lastBuiltAt).toLocaleString() }}</span>
        <template v-if="manage">
          <Button
            size="sm"
            variant="outline"
            :disabled="busy"
            @click="act(() => pluginClient.reloadDevPlugin({ package: item.package }))"
          >
            Reload now
          </Button>
          <Button
            size="sm"
            variant="outline"
            :disabled="busy"
            @click="act(() => pluginClient.unlinkDevPlugin({ package: item.package }))"
          >
            Unlink
          </Button>
        </template>
      </div>
      <p
        v-if="manage"
        class="break-all font-mono text-xs"
      >
        {{ item.path }} / {{ item.componentPath }}
      </p>
      <p v-if="item.approvedHosts.length">
        Approved hosts: {{ item.approvedHosts.join(', ') }}
      </p>
      <p
        v-if="item.compileStatus === 'compiling' && item.compileMessage"
        class="text-xs text-muted-foreground"
      >
        {{ item.compileMessage }}
      </p>
      <p
        v-else-if="item.compileStatus === 'failed' && item.compileMessage"
        role="alert"
        class="text-xs text-destructive"
      >
        {{ item.compileMessage }}
      </p>
      <div
        v-if="item.review"
        role="status"
        class="space-y-2 rounded-md border border-warning p-3"
      >
        <p v-if="item.review.status === 'declined'">
          You declined build <code>{{ item.review.pendingDigest.slice(0, 12) }}</code>. Build <code>{{ item.digest.slice(0, 12) }}</code> keeps running. Change the project to try again.
        </p>
        <template v-else>
          <p>
            Build <code>{{ item.review.pendingDigest.slice(0, 12) }}</code> changes the reviewed access. Build <code>{{ item.digest.slice(0, 12) }}</code> keeps running until you approve.
          </p>
          <ul class="list-disc pl-5">
            <li
              v-for="change in item.review.changes"
              :key="change"
            >
              {{ change }}
            </li>
          </ul>
          <div
            v-if="manage"
            class="flex gap-2"
          >
            <Button
              size="sm"
              :disabled="busy"
              @click="review(item, true)"
            >
              Approve changes
            </Button>
            <Button
              size="sm"
              variant="outline"
              :disabled="busy"
              @click="review(item, false)"
            >
              Decline
            </Button>
          </div>
        </template>
      </div>
      <pre
        v-if="item.lastError"
        class="whitespace-pre-wrap break-all text-destructive"
      >Build {{ item.failedDigest.slice(0, 12) }} failed. Using the last good build.
      {{ item.lastError }}</pre>
    </article>
  </section>
</template>
