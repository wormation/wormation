import { Check, Dot, X } from '@lucide/vue'

import { InternalCheckboxGlyph, InternalColumnKind as Kind, InternalFilterOperator as Op, InternalIndexMode as Mode, type InternalColumnSpec } from '@/gen/wormation/v1/table_pb'

export { Kind, Op }

export const kindLabels: Record<Kind, string> = {
  [Kind.UNSPECIFIED]: 'Unknown',
  [Kind.VARCHAR]: 'Short text',
  [Kind.TEXT]: 'Long text',
  [Kind.INT]: 'Whole number',
  [Kind.BIGINT]: 'Large whole number',
  [Kind.FLOAT]: 'Decimal number',
  [Kind.BOOLEAN]: 'Yes / No',
  [Kind.JSON]: 'JSON',
  [Kind.DATE]: 'Date',
  [Kind.DATETIME]: 'Date and time',
  [Kind.TIMESTAMP]: 'Date and time with time zone',
  [Kind.TIME]: 'Time',
  [Kind.MONEY]: 'Money',
  [Kind.LINK]: 'Link to table',
  [Kind.RATING]: 'Rating',
  [Kind.COLOR]: 'Color',
  [Kind.SINGLE_SELECT]: 'Single select',
  [Kind.MULTI_SELECT]: 'Multi-select',
  [Kind.TAGS]: 'Tags',
  [Kind.URL]: 'URL',
  [Kind.EMAIL]: 'Email',
  [Kind.PHONE]: 'Phone number',
  [Kind.UUID]: 'UUID',
  [Kind.EXTERNAL_ID]: 'External ID',
  [Kind.IP_ADDRESS]: 'IP address',
  [Kind.DECIMAL]: 'Decimal',
  [Kind.PERCENTAGE]: 'Percentage',
  [Kind.DURATION]: 'Duration',
}

export const MAX_INDEXES = 8

/** Links are indexed automatically and JSON cannot be indexed. */
export function isIndexable(kind: Kind) {
  return ![Kind.LINK, Kind.JSON].includes(kind)
}

export function supportsIndex(kind: Kind, mode: Mode) {
  return mode === Mode.NONE || (isIndexable(kind) && !(mode === Mode.UNIQUE && isCollection(kind)))
}

export function indexHint(kind?: Kind) {
  if (isCollection(kind)) return 'Standard uses GIN for Contains any and Contains all. Unique is unavailable because a cell can hold several entries.'
  if (kind === Kind.LINK) return 'Links are indexed automatically.'
  if (kind === Kind.JSON) return 'JSON cannot be indexed.'
  if (isText(kind)) return 'Equals and Unique ignore case. Upsert keys match literally, so a change of case may cause a conflict.'
  if (kind === Kind.EMAIL) return 'Equals and Unique ignore case, including before @.'
  if (kind === Kind.PHONE) return 'Equals and Unique ignore spaces, parentheses and hyphens. Leading zeros and + matter.'
  if (kind === Kind.URL || kind === Kind.EXTERNAL_ID) return 'Equals and Unique match the entire value, including case.'
  if (kind !== undefined && ordered.has(kind)) return 'Speeds up selective equality and range filters. Unique compares the stored value.'
  return 'Speeds up selective equality filters. Unique compares the stored value.'
}

