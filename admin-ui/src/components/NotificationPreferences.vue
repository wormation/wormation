<script setup lang="ts">
import { Bell, Mail } from '@lucide/vue'
import { onMounted, onUnmounted, ref, shallowRef } from 'vue'
import { runClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import type { GetNotificationPreferencesResponse, UpdateNotificationPreferencesRequest } from '@/gen/wormation/v1/run_pb'
import { forgetPushDevice, pushActive, pushDevice, pushProblem, subscribe } from '@/lib/approvalPush'

const props = defineProps<{ email: string; tenant: string; identity: string }>()
const headers = { 'x-wormation-notification-context': props.identity }
type Action = Exclude<UpdateNotificationPreferencesRequest['action'], { case: undefined }>
const prefs = shallowRef<GetNotificationPreferencesResponse>()
const code = ref('')
const error = ref('')
const message = ref('')
const busy = ref(false)
const problem = ref(pushProblem())
const controller = new AbortController()
const signal = controller.signal

function update(action: Action) {
  signal.throwIfAborted()
  return runClient.updateNotificationPreferences({ deviceId: pushDevice(), action }, { headers, signal, timeoutMs: 25000 })
}

async function load() {
  problem.value = pushProblem()
  const read = () => runClient.getNotificationPreferences({ deviceId: pushDevice() }, { headers, signal, timeoutMs: 10000 })
  let next = await read()
  if (next.pushEnabled && !await pushActive()) {
    await update({ case: 'disablePush', value: true })
    next = await read()
  }
  if (signal.aborted) return
  prefs.value = next
  if (pushDevice() && !next.deviceInUse) await forgetPushDevice()
}

async function save(action?: Action | 'enablePush') {
  if (busy.value) return
  busy.value = true
  message.value = error.value = ''
  try {
    if (action === 'enablePush' && prefs.value) {
      const { subscription } = await subscribe(prefs.value.pushPublicKey, props.identity, signal)
      await update({ case: 'subscribeJson', value: JSON.stringify(subscription) })
      message.value = 'Push is enabled on this device.'
    } else if (action && action !== 'enablePush') {
      await update(action)
      if (action.case === 'testPush') message.value = 'The push service accepted the test. Check this device for delivery.'
      if (action.case === 'requestCode') message.value = 'Check your email for a code. It expires in ten minutes.'
      if (action.case === 'verifyCode' || action.case === 'disableEmail') code.value = ''
    }
    await load()
  } catch (e) {
    if (signal.aborted) return
    error.value = action === 'enablePush'
      ? pushProblem() || (Notification.permission === 'default'
        ? 'Permission was not granted. Push remains off.'
        : 'Push registration failed. Check site permissions and try again.')
      : e instanceof Error ? e.message : 'Could not load notification preferences.'
    if (action) {
      try { await load() } catch { prefs.value = undefined }
    } else prefs.value = undefined
  } finally {
    busy.value = false
  }
}

function refresh() { void save() }
onMounted(() => {
  refresh()
  window.addEventListener('focus', refresh, { signal })
  if (location.hash === '#notifications') document.getElementById('notifications')?.scrollIntoView()
})
onUnmounted(() => controller.abort())
</script>

<template>
  <section
    id="notifications"
    class="space-y-4 py-6"
    aria-labelledby="notifications-heading"
  >
    <div>
      <h2
        id="notifications-heading"
        class="text-base font-semibold"
      >
        Notifications
      </h2>
      <p class="text-muted-foreground">
        Approvals shows all requests assigned to you in {{ tenant }}. Choose how to hear about new production requests when you’re away.
      </p>
    </div>
    <template v-if="prefs">
      <div class="grid grid-cols-[auto_1fr_auto] items-start gap-x-3 gap-y-2">
        <Bell class="mt-0.5 size-4" />
        <label
          for="push-toggle"
          class="font-medium"
        >Push notifications on this device</label>
        <Switch
          id="push-toggle"
          :model-value="prefs.pushEnabled"
          :disabled="busy || (!prefs.pushEnabled && (!!problem || !prefs.pushPublicKey))"
          @update:model-value="save($event ? 'enablePush' : { case: 'disablePush', value: true })"
        />
        <div class="col-span-2 col-start-2 space-y-2">
          <p class="text-muted-foreground">
            {{ problem || (!prefs.pushPublicKey ? 'Your administrator needs to configure Web Push.' : 'Your browser can show alerts on the lock screen, even with this tab closed. Signing out turns off push on this browser for all your tenants.') }}
          </p>
          <template v-if="prefs.pushEnabled">
            <label class="flex items-center gap-2"><input
              type="checkbox"
              :checked="prefs.pushReminder"
              :disabled="busy"
              @change="save({ case: 'pushReminder', value: !prefs.pushReminder })"
            >Remind me one day before expiry</label>
            <Button
              size="sm"
              variant="outline"
              :disabled="busy || !prefs.pushPublicKey"
              @click="save({ case: 'testPush', value: true })"
            >
              Send test notification
            </Button>
            <p
              v-if="prefs.pushFailed"
              role="alert"
            >
              Push delivery failed. Check site permissions and send a test.
            </p>
          </template>
        </div>
      </div>
      <div class="grid grid-cols-[auto_1fr_auto] items-start gap-x-3 gap-y-2">
        <Mail class="mt-0.5 size-4" />
        <label
          for="email-toggle"
          class="font-medium"
        >Email me about new approvals</label>
        <Switch
          id="email-toggle"
          :model-value="prefs.emailEnabled"
          :disabled="busy || (!prefs.emailEnabled && (!prefs.emailAvailable || prefs.verificationPending))"
          @update:model-value="save($event ? { case: 'requestCode', value: true } : { case: 'disableEmail', value: true })"
        />
        <div class="col-span-2 col-start-2 min-w-0 space-y-2">
          <p class="break-words text-muted-foreground">
            {{ !prefs.emailAvailable ? 'Your administrator needs to configure email delivery.' : prefs.emailEnabled ? `Verified: ${email}` : `Verify ${email} to enable email alerts.` }}
          </p>
          <form
            v-if="prefs.verificationPending && !prefs.emailEnabled"
            class="flex flex-wrap gap-2"
            @submit.prevent="save({ case: 'verifyCode', value: code })"
          >
            <Input
              v-model="code"
              autocomplete="one-time-code"
              class="w-44"
              aria-label="Verification code"
              placeholder="Verification code"
              maxlength="64"
            />
            <Button
              type="submit"
              :disabled="busy || !code.trim()"
            >
              Verify email
            </Button>
            <Button
              type="button"
              variant="outline"
              :disabled="busy"
              @click="save({ case: 'requestCode', value: true })"
            >
              Resend code
            </Button>
            <Button
              type="button"
              variant="ghost"
              :disabled="busy"
              @click="save({ case: 'disableEmail', value: true })"
            >
              Cancel
            </Button>
          </form>
          <label
            v-if="prefs.emailEnabled"
            class="flex items-center gap-2"
          ><input
            type="checkbox"
            :checked="prefs.emailReminder"
            :disabled="busy"
            @change="save({ case: 'emailReminder', value: !prefs.emailReminder })"
          >Remind me one day before expiry</label>
          <p
            v-if="prefs.emailFailed"
            role="alert"
          >
            Email delivery failed. Check with your administrator.
          </p>
        </div>
      </div>
    </template>
    <p
      v-if="message"
      role="status"
    >
      {{ message }}
    </p>
    <p
      v-if="error"
      role="alert"
    >
      {{ error }}
    </p>
    <Button
      v-if="!prefs && !busy"
      variant="outline"
      @click="refresh"
    >
      Reload notifications
    </Button>
    <p
      v-if="!prefs && busy"
      role="status"
    >
      Loading notifications…
    </p>
  </section>
</template>
