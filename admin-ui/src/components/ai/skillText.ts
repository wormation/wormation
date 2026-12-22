import type { AgentSkill } from '@/gen/wormation/v1/credential_pb'

export function skillText(s: Pick<AgentSkill, 'name' | 'description' | 'instructions' | 'aliases' | 'purposes'>) {
  return [
    `Name: ${s.name}`, `When to use it: ${s.description}`,
    ...s.aliases.map(alias => `Tool: ${alias} — ${Object.hasOwn(s.purposes, alias) ? s.purposes[alias] : ''}`),
    '', s.instructions,
  ].join('\n')
}
