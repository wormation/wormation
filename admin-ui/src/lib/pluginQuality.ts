import { PluginQuality, type PluginVersion, type CuratedPlugin } from '@/gen/wormation/v1/plugin_pb'

export const qualityLevels = [
  { value: PluginQuality.PLATINUM, label: 'Platinum', meaning: 'Every offered operation verified against the real service' },
  { value: PluginQuality.GOLD, label: 'Gold', meaning: 'Easy to use, with pickers, clear help and examples' },
  { value: PluginQuality.SILVER, label: 'Silver', meaning: 'Reliable in production, with automated tests and safe upgrades' },
  { value: PluginQuality.BRONZE, label: 'Bronze', meaning: 'Works and requests only the access it needs' },
]

export function qualityLabel(level: PluginQuality) {
  return qualityLevels.find(item => item.value === level)?.label ?? 'Not rated'
}

export type InstallState = { kind: 'none' | 'tested' | 'other'; versions: PluginVersion[]; tested?: PluginVersion }

/** Compare installed versions with the release that the team tested. */
export function installState(entry: CuratedPlugin, installed: PluginVersion[]): InstallState {
  const versions = installed.filter(version => version.package === entry.package)
  const tested = versions.find(version => isTested(entry, version))
  return { kind: tested ? 'tested' : versions.length ? 'other' : 'none', versions, tested }
}

export function isTested(entry: CuratedPlugin, version: PluginVersion) {
  return version.package === entry.package && `v${version.version}` === entry.tag
    && sameRepository(entry, version) && version.origin?.bundleDigest === entry.bundleSha256
}

export function sameRepository(entry: CuratedPlugin, version: PluginVersion) {
  return !!version.origin && !version.origin.instanceId && !version.origin.sourceId
    && version.origin.repositoryId === entry.repositoryId
}
