<script setup lang="ts">
import { Check, Copy, KeyRound, Plug, ShieldCheck, Trash2, UserRound, Wrench } from '@lucide/vue'
import { computed, onMounted, ref, watch } from 'vue'
import { toast } from 'vue-sonner'

import { authClient, errorMessage } from '@/api/client'
import ApiConnectGuide from '@/components/ApiConnectGuide.vue'
import CodeSnippet from '@/components/CodeSnippet.vue'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Switch } from '@/components/ui/switch'
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import { useConfirm } from '@/composables/useConfirm'
import { formatTime } from '@/flow/runview'
import type { ApiToken } from '@/gen/wormation/v1/auth_pb'
import { scopeDescriptions, scopePresets } from '@/lib/apiAccess'
import { notifyError } from '@/lib/errorNotifications'

const tokens = ref<ApiToken[]>([])
const available = ref<string[]>([])
const canIssueService = ref(false)
const loading = ref(false)
const busy = ref(false)
const open = ref(false)
const error = ref('')
const createError = ref('')
const name = ref('')
const service = ref(false)
const expires = ref('')
const scopes = ref<string[]>([])
const secret = ref('')
const tokenCopied = ref(false)
const confirm = useConfirm()

const presets = computed(() => scopePresets.filter((preset) => preset.scopes.every((scope) => available.value.includes(scope))))
const activePreset = computed(() => presets.value.find((preset) =>
  preset.scopes.length === scopes.value.length && preset.scopes.every((scope) => scopes.value.includes(scope)))?.id)
const exportSnippet = computed(() => `export WORMATION_API_TOKEN=${secret.value}`)

const steps = [
  { title: 'Create a token', text: 'Name it after the client and grant only the scopes it needs.', icon: KeyRound },
  { title: 'Store it safely', text: 'Put it in WORMATION_API_TOKEN or the client’s secret settings.', icon: ShieldCheck },
  { title: 'Connect a client', text: 'Pick an API below and paste the ready-made snippet.', icon: Plug },
]

async function load() {
  loading.value = true
  error.value = ''
  try {
    const response = await authClient.listApiTokens({})
    tokens.value = response.tokens
    available.value = response.availableScopes
    canIssueService.value = response.canIssueServiceTokens
  } catch (err) {
    error.value = errorMessage(err)
  } finally {
    loading.value = false
  }
}

function openEditor() {
  name.value = ''
  service.value = false
  expires.value = ''
  scopes.value = available.value.filter((scope) => scope === 'flows:read')
  createError.value = ''
  tokenCopied.value = false
  open.value = true
}

function applyPreset(presetScopes: string[]) {
  scopes.value = [...presetScopes]
}

watch(open, (visible) => {
  if (!visible) secret.value = ''
})

async function issue() {
  if (!name.value.trim() || !scopes.value.length || busy.value) return
  busy.value = true
  createError.value = ''
  try {
    const expiresAt = expires.value ? new Date(expires.value).toISOString() : ''
    const response = await authClient.issueApiToken({
      name: name.value, service: service.value, scopes: scopes.value, expiresAt,
    })
    if (open.value) secret.value = response.token
    await load()
  } catch (err) {
    createError.value = errorMessage(err)
  } finally {
    busy.value = false
  }
}

async function revoke(token: ApiToken) {
  const accepted = await confirm({
    title: 'Revoke API token?',
    message: `Clients using ${token.name} will no longer be able to authenticate.`,
    confirmLabel: 'Revoke token',
    destructive: true,
  })
  if (!accepted) return
  try {
    await authClient.revokeApiToken({ id: token.id })
    toast.success('Token revoked')
    await load()
  } catch (err) {
    error.value = errorMessage(err)
  }
}

async function copyToken() {
  try {
    await navigator.clipboard.writeText(secret.value)
    tokenCopied.value = true
    toast.success('Token copied')
  } catch {
    notifyError('Could not copy the token', { message: 'Check whether this browser allows clipboard access.' })
  }
}

function expired(token: ApiToken) {
  return !!token.expiresAt && new Date(token.expiresAt).getTime() <= Date.now()
}

onMounted(load)
</script>

