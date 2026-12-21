import { AlignLeft, AtSign, Braces, Calculator, CalendarClock, CalendarDays, Clock, Coins, ExternalLink, Fingerprint, Globe, Hash, Link2, ListFilter, ListOrdered, Network, Palette, Phone, SquareCheck, Star, Tag, ToggleLeft, Type, type LucideIcon } from '@lucide/vue'

import type { InternalFieldSettings } from '@/gen/wormation/v1/table_pb'
import { Kind, kindLabels, normalizeColor } from '@/tables/values'

/** Checkbox is a second presentation of Boolean, so it has no kind of its own. */
export type ColumnChoice = Exclude<Kind, Kind.UNSPECIFIED> | 'checkbox'
export type ColumnType = { choice: ColumnChoice; icon: LucideIcon; example: string; hint?: string; aliases?: string }

export const columnCategories: { value: string; label: string; types: ColumnType[] }[] = [
  {
    value: 'text',
    label: 'Text & contact',
    types: [
      { choice: Kind.VARCHAR, icon: Type, example: 'Maya Patel', aliases: 'string varchar name title' },
      { choice: Kind.TEXT, icon: AlignLeft, example: 'Please call after 3 pm.', aliases: 'string paragraph notes multiline' },
      { choice: Kind.EMAIL, icon: AtSign, example: 'maya@example.org', aliases: 'mail address contact' },
      { choice: Kind.PHONE, icon: Phone, example: '+49 (30) 123-456', aliases: 'telephone mobile contact' },
      { choice: Kind.URL, icon: ExternalLink, example: 'https://example.org/A', aliases: 'website web link address http' },
    ],
  },
  {
    value: 'numbers',
    label: 'Numbers',
    types: [
      { choice: Kind.INT, icon: Hash, example: '42', aliases: 'integer int count quantity' },
      { choice: Kind.BIGINT, icon: ListOrdered, example: '9223372036854775807', aliases: 'integer bigint long' },
      { choice: Kind.FLOAT, icon: Calculator, example: '3.14', hint: 'Approximate', aliases: 'float double real' },
      { choice: Kind.DECIMAL, icon: Calculator, example: '123456789012345.6789', hint: 'Fixed precision and scale', aliases: 'exact numeric' },
      { choice: Kind.MONEY, icon: Coins, example: '19.9900', aliases: 'currency price amount' },
      { choice: Kind.PERCENTAGE, icon: Calculator, example: '12.5%', aliases: 'percent rate' },
    ],
  },
  {
    value: 'choices',
    label: 'Choices',
    types: [
      { choice: Kind.BOOLEAN, icon: ToggleLeft, example: 'Yes', aliases: 'boolean bool true false' },
      { choice: 'checkbox', icon: SquareCheck, example: 'Checked, unchecked, or empty', aliases: 'boolean bool tick done' },
      { choice: Kind.SINGLE_SELECT, icon: ListFilter, example: 'Needs review', hint: 'One predefined option', aliases: 'enum dropdown status choice' },
      { choice: Kind.MULTI_SELECT, icon: ListFilter, example: 'Hardware, Accessories', hint: 'Predefined options', aliases: 'enum dropdown choices list' },
      { choice: Kind.TAGS, icon: Tag, example: 'urgent, refund', hint: 'Free-form entries', aliases: 'labels keywords list' },
      { choice: Kind.RATING, icon: Star, example: '4 out of 5', aliases: 'score stars' },
      { choice: Kind.COLOR, icon: Palette, example: '#2468AC', aliases: 'colour hex swatch' },
    ],
  },
  {
    value: 'dates',
    label: 'Date & time',
    types: [
      { choice: Kind.DATE, icon: CalendarDays, example: '2026-03-19', aliases: 'day calendar' },
      { choice: Kind.DATETIME, icon: CalendarClock, example: '2026-03-19T14:30:00', aliases: 'datetime timestamp local' },
      { choice: Kind.TIMESTAMP, icon: Globe, example: '2026-03-19T14:30:00+01:00', aliases: 'timestamp timestamptz offset utc instant' },
      { choice: Kind.TIME, icon: Clock, example: '14:30:00', hint: 'Clock reading', aliases: 'hour' },
      { choice: Kind.DURATION, icon: Clock, example: '25:01:01.005', hint: 'Elapsed time', aliases: 'interval milliseconds timer' },
    ],
  },
  {
    value: 'data',
    label: 'Links & data',
    types: [
      { choice: Kind.LINK, icon: Link2, example: 'Customers → Maya Patel', aliases: 'relation reference foreign key lookup' },
      { choice: Kind.EXTERNAL_ID, icon: Tag, example: 'SKU-00042', aliases: 'identifier key sku' },
      { choice: Kind.UUID, icon: Fingerprint, example: '3da63be4-a867-4e27-a2d5-0aca3a7e0574', aliases: 'guid identifier' },
      { choice: Kind.IP_ADDRESS, icon: Network, example: '2001:db8::1', aliases: 'ipv4 ipv6 host network' },
      { choice: Kind.JSON, icon: Braces, example: '{"priority":"high"}', aliases: 'object array structured' },
    ],
  },
]

