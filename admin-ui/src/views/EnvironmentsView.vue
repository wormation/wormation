<script setup lang="ts">
import { onMounted, ref, useTemplateRef, watch } from 'vue'
import { useRoute } from 'vue-router'
import { toast } from 'vue-sonner'

import { errorMessage, versionClient } from '@/api/client'
import SkillImport from '@/components/ai/SkillImport.vue'
import EnvironmentSelect from '@/components/EnvironmentSelect.vue'
import EnvironmentVariables from '@/components/EnvironmentVariables.vue'
import WorkflowVariables from '@/components/WorkflowVariables.vue'
import { Button } from '@/components/ui/button'
import { Label } from '@/components/ui/label'
import FlowIcon from '@/flow/FlowIcon.vue'
import { confirmTenantReferences } from '@/flow/variableImport'
import { downloadJson } from '@/lib/download'
import { notifyError } from '@/lib/errorNotifications'
import { useAuthStore } from '@/stores/auth'
import { useEnvironmentStore } from '@/stores/environments'
import { useFlowStore } from '@/stores/flows'

const auth = useAuthStore()
const route = useRoute()
const catalog = useEnvironmentStore()
const store = useFlowStore()
const bundleFile = useTemplateRef('bundleFile')
const includeVariables = ref(false)
const exportEnvironment = ref('')
const target = ref('default')
const importedDraft = ref<string>()
const selection = ref<string[]>([])
const flowsReady = ref(false)
const flowsError = ref('')
const busy = ref(false)

watch([includeVariables, () => catalog.catalog], ([include, state]) => {
  if (!include || exportEnvironment.value || state.status !== 'ready') return
  const viewed = route.query.environment
  exportEnvironment.value = typeof viewed === 'string' && state.names.includes(viewed) ? viewed : 'default'
})

async function loadFlows() {
  flowsError.value = ''
  try {
    await store.load()
    flowsReady.value = true
  } catch (error) {
    flowsReady.value = false
    flowsError.value = errorMessage(error)
  }
}

onMounted(loadFlows)

async function action(title: string, work: () => Promise<void>) {
  if (busy.value || auth.switchingTenant) return
  busy.value = true
  try {
    await work()
  } catch (error) {
    notifyError(title, { error })
  } finally {
    busy.value = false
  }
}

function exportBundle() {
  if (includeVariables.value && !exportEnvironment.value) return
  return action('Could not export the flow bundle', async () => {
    const { bundleJson } = await versionClient.exportBundle({
      flowIds: selection.value, environment: includeVariables.value ? exportEnvironment.value : '',
    })
    downloadJson(bundleJson, 'wormation-flows.bundle.json')
  })
}

const skillImport = useTemplateRef('skillImport')
function exportPublishedFlows() {
  return action('Could not export published flows', async () => {
    const { bundleJson } = await versionClient.exportBundle({ publishedFleet: true })
    downloadJson(bundleJson, 'wormation-published-fleet.bundle.json')
  })
}

function importBundle() {
  const input = bundleFile.value
  const file = input?.files?.[0]
  if (!input || !file) return
  const environment = target.value
  return action('Could not import the flow bundle', async () => {
    importedDraft.value = undefined
    if (file.size > 2 * 1024 * 1024) {
      notifyError('Could not import the flow bundle', { message: 'Bundles are limited to 2 MiB.' })
      return
    }
    const bundleJson = await file.text()
    const document: unknown = JSON.parse(bundleJson)
    if (!await confirmTenantReferences(document)) return
    const skillChoices = await skillImport.value?.review(document)
    if (!skillChoices) return
    const { flowIds } = await versionClient.importBundle({ bundleJson, environment, skillChoices })
    input.value = ''
    importedDraft.value = flowIds.length === 1 ? flowIds[0] : undefined
    toast.success(`Imported ${flowIds.length} inactive draft(s)`)
    await Promise.all([catalog.load(true), loadFlows()])
  })
}
</script>

