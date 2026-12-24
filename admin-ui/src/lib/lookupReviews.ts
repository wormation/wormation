function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

// Keep exact names, paths and pointers visible alongside publisher labels.
export function lookupReviews(source?: string): Map<string, string> {
  const reviews = new Map<string, string>()
  if (!source) return reviews
  let kinds: unknown
  try { kinds = JSON.parse(source) } catch { return reviews }
  if (!record(kinds)) return reviews
  for (const [kind, data] of Object.entries(kinds)) {
    if (!record(data) || !record(data.routes) || !record(data.labels)) continue
    const labels = data.labels
    const label = (name: string) => {
      const text = labels[name]
      if (typeof text !== 'string') return name
      return `${text.replace(/\p{Bidi_Control}/gu, '')} (${name})`
    }
    for (const [field, d] of Object.entries(data.routes)) {
      if (!record(d) || typeof d.path !== 'string' || !Array.isArray(d.label)
        || !d.label.every((x: unknown) => typeof x === 'string') || typeof d.value !== 'string') continue
      const parts = [`Look up ${label(field)}`, `GET ${d.path}`]
      const sends: string[] = []
      for (const [, name] of d.path.matchAll(/\{(\w+)\}/g)) if (name) sends.push(label(name))
      if (record(d.query)) {
        for (const [key, spec] of Object.entries(d.query)) {
          if (!record(spec)) continue
          if (typeof spec.field === 'string') sends.push(`${key}=${label(spec.field)}${spec.optional ? ' (optional)' : ''}`)
          else sends.push(`${key}=${JSON.stringify(spec.value)}`)
        }
      }
      if (typeof d.search === 'string') sends.push(`${d.search}=search text`)
      if (record(d.page)) {
        if (d.page.param) sends.push(`${d.page.param}=page number`)
        if (d.page.size) sends.push(`${d.page.size}=25`)
        if (d.page.cursor) sends.push(`${d.page.cursor}=cursor from ${d.page.next}`)
      }
      if (sends.length) parts.push(`sends ${sends.join(', ')}`)
      parts.push(`reads ${d.items || 'root array'}`)
      if (record(d.within) && typeof d.within.field === 'string') {
        parts.push(`where ${d.within.match} matches ${label(d.within.field)}, reads ${d.within.items}`)
      }
      parts.push(`shows ${d.label.map(p => p || 'row').join(' or ')}${typeof d.detail === 'string' ? `, ${d.detail || 'row'}` : ''}`,
        `stores ${d.value || 'row'}`)
      reviews.set(`${kind}:choices:${field}`, parts.join(' · '))
    }
  }
  return reviews
}