export function contactAction(kind: Kind | undefined, text: string) {
  if (!text || /\p{Cc}/u.test(text)) return
  if (kind === Kind.URL && /^https?:\/\/[^/?#@]+(?:[/?#]|$)/i.test(text) && !/[\s\\]/u.test(text)) {
    try {
      const url = new URL(text)
      if (url.hostname && !url.username && !url.password && ['http:', 'https:'].includes(url.protocol)) {
        return { label: 'Open URL', href: text, target: '_blank' }
      }
    } catch { return }
  }
  if (kind === Kind.EMAIL && text.length <= 254) {
    const [local, domain, extra] = text.split('@')
    if (extra === undefined && local && local.length <= 64 && domain
      && local.split('.').every(atom => /^[a-z0-9!#$%&'*+/=?^_`{|}~-]+$/i.test(atom))
      && domain.split('.').every(label => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i.test(label))) {
      return { label: 'Compose email', href: `mailto:${encodeURIComponent(local)}@${domain}` }
    }
  }
  if (kind === Kind.PHONE && text.length <= 64 && /^\+?(?:[\d -]|\(\d+\))+$/.test(text)) {
    const digits = text.replace(/[ ()-]/g, '')
    if (/^\+?\d{1,15}$/.test(digits)) return { label: 'Call', href: `tel:${digits}` }
  }
}

const exact = [Kind.DECIMAL, Kind.PERCENTAGE, Kind.DURATION]
const ordered = new Set([Kind.INT, Kind.BIGINT, Kind.FLOAT, Kind.DATE, Kind.DATETIME, Kind.TIMESTAMP, Kind.TIME, Kind.MONEY, Kind.RATING, ...exact])

export function durationLabel(raw: string) {
  if (!/^\d{1,19}$/.test(raw)) return raw
  const ms = BigInt(raw)
  const hours = String(ms / 3600000n).padStart(2, '0')
  const minutes = String(ms / 60000n % 60n).padStart(2, '0')
  const seconds = String(ms / 1000n % 60n).padStart(2, '0')
  return `${hours}:${minutes}:${seconds}.${String(ms % 1000n).padStart(3, '0')}`
}

export function normalizeColor(value: string) {
  return /^#?[0-9a-f]{6}$/i.test(value) ? `#${value.replace(/^#/, '').toUpperCase()}` : undefined
}

export function checkboxIcon(glyph: InternalCheckboxGlyph) {
  if (glyph === InternalCheckboxGlyph.X) return X
  if (glyph === InternalCheckboxGlyph.DOT) return Dot
  return Check
}

export function selectOptions(spec: InternalColumnSpec) {
  const settings = spec.settings?.presentation
  return settings?.case === 'singleSelect' || settings?.case === 'multiSelect' ? settings.value.options : []
}

export function isCollection(kind?: Kind) {
  return kind === Kind.MULTI_SELECT || kind === Kind.TAGS
}

export function stringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every(entry => typeof entry === 'string')
}

export function collectionEntries(spec: InternalColumnSpec, encoded: string) {
  const entries: unknown = JSON.parse(encoded || '[]')
  if (!stringArray(entries)) return []
  const options = new Map(selectOptions(spec).map(option => [option.key, option]))
  return entries.map(key => {
    const option = options.get(key)
    return { key, color: option?.color, label: option ? option.label + (option.archived ? ' (Archived)' : '') : key }
  })
}

export function collectionIssue(spec: InternalColumnSpec, value: unknown, filter = false) {
  if (!stringArray(value) || value.length > 100) return 'Expected an array of up to 100 strings.'
  if (filter && !value.length) return 'Choose at least one entry.'
  const seen = new Set<string>()
  for (const raw of value) {
    const key = spec.kind === Kind.TAGS ? raw.trim() : raw
    if (spec.kind === Kind.TAGS) {
      if (!key || [...key].length > 100 || /\p{Cc}/u.test(raw)) return 'Use 1–100 characters per tag without controls.'
    } else if (!selectOptions(spec).some(o => o.key === key)) return 'Unknown multi-select key.'
    if (seen.has(key)) return 'Duplicate entry.'
    seen.add(key)
  }
  return ''
}

export function columnKindLabel(spec?: InternalColumnSpec) {
  const setting = spec?.settings?.presentation
  if (setting?.case === 'decimal') return `Decimal (${setting.value.precision ?? 19}, ${setting.value.scale ?? 4})`
  return spec?.settings?.presentation.case === 'checkbox' ? 'Checkbox' : kindLabels[spec?.kind ?? Kind.UNSPECIFIED]
}

/** Types whose values often need more room than a cell. */
export function isLongValue(kind: Kind | undefined) {
  return kind === Kind.TEXT || kind === Kind.JSON
}

export function isText(kind: Kind | undefined) {
  return kind === Kind.TEXT || kind === Kind.VARCHAR
}

export function isNumeric(kind: Kind | undefined) {
  return kind === Kind.INT || kind === Kind.BIGINT || kind === Kind.FLOAT || kind === Kind.MONEY || (kind !== undefined && exact.includes(kind))
}

export function tableFilterOptions(kind: Kind) {
  const temporal = [Kind.DATE, Kind.DATETIME, Kind.TIMESTAMP, Kind.TIME].includes(kind)
  const options = [
    { value: String(Op.EMPTY), label: 'Is empty' },
    { value: String(Op.NOT_EMPTY), label: 'Is not empty' },
  ]
  if (isCollection(kind)) {
    options.push(
      { value: String(Op.CONTAINS_ANY), label: 'Contains any' },
      { value: String(Op.CONTAINS_ALL), label: 'Contains all' },
      { value: String(Op.CONTAINS_NONE), label: 'Contains none' },
    )
  } else if (kind === Kind.BOOLEAN) {
    options.push(
      { value: String(Op.IS_TRUE), label: 'Is true' },
      { value: String(Op.IS_FALSE), label: 'Is false' },
      { value: String(Op.EQUAL), label: 'Equals' },
    )
  } else {
    options.push({ value: String(Op.EQUAL), label: kind === Kind.DATE ? 'On' : 'Equals' }, { value: String(Op.NOT_EQUAL), label: kind === Kind.DATE ? 'Not on' : 'Not equals' })
  }
  if (isText(kind)) {
    options.push(
      { value: String(Op.CONTAINS), label: 'Contains' },
      { value: String(Op.NOT_CONTAINS), label: 'Not contains' },
      { value: String(Op.STARTS_WITH), label: 'Starts with' },
      { value: String(Op.NOT_STARTS_WITH), label: 'Not starts with' },
      { value: String(Op.ENDS_WITH), label: 'Ends with' },
      { value: String(Op.NOT_ENDS_WITH), label: 'Not ends with' },
    )
  }
  if (ordered.has(kind)) {
    options.push(
      { value: String(Op.LESS), label: temporal ? 'Before' : 'Less than' },
      { value: String(Op.GREATER), label: temporal ? 'After' : 'Greater than' },
      { value: String(Op.RANGE), label: 'Inclusive range' },
    )
  }
  return options
}

export function filterTakesValue(operator: number) {
  return [Op.EQUAL, Op.CONTAINS, Op.LESS, Op.GREATER, Op.RANGE, Op.STARTS_WITH, Op.ENDS_WITH, Op.CONTAINS_ANY, Op.CONTAINS_ALL, Op.CONTAINS_NONE,
    Op.NOT_EQUAL, Op.NOT_CONTAINS, Op.NOT_STARTS_WITH, Op.NOT_ENDS_WITH].includes(operator)
}

export function controlValue(encoded: string | undefined, kind: Kind): string {
  if (encoded === undefined) return ''
  if (isCollection(kind)) return encoded
  if (kind === Kind.JSON) return encoded
  const value: unknown = JSON.parse(encoded)
  return typeof value === 'string' || typeof value === 'boolean' || typeof value === 'number' ? String(value) : encoded
}

export function encodeValue(value: string, kind: Kind): string {
  if (isCollection(kind)) {
    if (!stringArray(JSON.parse(value || '[]'))) throw new Error('Expected a list of strings.')
    return value || '[]'
  }
  if (kind === Kind.JSON) {
    // Validate syntax while preserving the original numeric lexemes.
    JSON.parse(value)
    return value
  }
  if (kind === Kind.INT || kind === Kind.FLOAT || kind === Kind.RATING) {
    const number = Number(value)
    if (kind === Kind.RATING && (!Number.isInteger(number) || number < 1 || number > 10)) {
      throw new Error('Enter a whole rating from 1 to 10.')
    }
    if (!value.trim() || !Number.isFinite(number) || (kind === Kind.INT && !Number.isInteger(number))) {
      throw new Error(kind === Kind.FLOAT ? 'Enter a finite number.' : 'Enter a whole number.')
    }
    return JSON.stringify(number)
  }
  if (kind === Kind.COLOR) {
    const color = normalizeColor(value)
    if (!color) throw new Error('Enter a six-digit hex color (#RRGGBB).')
    return JSON.stringify(color)
  }
  if (kind === Kind.SINGLE_SELECT && !value) throw new Error('Choose a single-select option.')
  if (kind === Kind.BOOLEAN) return value === 'true' ? 'true' : 'false'
  if (kind === Kind.DATETIME && value.length === 16) return JSON.stringify(`${value}:00`)
  return JSON.stringify(value)
}