<template>
  <section class="mx-auto max-w-6xl space-y-8 p-8">
    <header class="flex flex-wrap items-start justify-between gap-5">
      <div class="space-y-1">
        <h1 class="text-2xl font-semibold">
          API tokens
        </h1>
        <p class="max-w-2xl text-sm text-muted-foreground">
          Create and revoke bearer tokens for scripts, the CLI and clients that need a manual token.
          For browser sign-in and individual tool permissions, use
          <RouterLink
            class="underline"
            to="/mcp-connections"
          >MCP connections (OAuth 2.0)</RouterLink>.
        </p>
      </div>
      <Button
        :disabled="loading || busy || available.length === 0"
        @click="openEditor"
      >
        <KeyRound /> Create token
      </Button>
    </header>

    <ol class="grid gap-3 md:grid-cols-3">
      <li
        v-for="(step, index) in steps"
        :key="step.title"
        class="relative flex gap-3 rounded-xl border bg-gradient-to-br from-primary/5 to-transparent p-4"
      >
        <span class="flex size-8 shrink-0 items-center justify-center rounded-full bg-primary text-sm font-semibold text-primary-foreground">
          <Check
            v-if="index === 0 && tokens.length"
            class="size-4"
            aria-label="Done"
          />
          <template v-else>{{ index + 1 }}</template>
        </span>
        <div class="min-w-0">
          <p class="flex items-center gap-1.5 font-medium">
            <component
              :is="step.icon"
              class="size-4 text-muted-foreground"
              aria-hidden="true"
            />
            {{ step.title }}
          </p>
          <p class="text-sm text-muted-foreground">
            {{ step.text }}
          </p>
        </div>
      </li>
    </ol>

    <ApiConnectGuide />

    <section
      aria-labelledby="your-tokens"
      class="space-y-3"
    >
      <div class="flex items-end justify-between gap-3">
        <div>
          <h2
            id="your-tokens"
            class="text-lg font-semibold"
          >
            Tokens
          </h2>
          <p class="text-sm text-muted-foreground">
            Tokens act only in the current tenant. Revoke a token as soon as a client no longer needs it.
          </p>
        </div>
        <Badge
          v-if="tokens.length"
          variant="secondary"
        >
          {{ tokens.length }} {{ tokens.length === 1 ? 'token' : 'tokens' }}
        </Badge>
      </div>
      <p
        v-if="error"
        role="alert"
        class="text-destructive"
      >
        {{ error }}
      </p>
      <div
        v-if="tokens.length"
        class="overflow-hidden rounded-xl border"
      >
        <Table>
          <TableHeader class="bg-muted/40">
            <TableRow>
              <TableHead>Name</TableHead>
              <TableHead>Scopes</TableHead>
              <TableHead>Last used</TableHead>
              <TableHead>Expiry</TableHead>
              <TableHead><span class="sr-only">Actions</span></TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            <TableRow
              v-for="token in tokens"
              :key="token.id"
            >
              <TableCell>
                <div class="flex items-center gap-2.5">
                  <span class="flex size-8 shrink-0 items-center justify-center rounded-lg bg-muted">
                    <Wrench
                      v-if="token.service"
                      class="size-4"
                      aria-hidden="true"
                    />
                    <UserRound
                      v-else
                      class="size-4"
                      aria-hidden="true"
                    />
                  </span>
                  <div>
                    <p class="font-medium">
                      {{ token.name }}
                    </p>
                    <p class="text-xs text-muted-foreground">
                      {{ token.service ? 'Service token' : 'Personal token' }}
                    </p>
                  </div>
                </div>
              </TableCell>
              <TableCell class="max-w-md whitespace-normal">
                <div class="flex flex-wrap gap-1">
                  <Badge
                    v-for="scope in token.scopes"
                    :key="scope"
                    variant="outline"
                    class="font-mono"
                    :title="scopeDescriptions[scope]"
                  >
                    {{ scope }}
                  </Badge>
                </div>
              </TableCell>
              <TableCell class="text-sm">
                <span
                  v-if="token.lastUsedAt"
                  class="flex items-center gap-1.5"
                >
                  <span
                    class="size-1.5 rounded-full bg-emerald-500"
                    aria-hidden="true"
                  />
                  {{ formatTime(token.lastUsedAt) }}
                </span>
                <span
                  v-else
                  class="text-muted-foreground"
                >Never</span>
              </TableCell>
              <TableCell class="text-sm">
                <Badge
                  v-if="expired(token)"
                  variant="destructive"
                >
                  Expired
                </Badge>
                <span
                  v-else-if="token.expiresAt"
                >{{ formatTime(token.expiresAt) }}</span>
                <span
                  v-else
                  class="text-muted-foreground"
                >No expiry</span>
              </TableCell>
              <TableCell class="text-right">
                <Button
                  variant="ghost"
                  size="icon-sm"
                  class="text-destructive"
                  :aria-label="`Revoke ${token.name}`"
                  @click="revoke(token)"
                >
                  <Trash2 />
                </Button>
              </TableCell>
            </TableRow>
          </TableBody>
        </Table>
      </div>
      <div
        v-else-if="!loading && !error"
        class="flex flex-col items-center gap-3 rounded-xl border border-dashed px-6 py-10 text-center"
      >
        <span class="flex size-12 items-center justify-center rounded-full bg-primary/10 text-primary">
          <KeyRound
            class="size-6"
            aria-hidden="true"
          />
        </span>
        <div>
          <p class="font-medium">
            No API tokens yet
          </p>
          <p class="text-sm text-muted-foreground">
            Create your first token to connect an agent, script or another system.
          </p>
        </div>
        <Button
          variant="outline"
          :disabled="busy || available.length === 0"
          @click="openEditor"
        >
          <KeyRound /> Create token
        </Button>
      </div>
    </section>

    <Dialog v-model:open="open">
      <DialogContent class="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>{{ secret ? 'Your new token' : 'Create API token' }}</DialogTitle>
          <DialogDescription>
            {{ secret ? 'Copy it now. For your security, it is not shown again.' : 'Start from a preset or pick the exact permissions this client needs.' }}
          </DialogDescription>
        </DialogHeader>
        <div
          v-if="secret"
          class="space-y-4"
        >
          <div class="flex gap-2">
            <Input
              :model-value="secret"
              readonly
              aria-label="New API token"
              class="font-mono"
              @focus="(event: FocusEvent) => (event.target as HTMLInputElement).select()"
            />
            <Button @click="copyToken">
              <Check v-if="tokenCopied" />
              <Copy v-else />
              {{ tokenCopied ? 'Copied' : 'Copy' }}
            </Button>
          </div>
          <div class="space-y-1.5">
            <p class="text-sm font-medium">
              Use it in your shell
            </p>
            <CodeSnippet
              :code="exportSnippet"
              language="shell"
              file="Terminal"
            />
            <p class="text-xs text-muted-foreground">
              Most snippets read WORMATION_API_TOKEN. Check the client instructions before copying.
            </p>
          </div>
          <DialogFooter>
            <Button
              variant="outline"
              @click="open = false"
            >
              Done
            </Button>
          </DialogFooter>
        </div>
        <form
          v-else
          class="space-y-5"
          @submit.prevent="issue"
        >
          <div class="grid gap-4 sm:grid-cols-2">
            <div class="space-y-1.5">
              <Label for="token-name">Name</Label>
              <Input
                id="token-name"
                v-model="name"
                required
                maxlength="120"
                placeholder="e.g. Claude Code laptop"
              />
            </div>
            <div class="space-y-1.5">
              <Label for="token-expiry">Expiry (optional)</Label>
              <Input
                id="token-expiry"
                v-model="expires"
                type="datetime-local"
              />
            </div>
          </div>
          <div
            v-if="canIssueService"
            class="flex items-center justify-between gap-3 rounded-lg border p-3"
          >
            <div>
              <Label for="token-service">Service token</Label>
              <p class="text-xs text-muted-foreground">
                Not tied to your user account; for shared automation and CI.
              </p>
            </div>
            <Switch
              id="token-service"
              v-model="service"
            />
          </div>
          <div
            v-if="presets.length"
            class="space-y-1.5"
          >
            <p class="text-sm font-medium">
              Presets
            </p>
            <div class="grid gap-2 sm:grid-cols-3">
              <button
                v-for="preset in presets"
                :key="preset.id"
                type="button"
                class="rounded-lg border p-2.5 text-left text-sm transition hover:border-primary/50"
                :class="activePreset === preset.id ? 'border-primary bg-primary/5 ring-1 ring-primary' : ''"
                :aria-pressed="activePreset === preset.id"
                @click="applyPreset(preset.scopes)"
              >
                <span class="block font-medium">{{ preset.label }}</span>
                <span class="block text-xs text-muted-foreground">{{ preset.description }}</span>
              </button>
            </div>
          </div>
          <fieldset class="space-y-1.5">
            <legend class="mb-1.5 text-sm font-medium">
              Scopes
            </legend>
            <div class="grid max-h-64 gap-1 overflow-y-auto rounded-lg border p-1 sm:grid-cols-2">
              <label
                v-for="scope in available"
                :key="scope"
                class="flex cursor-pointer items-start gap-2 rounded-md p-2 text-sm hover:bg-muted/60 has-checked:bg-primary/5"
              >
                <input
                  v-model="scopes"
                  type="checkbox"
                  class="mt-0.5 accent-primary"
                  :value="scope"
                >
                <span>
                  <span class="block font-mono text-xs font-medium">{{ scope }}</span>
                  <span
                    v-if="scopeDescriptions[scope]"
                    class="block text-xs text-muted-foreground"
                  >{{ scopeDescriptions[scope] }}</span>
                </span>
              </label>
            </div>
          </fieldset>
          <p
            v-if="createError"
            role="alert"
            class="text-sm text-destructive"
          >
            {{ createError }}
          </p>
          <DialogFooter>
            <Button
              type="submit"
              :disabled="busy || scopes.length === 0"
            >
              <KeyRound /> Create token
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </section>
</template>
