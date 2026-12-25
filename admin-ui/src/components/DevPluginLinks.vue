<script setup lang="ts">
import { CircleCheck, FolderPlus, LoaderCircle } from '@lucide/vue'
import { computed, onUnmounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import { errorMessage, pluginClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import type { DevPlugin } from '@/gen/wormation/v1/plugin_pb'
import { useFlowStore } from '@/stores/flows'
import DirectoryPicker from './DirectoryPicker.vue'
import NodeIcon from './NodeIcon.vue'
import PluginSize from './PluginSize.vue'
import ProtectedBindings from './ProtectedBindings.vue'
import { ServerDirectoryProvider } from './ServerDirectoryProvider'

const props = defineProps<{ manage: boolean }>()
const route = useRoute()
const flows = useFlowStore()
const section = ref<HTMLElement>()
watch([section, () => props.manage, () => route.hash], ([element, manage, hash]) => {
  if (manage && hash === '#linked-directories') element?.scrollIntoView({ block: 'nearest' })
}, { flush: 'post' })
const emit = defineEmits<{ present: [boolean] }>()
const links = ref<DevPlugin[]>([])
const reportsSize = ref(false)
const path = ref('')
const picker = ref<InstanceType<typeof DirectoryPicker>>()
const browsing = ref(false)
const componentPath = ref('')
const hosts = ref('')
const adding = ref(false)
const saveError = ref('')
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
})
function setAdding(open: boolean) {
  if (busy.value) return
  path.value = ''
  browsing.value = false
  componentPath.value = ''
  hosts.value = ''
  saveError.value = ''
  adding.value = open
}
const busy = ref(false)
const reload = ref<
  | { package: string; state: 'pending' }
  | { package: string; state: 'success'; message: string }
  | { package: string; state: 'error'; message: string; lastBuiltAt: string }
>()
let feedbackTimer: number | undefined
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
    reportsSize.value = data.reportsCompiledSize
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
  window.clearTimeout(feedbackTimer)
})

async function act(item: DevPlugin, action: 'reload' | 'unlink') {
  if (busy.value) return
  busy.value = true
  error.value = ''
  window.clearTimeout(feedbackTimer)
  const request = { package: item.package }
  reload.value = action === 'reload' ? { ...request, state: 'pending' } : undefined
  try {
    if (action === 'unlink') {
      await pluginClient.unlinkDevPlugin(request)
    } else {
      const { digest } = await pluginClient.reloadDevPlugin(request)
      if (controller.signal.aborted) return
      reload.value = {
        ...request, state: 'success',
        message: digest === item.digest
          ? 'Reloaded. Build digest unchanged.'
          : `Reloaded build ${digest.slice(0, 12)}.`,
      }
      feedbackTimer = window.setTimeout(() => { reload.value = undefined }, 6000)
    }
  } catch (e) {
    if (action === 'reload') {
      reload.value = { ...request, state: 'error', message: errorMessage(e), lastBuiltAt: item.lastBuiltAt }
    } else {
      error.value = errorMessage(e)
    }
  } finally {
    busy.value = false
    if (!controller.signal.aborted) await refresh()
  }
}
function usesProtectedHttp(item: DevPlugin) {
  return item.kinds.some(kind => flows.typeMap.get(kind)?.configSchemaJson.includes('"protectedHttp"'))
}
function source() {
  return {
    path: path.value, componentPath: componentPath.value,
    tenantHosts: hosts.value.split(',').map(h => h.trim()).filter(Boolean),
  }
}
async function link() {
  if (busy.value || browsing.value || !path.value || pathError.value) return
  busy.value = true
  saveError.value = ''
  try {
    await pluginClient.linkDevPlugin(source())
    adding.value = false
    error.value = ''
    await refresh()
  } catch (e) {
    saveError.value = errorMessage(e)
  } finally {
    busy.value = false
  }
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
            <p class="text-xs text-muted-foreground">
              Only link trusted projects. Every build runs with the access that its manifest declares, without a review.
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
                :disabled="busy || browsing || !path || !!pathError"
              >
                {{ busy ? 'Validating…' : 'Save directory' }}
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
        <div class="grid size-8 shrink-0 place-items-center rounded-lg bg-primary/10 text-primary">
          <NodeIcon
            :name="item.icon || 'package'"
            :glyph="item.customIcon"
            class="size-4"
          />
        </div>
        <strong>{{ item.package }}</strong>
        <span class="rounded bg-muted px-2 text-xs">Dev</span>
        <span
          v-if="item.protocol"
          class="rounded bg-muted px-2 text-xs"
        >Protocol {{ item.protocol }}</span>
        <span
          v-if="item.compileStatus === 'compiling'"
          class="rounded bg-warning/20 px-2 text-xs text-foreground"
        >Compiling</span>
        <code
          :title="`Active build ${item.digest}`"
          :aria-label="`Active build ${item.digest.slice(0, 12)}`"
        >{{ item.digest.slice(0, 12) }}</code>
        <span class="text-muted-foreground">{{ new Date(item.lastBuiltAt).toLocaleString() }}</span>
        <PluginSize
          v-if="reportsSize && item.kinds.length"
          :bytes="item.compiledSizeBytes"
          class="text-muted-foreground"
        />
        <span class="mr-auto" />
        <template v-if="manage">
          <Button
            size="sm"
            variant="outline"
            :disabled="busy"
            :aria-busy="reload?.package === item.package && reload.state === 'pending'"
            @click="act(item, 'reload')"
          >
            <template v-if="reload?.package === item.package && reload.state === 'pending'">
              <LoaderCircle class="motion-safe:animate-spin" /> Reloading…
            </template>
            <template v-else>
              Reload now
            </template>
          </Button>
          <Button
            size="sm"
            variant="outline"
            :disabled="busy"
            @click="act(item, 'unlink')"
          >
            Unlink
          </Button>
        </template>
      </div>
      <template v-if="manage && reload?.package === item.package">
        <p
          v-if="reload.state === 'success'"
          role="status"
          class="flex items-center gap-1.5 text-xs"
        >
          <CircleCheck class="size-4" /> {{ reload.message }}
        </p>
        <p
          v-else-if="reload.state === 'error' && reload.lastBuiltAt === item.lastBuiltAt"
          role="alert"
          class="break-words text-destructive"
        >
          {{ reload.message === item.lastError ? 'Reload failed.' : `Reload failed: ${reload.message}` }}
        </p>
      </template>
      <p
        v-if="manage"
        class="break-all font-mono text-xs"
      >
        {{ [item.path, item.componentPath].filter(Boolean).join(' / ') }}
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
      <ProtectedBindings
        v-if="manage && usesProtectedHttp(item)"
        :key="item.installation"
        :plugin="{ installation: item.installation, kinds: item.kinds, enabled: true, allowCredential: true }"
      />
      <pre
        v-if="item.lastError"
        class="whitespace-pre-wrap break-all text-destructive"
      >Build {{ item.failedDigest.slice(0, 12) }} failed. Using the last good build.
      {{ item.lastError }}</pre>
    </article>
  </section>
</template>
