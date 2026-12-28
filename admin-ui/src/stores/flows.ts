import { defineStore } from 'pinia'
import { computed, ref } from 'vue'

import { flowClient } from '@/api/client'
import { pluginRef } from '@/flow/schema'
import type { Flow, NodeType } from '@/gen/wormation/v1/flow_pb'

export const useFlowStore = defineStore('flows', () => {
  const flows = ref<Flow[]>([])
  const descriptors = ref<NodeType[]>([])
  const retiredIntegrations = ref<string[]>([])
  const guidedReplacements = ref<string[]>([])
  const nodeTypes = computed(() => descriptors.value.filter((t) => !t.replacement && (t.insertionDefault || t.behaviorVersion === undefined)))
  const versions = computed(() => new Map(descriptors.value.map((t) => [`${t.type}:${t.behaviorVersion ?? 1}`, t])))
  function resolve(data?: { type: string; behaviorVersion?: number }) {
    if (!data) return undefined
    const type = versions.value.get(`${data.type}:${data.behaviorVersion ?? 1}`)
    if (data.behaviorVersion !== undefined && type?.behaviorVersion !== data.behaviorVersion) return undefined
    return type
  }
  const loading = ref(false)
  const typeMap = computed(() => new Map(nodeTypes.value.map((t) => [t.type, t])))

  async function load() {
    loading.value = true
    try {
      flows.value = (await flowClient.listFlows({})).flows
    } finally {
      loading.value = false
    }
  }

  const devLinksEnabled = ref(false)
  const pluginsCompiling = ref(false)
  const compilingPackages = ref<Set<string>>(new Set())
  function isPluginCompiling(type?: string) {
    if (!type) return false
    const plugin = pluginRef(type)
    if (plugin?.source === 'devlink') return compilingPackages.value.has(plugin.package)
    return !!plugin && pluginsCompiling.value
  }
  async function loadNodeTypes(force = false) {
    if (force || nodeTypes.value.length === 0) {
      const catalog = await flowClient.listNodeTypes({ includeBehaviorVersions: true })
      descriptors.value = catalog.types
      retiredIntegrations.value = catalog.retiredIntegrations
      guidedReplacements.value = catalog.guidedReplacements
    }
  }

  return {
    flows,
    descriptors,
    retiredIntegrations,
    guidedReplacements,
    nodeTypes,
    typeMap,
    resolve,
    loading,
    load,
    loadNodeTypes,
    devLinksEnabled,
    pluginsCompiling,
    compilingPackages,
    isPluginCompiling,
  }
})
