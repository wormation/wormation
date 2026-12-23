import { defineStore } from 'pinia'
import { computed, ref } from 'vue'

import { flowClient } from '@/api/client'
import type { Flow, NodeType } from '@/gen/wormation/v1/flow_pb'

export const useFlowStore = defineStore('flows', () => {
  const flows = ref<Flow[]>([])
  const descriptors = ref<NodeType[]>([])
  const retiredIntegrations = ref<string[]>([])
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
    if (type.startsWith('devlink.')) {
      const pkg = type.slice('devlink.'.length).split('.')[0]
      return !!pkg && compilingPackages.value.has(pkg)
    }
    return type.startsWith('tenantpkg.') && pluginsCompiling.value
  }
  async function loadNodeTypes(force = false) {
    if (force || nodeTypes.value.length === 0) {
      const catalog = await flowClient.listNodeTypes({ includeBehaviorVersions: true })
      descriptors.value = catalog.types
      retiredIntegrations.value = catalog.retiredIntegrations
    }
  }

  return {
    flows,
    descriptors,
    retiredIntegrations,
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
