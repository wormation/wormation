import { Code, ConnectError } from '@connectrpc/connect'
import { type LocationQuery, useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { packageClient } from '@/api/client'
import { useConfirmChoice } from '@/composables/useConfirm'
import type { PackageReleaseKey } from '@/gen/wormation/v1/flow_package_pb'
import { formatPackageVersion } from '@/lib/packageVersion'

export const editDeployedVersionLabel = 'Edit deployed version'

export function packageEditQuery({ version, digest, hideUnused, newRelease }: LocationQuery) {
  return { version, digest, hideUnused, newRelease }
}

type Action =
  | { mode: 'edit'; release: PackageReleaseKey; hasDraft: boolean }
  | { mode: 'create'; release: PackageReleaseKey; deprecated?: boolean }
  | { mode: 'prepare'; packageName: string; release?: PackageReleaseKey }

export function usePackageDraftNavigation(refresh: (name: string) => void) {
  const router = useRouter()
  const route = useRoute()
  const choose = useConfirmChoice()

  return async (action: Action) => {
    const packageName = action.mode === 'prepare' ? action.packageName : action.release.packageName
    const editable = action.mode === 'create' && action.deprecated ? undefined : action.release
    const editLabel = editable && `Edit ${formatPackageVersion(editable.version)}`
    const hideUnused = route.query.hideUnused
    let edit = action.mode === 'edit'
    function prompt(concurrent = false) {
      const create = action.mode === 'create' && !concurrent
      const label = create ? 'Create new draft' : 'Prepare new release'
      const source = create
        ? `Start a shared draft of ${packageName} from the current deployment of ${formatPackageVersion(action.release.version)} for a new release.`
        : `Use the shared draft of ${packageName} for a new release. It includes changes saved by other editors and may be based on another version.`
      const shortcut = editLabel ? ` To fix the deployed version, choose ${editLabel}.` : ''
      return choose({
        title: concurrent ? 'Another editor created a draft' : `${label}?`,
        message: `${source}${shortcut} Nothing goes live until you publish.`,
        alternateLabel: editLabel, confirmLabel: label,
      })
    }
    if (action.mode !== 'edit') {
      const choice = await prompt()
      if (!choice) return
      edit = choice === 'alternate'
    }
    try {
      if (action.mode === 'prepare' || (action.mode === 'edit' && action.hasDraft)) {
        // A stale row must never turn a request to resume work into creation.
        await packageClient.getPackageDraft({ packageName })
      } else {
        try {
          await packageClient.seedPackageDraft({ packageName, version: action.release.version })
        } catch (failure) {
          if (ConnectError.from(failure).code !== Code.AlreadyExists) throw failure
          refresh(packageName)
          if (!edit) {
            const choice = await prompt(true)
            if (!choice) return
            edit = choice === 'alternate'
          }
          await packageClient.getPackageDraft({ packageName })
        }
      }
    } catch (failure) {
      if (ConnectError.from(failure).code !== Code.NotFound) throw failure
      refresh(packageName)
      toast.error('The shared draft or selected release is no longer available. Review the refreshed choices.')
      return
    }
    await router.push({
      name: 'package-draft', params: { name: packageName },
      query: edit && editable
        ? { hideUnused, version: editable.version, digest: editable.digest }
        : { hideUnused, newRelease: '1' },
    })
  }
}