export const columnTypes = columnCategories.flatMap(({ types }) => types)

export function choiceLabel(choice: ColumnChoice) {
  return choice === 'checkbox' ? 'Checkbox' : kindLabels[choice]
}

/** Every word must match. Exact labels come first, then label prefixes, labels and aliases. */
export function searchColumnTypes(query: string) {
  const text = query.trim().toLowerCase().replace(/\s+/g, ' ')
  if (!text) return []
  const rank = (type: ColumnType) => {
    const label = choiceLabel(type.choice).toLowerCase()
    if (label === text) return 0
    if (label.startsWith(text)) return 1
    if (label.includes(text)) return 2
    const words = `${label} ${type.hint?.toLowerCase() ?? ''} ${type.aliases ?? ''}`
    return text.split(' ').every((word) => words.includes(word)) ? 3 : undefined
  }
  return columnTypes.flatMap((type) => {
    const order = rank(type)
    return order === undefined ? [] : [{ type, order }]
  }).sort((a, b) => a.order - b.order).map(({ type }) => type)
}

export type SettingsIssue = { message: string; field: string; index?: number }

/** Checks the whole draft, including entries on pages that are not rendered. */
export function settingsIssue(kind: Kind, settings?: InternalFieldSettings): SettingsIssue | undefined {
  const current = settings?.presentation
  const badColor = (color?: string) => !!color && !normalizeColor(color)
  const colorMessage = 'Enter a six-digit hex color (#RRGGBB).'
  if (current?.case === 'decimal') {
    const { precision = 19, scale = 4 } = current.value
    if (!Number.isInteger(precision) || precision < 1 || precision > 38) return { field: 'precision', message: 'Precision must be a whole number from 1 to 38.' }
    if (!Number.isInteger(scale) || scale < 0 || scale > precision) return { field: 'scale', message: `Scale must be a whole number from 0 to ${precision}.` }
  }
  if (current?.case === 'rating') {
    const { max = 5, color } = current.value
    if (!Number.isInteger(max) || max < 2 || max > 10) return { field: 'max', message: 'Maximum rating must be a whole number from 2 to 10.' }
    if (badColor(color)) return { field: 'color', message: colorMessage }
  }
  if (current?.case === 'checkbox' && badColor(current.value.color)) return { field: 'color', message: colorMessage }
  if (current?.case === 'color') {
    const used = new Set<string>()
    for (const [index, { color }] of current.value.swatches.entries()) {
      const value = normalizeColor(color)
      if (!value) return { index, field: 'color', message: `Swatch ${index + 1}: ${colorMessage}` }
      if (used.has(value)) return { index, field: 'color', message: `Swatch ${index + 1}: This color is already in the list.` }
      used.add(value)
    }
  }
  if (kind !== Kind.SINGLE_SELECT && kind !== Kind.MULTI_SELECT) return
  const options = current?.case === 'singleSelect' || current?.case === 'multiSelect' ? current.value.options : []
  if (!options.length) return { field: 'add', message: 'Add at least one option.' }
  const labels = new Set<string>()
  const keys = new Set<string>()
  for (const [index, option] of options.entries()) {
    const issue = (field: string, message: string) => ({ index, field, message: `Option ${index + 1}: ${message}` })
    const label = option.label.trim().toLowerCase()
    if (!label) return issue('label', 'Enter a label.')
    if (labels.has(label)) return issue('label', 'This label is already used.')
    if (!/^[a-z0-9][a-z0-9_-]{0,63}$/.test(option.key)) return issue('key', 'Start the key with a lowercase letter or digit, then use only those, _ or -.')
    if (keys.has(option.key)) return issue('key', 'This key is already used.')
    if (badColor(option.color)) return issue('color', colorMessage)
    labels.add(label)
    keys.add(option.key)
  }
}
