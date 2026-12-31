import { isCollection, isScalar, parseDocument, visit } from 'yaml'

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

const bytes = (value: string) => new TextEncoder().encode(value).length

export function validateSkillText({ name, description, instructions }: {
  name: string; description: string; instructions: string
}) {
  if (!/^[\w-]{1,64}$/.test(name)) throw new Error('Use 1–64 ASCII letters, digits, underscores or hyphens for the skill name.')
  if (!description.trim() || description.includes('\0'))
    throw new Error('Provide a nonblank description without NUL.')
  // Count Unicode code points like Rust's str::chars, including supplementary characters.
  const length = Array.from(description).length
  if (length > 1024)
    throw new Error(`The description has ${length} characters. Shorten it to 1,024 characters or fewer.`)
  if (!instructions.trim() || bytes(instructions) > 16384 || instructions.includes('\0'))
    throw new Error('Provide Markdown instructions of up to 16,384 UTF-8 bytes without NUL.')
}

export function parseSkill(text: string) {
  const match = /^\uFEFF?---[ \t]*\n([\s\S]*?)\n---[ \t]*\n([\s\S]+)$/.exec(text.replace(/\r\n/g, '\n'))
  if (!match || text.includes('\0') || bytes(text) > 20000) throw new Error('Use YAML between --- markers followed by Markdown instructions, up to 20,000 bytes.')
  const doc = parseDocument(match[1])
  if (doc.errors.length || doc.warnings.length) throw new Error('Invalid or unsupported YAML front matter.')
  visit(doc, {
    Pair(_, pair) {
      if (!isScalar(pair.key) || typeof pair.key.value !== 'string') throw new Error('Use string keys in YAML.')
      if (/^(scripts?|includes?)$/i.test(pair.key.value)) throw new Error('Scripts and includes are not supported.')
    },
    Alias() { throw new Error('YAML aliases are not supported.') },
    Collection(_, node, path) {
      if (node.tag || path.filter(isCollection).length >= 16) throw new Error('Use at most 16 YAML levels and no tags.')
    },
    Scalar(_, node) {
      if (node.tag || String(node.value).includes('\0')) throw new Error('YAML tags and NUL are not supported.')
    },
  })
  const data: unknown = doc.toJS({ maxAliasCount: 0 })
  if (!record(data) || typeof data.name !== 'string' || typeof data.description !== 'string'
    || !data.name.trim() || !data.description.trim() || !match[2].trim()) {
    throw new Error('Include a name, description and Markdown instructions.')
  }
  validateSkillText({ name: data.name, description: data.description, instructions: match[2] })
  const ignored = Object.keys(data).filter(key => key !== 'name' && key !== 'description')
  return { name: data.name, description: data.description, instructions: match[2], ignored }
}
