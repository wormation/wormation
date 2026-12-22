<script setup lang="ts">
import { ref } from 'vue'
import { useRouter } from 'vue-router'

import { Button } from '@/components/ui/button'
import { useAuthStore } from '@/stores/auth'

const props = defineProps<{ path: string }>()
const auth = useAuthStore()
const router = useRouter()
const busy = ref(false)

async function retry() {
  busy.value = true
  try {
    await router.push(props.path)
  } finally {
    busy.value = false
  }
}

function signIn() {
  const redirect = props.path
  auth.clear()
  void router.push({ name: 'login', query: { redirect } })
}
</script>

<template>
  <div
    role="alert"
    class="flex h-full flex-col items-center justify-center gap-4 p-6 text-center"
  >
    <h1 class="text-lg font-semibold">
      Could not check your session
    </h1>
    <p class="text-sm text-muted-foreground">
      The server did not respond as expected. You are still signed in.
    </p>
    <div class="flex gap-2">
      <Button
        :disabled="busy"
        @click="retry"
      >
        Try again
      </Button>
      <Button
        variant="outline"
        :disabled="busy"
        @click="signIn"
      >
        Sign in again
      </Button>
    </div>
  </div>
</template>
