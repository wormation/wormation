import { ref } from 'vue'
import { credentialClient, errorMessage } from '@/api/client'
import type { Credential } from '@/gen/wormation/v1/credential_pb'

/** One list per picker, or per review when several pickers share a draft. */
export function credentialOptions() {
  const credentials = ref<Credential[]>([])
  const savedOnly = ref<string[]>([])
  const error = ref('')
  const loading = ref(true)
  let request: Promise<void> | undefined

  async function load() {
    loading.value = true
    error.value = ''
    try {
      const result = await credentialClient.listCredentials({})
      credentials.value = result.credentials
      savedOnly.value = result.savedOnlyPluginTypes ?? []
    } catch (err) {
      credentials.value = []
      error.value = errorMessage(err)
    } finally {
      loading.value = false
    }
  }

  function remember(credential: Credential) {
    const index = credentials.value.findIndex(item => item.id === credential.id)
    if (index >= 0) credentials.value[index] = credential
    else credentials.value.push(credential)
  }

  return {
    credentials, savedOnly, error, loading, remember,
    ensure: () => request ??= load(),
    refresh: () => loading.value && request ? request : (request = load()),
  }
}
