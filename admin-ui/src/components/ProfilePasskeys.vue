<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { KeyRound } from '@lucide/vue'
import { nextTick, onMounted, onUnmounted, ref } from 'vue'
import { authClient, errorMessage } from '@/api/client'
import { sessionExpired } from '@/api/session'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import type { Passkey } from '@/gen/wormation/v1/auth_pb'
import { registerPasskey, supportsPasskeys } from '@/lib/passkeys'

type Action = { kind: 'add' } | { kind: 'rename' | 'remove'; key: Passkey }
const action = ref<Action>()
const supported = supportsPasskeys()
const canRegister = ref(false)
const keys = ref<Passkey[]>([])
const name = ref('')
const password = ref('')
const error = ref('')
const failed = ref(false)
const busy = ref(false)
const message = ref('')
const controller = new AbortController()
const { signal } = controller
const dates = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })

async function load() {
  failed.value = false
  try {
    const result = await authClient.listPasskeys({}, { signal })
    keys.value = result.passkeys
    canRegister.value = result.canRegister
  } catch (e) {
    // Older servers can reject unknown methods in the permission middleware
    // before gRPC has a chance to return Unimplemented.
    const failure = ConnectError.from(e)
    const unsupported = failure.code === Code.Unimplemented
      || (failure.code === Code.PermissionDenied && failure.rawMessage === 'permission does not allow this operation')
    failed.value = !signal.aborted && !unsupported
  }
}

onMounted(load)
onUnmounted(() => {
  password.value = ''
  controller.abort()
})

async function edit(next?: Action) {
  action.value = next
  name.value = next?.kind === 'rename' ? next.key.name : ''
  password.value = error.value = message.value = ''
  await nextTick()
  document.getElementById(next ? (next.kind === 'remove' ? 'key-password' : 'key-name') : 'passkeys-heading')?.focus()
}

async function save() {
  const change = action.value
  if (!change || busy.value) return
  busy.value = true
  const secret = password.value
  password.value = error.value = ''
  try {
    if (change.kind === 'add') {
      await registerPasskey(name.value.trim(), secret, signal)
    } else if (change.kind === 'rename') {
      await authClient.renamePasskey({ id: change.key.id, name: name.value.trim(), password: secret }, { signal })
    } else {
      const { signedOut } = await authClient.removePasskey({ id: change.key.id, password: secret }, { signal })
      if (signedOut) return sessionExpired()
    }
    await edit()
    message.value = { add: 'Passkey added.', rename: 'Passkey renamed.', remove: 'Passkey removed.' }[change.kind]
    await load()
  } catch (e) {
    if (signal.aborted) return
    error.value = e instanceof ConnectError ? errorMessage(e) : 'Passkey setup did not finish. Try again.'
    await load()
  } finally {
    busy.value = false
    await nextTick()
    if (error.value) document.getElementById('key-password')?.focus()
  }
}
</script>

<template>
  <section
    v-if="failed || canRegister || keys.length || message"
    class="grid gap-3 py-6 text-sm"
  >
    <h2
      id="passkeys-heading"
      tabindex="-1"
      class="text-base font-semibold"
    >
      Passkeys
    </h2>
    <p class="text-muted-foreground">
      Sign in with your device or security key across tenants that allow local sign-in.
      Keep your password for recovery.
    </p>
    <p
      v-if="message"
      role="status"
    >
      {{ message }}
    </p>
    <div
      v-if="failed"
      role="alert"
    >
      Could not load passkeys.
      <Button
        variant="outline"
        @click="load"
      >
        Retry
      </Button>
    </div>
    <template v-else>
      <div
        v-for="key in keys"
        :key="key.id"
        class="flex flex-wrap items-center gap-2 rounded-md border p-3"
      >
        <div class="min-w-0 flex-1 basis-56 wrap-anywhere">
          <strong>{{ key.name }}</strong>{{ key.current ? ' · This session' : '' }}
          <p class="text-xs text-muted-foreground">
            Added {{ dates.format(new Date(key.createdAt)) }} · Last used: {{ key.lastUsedAt ? dates.format(new Date(key.lastUsedAt)) : 'Never' }}
          </p>
        </div>
        <Button
          variant="outline"
          size="sm"
          :disabled="!!action"
          :aria-label="`Rename ${key.name}`"
          @click="edit({ kind: 'rename', key })"
        >
          Rename
        </Button>
        <Button
          variant="outline"
          size="sm"
          :disabled="!!action"
          :aria-label="`Remove ${key.name}`"
          @click="edit({ kind: 'remove', key })"
        >
          Remove
        </Button>
      </div>
      <template v-if="canRegister && !action">
        <p v-if="!supported">
          Use a browser that supports passkeys to add one.
        </p>
        <p v-else-if="keys.length >= 10">
          Remove a passkey before adding another. You can have up to ten.
        </p>
        <Button
          v-else
          variant="outline"
          class="justify-self-start"
          @click="edit({ kind: 'add' })"
        >
          <KeyRound /> Add passkey
        </Button>
      </template>
      <form
        v-if="action"
        class="grid max-w-md gap-3"
        @submit.prevent="save"
      >
        <p
          v-if="action.kind === 'remove'"
          class="wrap-anywhere"
        >
          Remove <strong>{{ action.key.name }}</strong>? This signs out every session opened by this key{{ action.key.current ? ', including this one' : '' }}.
          Copies remain on your device or in your password manager.
        </p>
        <template v-else>
          <Label for="key-name">Passkey name</Label>
          <Input
            id="key-name"
            v-model="name"
            required
            maxlength="64"
            autocomplete="off"
            :disabled="busy"
          />
        </template>
        <Label for="key-password">Current password</Label>
        <Input
          id="key-password"
          v-model="password"
          type="password"
          required
          autocomplete="current-password"
          :disabled="busy"
        />
        <p
          v-if="error"
          class="text-destructive"
          role="alert"
        >
          {{ error }}
        </p>
        <div class="flex gap-2">
          <Button
            type="submit"
            :variant="action.kind === 'remove' ? 'destructive' : 'default'"
            :disabled="busy || (action.kind !== 'remove' && !name.trim())"
          >
            {{ { add: 'Create passkey', rename: 'Save name', remove: 'Remove passkey' }[action.kind] }}
          </Button>
          <Button
            type="button"
            variant="outline"
            :disabled="busy"
            @click="edit()"
          >
            Cancel
          </Button>
        </div>
      </form>
    </template>
  </section>
</template>
