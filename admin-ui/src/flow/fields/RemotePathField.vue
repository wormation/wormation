<script setup lang="ts">
import { computed } from 'vue'
import DirectoryPicker from '@/components/DirectoryPicker.vue'
import FilePicker from '@/components/FilePicker.vue'
import { SftpDirectoryProvider, SshDirectoryProvider } from '@/components/remoteDirectoryProvider'
import { useAuthStore } from '@/stores/auth'

const props = defineProps<{
  label: string, inputId: string, credential?: string, jump?: string, operation?: string, readonly?: boolean
  file?: boolean, sftp?: boolean
}>()
const model = defineModel<string>({ required: true })
const auth = useAuthStore()
const provider = computed(() => props.sftp ? SftpDirectoryProvider(props.credential ?? '', true)
  : SshDirectoryProvider(props.credential ?? '', props.jump, props.file))
const identity = computed(() => JSON.stringify([auth.user?.tenantId, props.credential, props.jump, props.operation]))
</script>
<template>
  <component
    :is="file ? FilePicker : DirectoryPicker"
    :key="identity"
    v-model="model"
    :mode="operation === 'upload' ? 'destination' : 'existing'"
    :provider="provider"
    :label="label"
    :input-id="inputId"
    :disabled="readonly"
    :browse-disabled="!credential || auth.tenantContextStale || !!auth.switchingTenant"
  />
</template>
