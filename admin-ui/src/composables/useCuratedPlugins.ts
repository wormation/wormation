import { computed, onUnmounted, ref, shallowRef } from 'vue'
import { errorMessage, pluginClient } from '@/api/client'
import type { ListCuratedPluginsResponse } from '@/gen/wormation/v1/plugin_pb'

/** Screenshots come from the Wormation server, never from the catalog host. */
function imageCache() {
  const urls = new Map<string, Promise<string>>()
  return {
    load(name: string, sha256: string) {
      let url = urls.get(sha256)
      if (!url) {
        url = pluginClient.getCuratedImage({ package: name, sha256 }).then(({ data }) =>
          URL.createObjectURL(new Blob([new Uint8Array(data)], { type: 'image/webp' })))
        urls.set(sha256, url)
        // A failed image can be requested again.
        url.catch(() => urls.delete(sha256))
      }
      return url
    },
    clear() {
      for (const url of urls.values()) void url.then(value => URL.revokeObjectURL(value), () => undefined)
      urls.clear()
    },
  }
}
export type CuratedImages = ReturnType<typeof imageCache>

export function useCuratedPlugins() {
  const list = shallowRef<ListCuratedPluginsResponse>()
  const loading = ref(false)
  const error = ref('')
  const images = imageCache()
  let request = 0

  async function load(refresh = false) {
    const current = ++request
    loading.value = true
    error.value = ''
    try {
      const response = await pluginClient.listCuratedPlugins({ refresh })
      if (current === request) list.value = response
    } catch (failure) {
      if (current === request) error.value = errorMessage(failure)
    } finally {
      if (current === request) loading.value = false
    }
  }
  function reset() {
    request++
    list.value = undefined
    loading.value = false
    error.value = ''
    images.clear()
  }
  onUnmounted(reset)

  const byRepository = computed(() => new Map(list.value?.plugins.map(plugin => [String(plugin.repositoryId), plugin])))
  const byPackage = computed(() => new Map(list.value?.plugins.map(plugin => [plugin.package, plugin])))
  return { list, loading, error, images, load, reset, byRepository, byPackage }
}
