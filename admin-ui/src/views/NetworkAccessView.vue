<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
import { errorMessage, systemClient, teamClient } from '@/api/client'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { useConfirm } from '@/composables/useConfirm'
import type { PluginNetworkRule } from '@/gen/wormation/v1/system_pb'

const confirm = useConfirm()
const controller = new AbortController()
const options = { signal: controller.signal, timeoutMs: 10000 }
const tenants = ref<{value: string; label: string}[]>([])
const tenant = ref('')
const rules = ref<PluginNetworkRule[]>([])
const busy = ref(false)
const error = ref('')
const editing = ref(false)
const revision = ref('')
const cidr = ref('')
const description = ref('')
const enabled = ref(true)

async function load() {
  editing.value = false
  rules.value = []
  if (!tenants.value.length) {
    const result = await teamClient.listInstallationTenants({}, options)
    tenants.value = result.tenants.map(t => ({ value: t.id, label: `${t.name} (${t.slug})` }))
  }
  if (!tenant.value) return
  const result = await systemClient.listPluginNetworkRules({ tenantId: tenant.value }, options)
  rules.value = result.rules
}

async function run(action: () => Promise<void>) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    await action()
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    busy.value = false
  }
}

function edit(rule?: PluginNetworkRule) {
  error.value = ''
  editing.value = true
  revision.value = rule?.revision ?? ''
  cidr.value = rule?.cidr ?? ''
  description.value = rule?.description ?? ''
  enabled.value = rule?.enabled ?? true
}

async function save() {
  await systemClient.savePluginNetworkRule({
    tenantId: tenant.value,
    rule: { cidr: cidr.value, description: description.value, revision: revision.value, enabled: enabled.value },
  }, options)
  await load()
}

async function toggle(rule: PluginNetworkRule) {
  await systemClient.savePluginNetworkRule({ tenantId: tenant.value, rule: { ...rule, enabled: !rule.enabled } }, options)
  await load()
}

async function remove(rule: PluginNetworkRule) {
  if (!await confirm({ title: 'Remove range?', message: `Remove ${rule.cidr} from this tenant’s allowlist?`, confirmLabel: 'Remove range', destructive: true })) return
  await systemClient.deletePluginNetworkRule({ tenantId: tenant.value, revision: rule.revision }, options)
  await load()
}

onMounted(() => run(load))
onUnmounted(() => controller.abort())
</script>

<template>
  <section class="max-w-4xl space-y-5 p-6 text-sm">
    <h1 class="text-xl font-semibold">
      Network access
    </h1>
    <p class="max-w-prose text-muted-foreground">
      All installed plugins in this tenant can use these private networks, including future versions.
      Each plugin still needs permission to contact its destination.
    </p>
    <div class="flex flex-wrap items-end gap-3">
      <div class="grid min-w-48 grow gap-2">
        <Label for="network-tenant">Tenant</Label>
        <SimpleSelect
          id="network-tenant"
          :model-value="tenant"
          :options="tenants"
          :disabled="busy || editing"
          @update:model-value="tenant = $event ?? ''; run(load)"
        />
      </div>
      <Button
        variant="outline"
        :disabled="busy || editing"
        @click="run(load)"
      >
        Reload
      </Button>
      <Button
        :disabled="busy || editing || !tenant"
        @click="edit()"
      >
        Add range
      </Button>
    </div>
    <form
      v-if="editing"
      class="grid gap-3 rounded-lg border p-4"
      @submit.prevent="run(save)"
    >
      <Label for="network-cidr">Private IP address or CIDR</Label>
      <Input
        id="network-cidr"
        v-model="cidr"
        required
        placeholder="192.168.110.0/24"
        :disabled="busy"
      />
      <p class="text-muted-foreground">
        Enter a single address or a subnet. Enable up to 32 private IPv4 or unique-local IPv6 ranges.
      </p>
      <Label for="network-description">Description (optional)</Label>
      <Input
        id="network-description"
        v-model="description"
        maxlength="200"
        placeholder="Internal services"
        :disabled="busy"
      />
      <label class="flex items-center gap-2">
        <input
          v-model="enabled"
          type="checkbox"
          :disabled="busy"
        >
        Enabled
      </label>
      <div class="flex gap-2">
        <Button
          type="submit"
          :disabled="busy || !cidr.trim()"
        >
          Save range
        </Button>
        <Button
          type="button"
          variant="outline"
          :disabled="busy"
          @click="editing = false; error = ''"
        >
          Cancel
        </Button>
      </div>
    </form>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <p
      v-if="busy"
      role="status"
    >
      Updating allowlist…
    </p>
    <p
      v-else-if="tenant && !editing && !error && !rules.length"
      class="text-muted-foreground"
    >
      No ranges allowed. Private destinations are blocked.
    </p>
    <ul class="divide-y">
      <li
        v-for="rule in rules"
        :key="rule.revision"
        class="flex flex-wrap items-center justify-between gap-3 py-4"
      >
        <div class="min-w-0 space-y-1 break-all">
          <strong class="font-mono">{{ rule.cidr }}</strong>
          · {{ rule.enabled ? 'Enabled' : 'Disabled' }}
          <p class="text-muted-foreground">
            {{ rule.description }}
          </p>
        </div>
        <div class="flex gap-1">
          <Button
            size="sm"
            variant="outline"
            :disabled="busy || editing"
            @click="edit(rule)"
          >
            Edit
          </Button>
          <Button
            size="sm"
            variant="outline"
            :disabled="busy || editing"
            @click="run(() => toggle(rule))"
          >
            {{ rule.enabled ? 'Disable' : 'Enable' }}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            class="text-destructive"
            :disabled="busy || editing"
            @click="run(() => remove(rule))"
          >
            Delete
          </Button>
        </div>
      </li>
    </ul>
  </section>
</template>