<template>
  <div>
    <SkillImport ref="skillImport" />
    <div class="space-y-8 p-5">
      <h1 class="text-2xl font-semibold">
        Environments
      </h1>
      <section class="space-y-3">
        <p class="text-sm text-muted-foreground">
          Use <code>$vars</code> to read values from the selected environment.
          Changes apply to future runs. Queued and running executions keep their original values.
          Store secrets in
          <RouterLink
            to="/credentials"
            class="text-primary-text underline underline-offset-2"
          >Credentials</RouterLink>.
        </p>
        <EnvironmentVariables manage />
        <div
          v-if="auth.administrator"
          class="flex flex-wrap items-center gap-3 rounded-lg border p-3"
        >
          <WorkflowVariables tenant />
          <p class="text-sm">
            Tenant variables are shared across workflows and can change during a run.
          </p>
        </div>
      </section>
      <section class="space-y-3 border-t pt-6">
        <h2 class="text-lg font-semibold">
          Flow bundles
        </h2>
        <p class="text-sm text-muted-foreground">
          Export drafts and credential names. Leave the selection empty to export all drafts.
        </p>
        <div
          v-if="flowsError"
          class="flex flex-wrap items-center gap-3"
        >
          <p
            role="alert"
            class="text-sm text-destructive"
          >
            Could not load flows for export. {{ flowsError }}
          </p>
          <Button
            variant="outline"
            size="sm"
            @click="loadFlows"
          >
            Retry
          </Button>
        </div>
        <form @submit.prevent="exportBundle">
          <fieldset
            :disabled="busy || !flowsReady"
            class="space-y-3"
          >
            <fieldset
              v-if="store.flows.length"
              class="max-h-40 space-y-1 overflow-auto rounded border p-3"
            >
              <legend class="px-1 text-sm">
                Flows to export
              </legend>
              <label
                v-for="flow in store.flows"
                :key="flow.id"
                class="flex items-center gap-2 text-sm"
              >
                <input
                  v-model="selection"
                  type="checkbox"
                  :value="flow.id"
                >
                <FlowIcon />
                {{ flow.name }}
              </label>
            </fieldset>
            <label class="flex items-center gap-2 text-sm">
              <input
                v-model="includeVariables"
                type="checkbox"
              > Include variables
            </label>
            <div
              v-if="includeVariables"
              class="max-w-xs space-y-2"
            >
              <Label for="bundle-source">Source environment</Label>
              <EnvironmentSelect
                id="bundle-source"
                v-model="exportEnvironment"
                :disabled="busy || !flowsReady"
              />
            </div>
            <Button
              type="submit"
              variant="outline"
              :disabled="includeVariables && !exportEnvironment"
            >
              Export bundle
            </Button>
          </fieldset>
        </form>
        <Button
          variant="outline"
          :disabled="busy"
          @click="exportPublishedFlows"
        >
          Export published flows
        </Button>
        <p class="pt-2 text-sm text-muted-foreground">
          Import a bundle as inactive drafts. Imported variables keep the target environment’s protection policy.
        </p>
        <form @submit.prevent="importBundle">
          <fieldset
            :disabled="busy"
            class="flex flex-wrap items-end gap-3"
          >
            <div class="space-y-2">
              <Label for="bundle-target">Target environment</Label>
              <EnvironmentSelect
                id="bundle-target"
                v-model="target"
                :disabled="busy"
              />
            </div>
            <div class="min-w-0 max-w-full space-y-2">
              <Label for="bundle-file">Bundle JSON</Label>
              <input
                id="bundle-file"
                ref="bundleFile"
                type="file"
                accept=".json,application/json"
                required
                class="block max-w-full rounded-md text-sm focus-visible:outline-2 focus-visible:outline-ring"
              >
            </div>
            <Button type="submit">
              Import bundle
            </Button>
            <RouterLink
              v-if="importedDraft"
              :to="`/flows/${importedDraft}`"
              class="text-sm text-primary-text underline underline-offset-2"
            >
              Open imported draft
            </RouterLink>
          </fieldset>
        </form>
      </section>
    </div>
  </div>
</template>
