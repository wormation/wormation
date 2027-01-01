import { toast } from 'vue-sonner'
import { credentialClient, pluginClient } from '@/api/client'
import { useConfirm } from '@/composables/useConfirm'
import type { Credential, CredentialType } from '@/gen/wormation/v1/credential_pb'
import { notifyError } from '@/lib/errorNotifications'

const label = (type: CredentialType) => `${type.pluginPackage} ${type.pluginVersion}`

/** Other enabled versions of the plugin that owns this account. */
export function moveTargets(item: Credential, types: Map<string, CredentialType>) {
  const source = types.get(item.type)
  if (!source?.pluginPackage || source.credentialProvider || source.providerType
    || item.type.startsWith('plugin:devlink.')) return []
  return [...types.values()]
    .filter(type => type.type !== item.type && type.pluginPackage === source.pluginPackage
      && !type.unavailable && !type.credentialProvider && !type.type.startsWith('plugin:devlink.'))
    .map(type => ({ type, label: label(type), linked: item.linkedPluginTypes.includes(type.type) }))
}

/** Move an account to a version that may already use it. */
export function useCredentialMove(reload: () => Promise<void>) {
  const confirm = useConfirm()

  async function find(item: Credential, target: CredentialType) {
    let after = ''
    for (;;) {
      const page = await pluginClient.listPluginCredentials({
        package: target.pluginPackage, version: target.pluginVersion, after,
      })
      const candidate = page.candidates.find(c => c.id === item.id && c.targetType === target.type)
      if (candidate?.linked) return { installation: page.installation, candidate }
      if (candidate || !page.next || page.next === after) throw new Error(`${label(target)} can no longer use this account.`)
      after = page.next
    }
  }

  return async (item: Credential, target: CredentialType) => {
    const name = label(target)
    try {
      const [{ installation, candidate }, usage] = await Promise.all([
        find(item, target), credentialClient.listCredentialFlows({ credentialId: item.id }),
      ])
      const flows = [...new Set(usage.flows.map(flow => flow.name))]
      const shown = flows.slice(0, 5).join(', ')
      const source = `${candidate.sourcePackage} ${candidate.sourceVersion}`
      if (!await confirm({
        title: `Move to ${name}?`,
        message: `“${item.name}” will belong to ${name} instead of ${source}. Its ID, secrets and authorization stay the same. `
          + (shown ? `Used by: ${shown}${flows.length > 5 || usage.nextOffset !== undefined ? ' and more' : ''}. ` : '')
          + `Nodes on ${source} keep working. Later versions will be compared with ${name}.`,
        confirmLabel: 'Move credential',
      })) return
      await pluginClient.reviewPluginCredentials({
        installation,
        changes: [{
          id: item.id, targetType: target.type, revision: candidate.revision, grant: true, moveHere: true,
        }],
      })
      toast.success(`${item.name} now belongs to ${name}.`)
    } catch (error) {
      notifyError('Could not move credential', { error })
    }
    await reload()
  }
}
