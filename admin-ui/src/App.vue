<script setup lang="ts">
import { Sparkles } from '@lucide/vue'
import { computed, defineAsyncComponent, ref, watch } from 'vue'
import { useRoute } from 'vue-router'

import AppHeader from '@/components/AppHeader.vue'
import ConfirmHost from '@/components/ConfirmHost.vue'
import NotificationHost from '@/components/NotificationHost.vue'
import SessionCheckFailed from '@/components/SessionCheckFailed.vue'
import { Button } from '@/components/ui/button'
import { provideAppAssistant } from '@/composables/useAppAssistant'
import { guideDestination } from '@/help/topics'
import { provideQuickActions } from '@/composables/useQuickActions'
import { provideGuide } from '@/help/useGuide'
import { useAuthStore } from '@/stores/auth'

const GuideDialog = defineAsyncComponent(() => import('@/help/GuideDialog.vue'))
const route = useRoute()
const auth = useAuthStore()
const { available, openEditor } = provideAppAssistant()
const AssistantPanel = defineAsyncComponent(() => import('@/flow/AssistantPanel.vue'))
const asking = ref(false)
const topic = computed(() => route.meta.help ?? guideDestination(route.params.topic, route.hash)?.topic ?? 'home')
watch([() => route.path, available, topic], () => { asking.value = false })
provideQuickActions()
const { current, close } = provideGuide()
const guideUsed = ref(false)
watch(current, () => { guideUsed.value = true }, { once: true })
watch(() => route.path, () => {
  if (route.name !== 'guide') close()
}, { flush: 'sync' })
watch(() => auth.tenantContextStale, (stale) => {
  if (stale && !auth.hasTenantEdits()) auth.reloadTenant()
})
</script>

<template>
  <div class="flex h-full flex-col">
    <AppHeader
      v-if="!auth.needsTenantSelection"
      :inert="auth.tenantContextStale"
    >
      <Button
        v-if="available && (route.name !== 'flow' || openEditor)"
        variant="ghost"
        size="icon-sm"
        title="Flow assistant"
        aria-label="Flow assistant"
        aria-haspopup="dialog"
        @click="openEditor ? openEditor() : asking = true"
      >
        <Sparkles />
      </Button>
    </AppHeader>
    <AssistantPanel
      v-if="available && asking && route.name !== 'flow'"
      v-model:open="asking"
      :context="{ topic }"
    />
    <div
      v-if="auth.tenantContextStale"
      role="alert"
      class="flex flex-wrap items-center gap-3 border-b bg-muted p-3 text-sm"
    >
      The active tenant changed in another tab. Reload to continue, or switch back in that tab to keep editing here.
      <Button
        size="sm"
        @click="auth.reloadTenant"
      >
        Reload
      </Button>
    </div>
    <main
      class="min-h-0 flex-1"
      :inert="auth.tenantContextStale"
    >
      <SessionCheckFailed
        v-if="auth.unverifiedPath"
        :path="auth.unverifiedPath"
      />
      <RouterView v-else />
    </main>
    <NotificationHost />
    <ConfirmHost />
    <GuideDialog v-if="guideUsed" />
  </div>
</template>
