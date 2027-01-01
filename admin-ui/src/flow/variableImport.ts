import { useConfirm } from '@/composables/useConfirm'

export function confirmTenantReferences(document: unknown) {
  const pending = [document]
  let variables = false
  let hasKeys = false
  const keys = new Set<string>()
  while (pending.length) {
    const node = pending.pop()
    if (typeof node === 'string' && node.includes('{{')) {
      for (const match of node.matchAll(/\bkv\s*\(\s*['"]([\w.:/-]+)['"]\s*\)/g)) {
        hasKeys = true
        if (match[1]) keys.add(match[1])
      }
    }
    if (!node || typeof node !== 'object') continue
    if ('type' in node && 'config' in node && node.config && typeof node.config === 'object') {
      if (node.type === 'core.variable' && 'scope' in node.config && node.config.scope === 'tenant') variables = true
      if (node.type === 'core.kvStore') {
        hasKeys = true
        if ('key' in node.config && typeof node.config.key === 'string' && /^[\w.:/-]{1,255}$/.test(node.config.key)) keys.add(node.config.key)
      }
    }
    for (const child of Object.values(node)) pending.push(child)
  }
  if (!variables && !hasKeys) return true
  const resources = [variables && 'variables', hasKeys && 'keys'].filter(Boolean).join(' and ')
  const examples = keys.size ? ` Check ${[...keys].slice(0, 3).join(', ')}${keys.size > 3 ? ' and other keys' : ''}.` : ''
  return useConfirm()({
    title: hasKeys ? 'Import shared key references?' : 'Import shared variable references?',
    message: `These workflows can read or change shared ${resources} in the destination tenant. Stored values are not copied.${examples}`,
    confirmLabel: 'Import',
  })
}
