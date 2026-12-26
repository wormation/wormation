import { Code, ConnectError } from '@connectrpc/connect'
import { useRoute, useRouter } from 'vue-router'

import { packageClient } from '@/api/client'
import type { PackageReleaseKey } from '@/gen/wormation/v1/flow_package_pb'

export const editDeployedVersionLabel = 'Edit deployed version'

export function usePackageDraftNavigation() {
  const router = useRouter()
  const route = useRoute()

  return async (release: PackageReleaseKey, hasDraft: boolean, mode: 'edit' | 'create') => {
    const { packageName, version, digest } = release
    const hideUnused = route.query.hideUnused
    if (!hasDraft) {
      try {
        await packageClient.seedPackageDraft({ packageName, version })
      } catch (failure) {
        // Another editor may have created the shared draft since the list loaded.
        if (ConnectError.from(failure).code !== Code.AlreadyExists) throw failure
      }
    }
    await router.push({
      name: 'package-draft', params: { name: packageName },
      query: mode === 'edit' ? { hideUnused, version, digest } : { hideUnused },
    })
  }
}
