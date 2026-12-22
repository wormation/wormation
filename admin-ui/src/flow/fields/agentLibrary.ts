import { parseDocument, visit } from 'yaml'

export function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export function entries(value: unknown): Record<string, unknown>[] {
  const parsed: unknown = typeof value === 'string' ? JSON.parse(value.trim() || '[]') : value ?? []
  if (!Array.isArray(parsed) || !parsed.every(record)) throw new Error('Expected a JSON array of objects.')
  return parsed
}

export function skillFile(name: string, description: string, instructions: string) {
  return `---\nname: ${JSON.stringify(name)}\ndescription: ${JSON.stringify(description)}\n---\n${instructions}`
}

export function parseSkill(text: string) {
  const match = /^\uFEFF?---[ \t]*\n([\s\S]*?)\n---[ \t]*\n([\s\S]+)$/.exec(text.replace(/\r\n/g, '\n'))
  if (!match || text.length > 20000) throw new Error('Use YAML between --- markers followed by Markdown instructions, under 20 KB.')
  const doc = parseDocument(match[1], { stringKeys: true })
  if (doc.errors.length || doc.warnings.length) throw new Error('Invalid or unsupported YAML front matter.')
  visit(doc, {
    Pair(_, pair) {
      if (/^(scripts?|includes?)$/i.test(String(pair.key))) throw new Error('Scripts and includes are not supported.')
    },
  })
  const data: unknown = doc.toJS({ maxAliasCount: 0 })
  if (!record(data) || typeof data.name !== 'string' || typeof data.description !== 'string'
    || !data.name.trim() || !data.description.trim() || !match[2].trim()) {
    throw new Error('Include a name, description and Markdown instructions.')
  }
  const ignored = Object.keys(data).filter(key => key !== 'name' && key !== 'description')
  return { name: data.name, description: data.description, instructions: match[2], ignored }
}
