<script setup lang="ts">
import { computed } from 'vue'
import DirectoryPicker from '@/components/DirectoryPicker.vue'
import { SshDirectoryProvider } from '@/components/remoteDirectoryProvider'
import { useAuthStore } from '@/stores/auth'

const props = defineProps<{
  label: string, inputId: string, credential?: string, jump?: string, operation?: string, readonly?: boolean
}>()
const model = defineModel<string>({ required: true })
const auth = useAuthStore()
const provider = computed(() => SshDirectoryProvider(props.credential ?? '', props.jump))
const identity = computed(() => JSON.stringify([auth.user?.tenantId, props.credential, props.jump, props.operation]))
</script>
<template>
  <DirectoryPicker
    :key="identity"
    v-model="model"
    :provider="provider"
    :label="label"
    :input-id="inputId"
    :disabled="readonly"
    :browse-disabled="!credential || auth.tenantContextStale || !!auth.switchingTenant"
  />
</template>
