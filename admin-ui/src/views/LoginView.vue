<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { CircleAlert, KeyRound, LogIn, UserPlus } from '@lucide/vue'
import { computed, nextTick, onMounted, onUnmounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { authClient, errorMessage } from '@/api/client'
import { safeDestination } from '@/api/session'
import AppLogo from '@/components/AppLogo.vue'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import GuideLink from '@/help/GuideLink.vue'
import { supportsPasskeys } from '@/lib/passkeys'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const router = useRouter()
const route = useRoute()

const email = ref('')
const password = ref('')
const confirmation = ref('')
const mode = ref<'checking' | 'setup' | 'login'>('checking')
const setup = computed(() => mode.value === 'setup')
const notice = ref('')
const retry = ref(false)
const error = ref(route.query.sso === 'failed' ? 'Single sign-on failed or expired. Try again.' : '')
const passwords = ref(false)
const passkeys = ref(false)
const controller = new AbortController()
const busy = ref(false)
const provider = ref<string>()
const redirect = computed(() => safeDestination(route.query.redirect))
const oidcUrl = computed(() => `/auth/oidc/start?next=${encodeURIComponent(redirect.value)}`)
let checkId = 0

function showLogin(message: string) {
  mode.value = 'login'
  password.value = confirmation.value = error.value = ''
  notice.value = message
}

async function checkSetup() {
  const id = ++checkId
  retry.value = false
  if (!['localhost', '127.0.0.1', '[::1]'].includes(window.location.hostname)) {
    mode.value = 'login'
    return
  }
  try {
    const result = await authClient.getSetupStatus({}, { timeoutMs: 5000 })
    if (id !== checkId) return
    if (result.available) {
      if (!setup.value) password.value = ''
      mode.value = 'setup'
    } else if (setup.value) showLogin('Setup is already complete.')
    else mode.value = 'login'
  } catch (err) {
    if (id !== checkId) return
    if (setup.value) showLogin('')
    mode.value = 'login'
    retry.value = ![Code.Unimplemented, Code.Unauthenticated, Code.PermissionDenied].includes(ConnectError.from(err).code)
  }
}

function refreshSetup() {
  if (setup.value && !busy.value) void checkSetup()
}

onMounted(async () => {
  window.addEventListener('focus', refreshSetup)
  void checkSetup()
  const result = await fetch('/auth/oidc', { signal: AbortSignal.timeout(5000) }).then(async (reply) => {
    const data: unknown = reply.ok ? await reply.json() : null
    return data
  }).catch(() => null)
  passwords.value = !(result && typeof result === 'object' && 'password_login_available' in result && result.password_login_available === false)
  passkeys.value = !!(result && typeof result === 'object' && 'passkey_login_available' in result
    && result.passkey_login_available === true && supportsPasskeys())
  if (result && typeof result === 'object' && 'label' in result && typeof result.label === 'string') {
    provider.value = result.label
  }
})
onUnmounted(() => {
  window.removeEventListener('focus', refreshSetup)
  controller.abort()
})

async function createAdministrator() {
  ++checkId
  try {
    await authClient.createFirstAdmin({ email: email.value.trim(), password: password.value }, { timeoutMs: 15000 })
    showLogin('Administrator created. Sign in to continue.')
  } catch (err) {
    const code = ConnectError.from(err).code
    if (code === Code.FailedPrecondition) showLogin('Setup is already complete.')
    else if (code === Code.InvalidArgument || code === Code.ResourceExhausted) error.value = errorMessage(err)
    else {
      await checkSetup()
      if (setup.value) error.value = 'Could not create the administrator. Try again.'
    }
  }
}

async function submit(method: 'password' | 'passkey' = 'password') {
  if (busy.value || mode.value === 'checking') return
  error.value = ''
  notice.value = ''
  busy.value = true
  try {
    if (setup.value) {
      if (password.value === confirmation.value) await createAdministrator()
      return
    }
    if (method === 'passkey') await auth.loginWithPasskey(controller.signal)
    else await auth.login(email.value, password.value)
    if (auth.needsTenantSelection) await router.replace({ name: 'select-tenant', query: { redirect: redirect.value } })
    else if (redirect.value.startsWith('/oauth/authorize?')) window.location.assign(redirect.value)
    else await router.replace(redirect.value)
  } catch (err) {
    error.value = method === 'passkey' && !(err instanceof ConnectError)
      ? 'Passkey sign-in did not finish. Try again or use another sign-in method.'
      : errorMessage(err)
  } finally {
    busy.value = false
    if (method === 'passkey' && error.value) {
      await nextTick()
      document.getElementById('passkey-login')?.focus()
    }
  }
}
</script>

<template>
  <div class="flex min-h-full flex-col items-center justify-center gap-6 py-6">
    <AppLogo variant="claim" />
    <p
      v-if="mode === 'checking'"
      role="status"
    >
      Checking sign-in options…
    </p>
    <form
      v-else
      class="flex w-[min(360px,90vw)] flex-col gap-3 rounded-xl border bg-card p-8 shadow-sm"
      @submit.prevent="submit()"
    >
      <div class="mb-2 flex items-center justify-between gap-2">
        <h1 class="text-xl font-semibold">
          {{ setup ? 'Create your administrator account' : 'Sign in' }}
        </h1>
        <GuideLink v-if="!auth.loggedIn" />
      </div>
      <p
        v-if="setup"
        class="text-sm text-muted-foreground"
      >
        This account manages your Wormation installation. Use your email to sign in.
      </p>
      <p
        v-if="notice"
        role="status"
        class="text-sm"
      >
        {{ notice }}
      </p>
      <Button
        v-if="retry"
        type="button"
        variant="outline"
        @click="checkSetup"
      >
        Retry setup check
      </Button>
      <Alert
        v-if="error"
        variant="destructive"
      >
        <CircleAlert />
        <AlertDescription>{{ error }}</AlertDescription>
      </Alert>
      <template v-if="setup || passwords">
        <Label for="email">Email</Label>
        <Input
          id="email"
          v-model="email"
          type="email"
          autocomplete="username"
          :disabled="busy"
          required
          autofocus
        />
        <Label for="password">Password</Label>
        <Input
          id="password"
          v-model="password"
          type="password"
          :autocomplete="setup ? 'new-password' : 'current-password'"
          :minlength="setup ? 8 : undefined"
          :disabled="busy"
          required
        />
        <template v-if="setup">
          <p class="text-xs text-muted-foreground">
            Use at least 8 characters.
          </p>
          <Label for="confirmation">Confirm password</Label>
          <Input
            id="confirmation"
            v-model="confirmation"
            type="password"
            autocomplete="new-password"
            :disabled="busy"
            required
          />
          <p
            v-if="confirmation && confirmation !== password"
            role="alert"
            class="text-sm text-destructive"
          >
            Passwords do not match.
          </p>
        </template>
        <Button
          type="submit"
          class="mt-2"
          :disabled="busy"
        >
          <template v-if="setup">
            <UserPlus /> Create administrator
          </template>
          <template v-else>
            <LogIn /> Sign in
          </template>
        </Button>
      </template>
      <Button
        v-if="passkeys && !setup"
        id="passkey-login"
        type="button"
        variant="outline"
        :disabled="busy"
        @click="submit('passkey')"
      >
        <KeyRound /> Sign in with a passkey
      </Button>
      <Button
        v-if="provider && !setup"
        as="a"
        variant="outline"
        :href="oidcUrl"
      >
        Sign in with {{ provider }}
      </Button>
    </form>
    <RouterLink
      to="/licenses"
      class="text-sm text-muted-foreground hover:underline"
    >
      Open-source licenses
    </RouterLink>
  </div>
</template>
