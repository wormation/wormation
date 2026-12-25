import { Info, Lightbulb, ListTodo, OctagonAlert, StickyNote, TriangleAlert } from '@lucide/vue'
import { normalizeColor } from '@/tables/values'
import type { Config } from './schema'

export const NOTE_MIN_WIDTH = 160
export const NOTE_MAX_WIDTH = 1600
export const NOTE_MIN_HEIGHT = 88
export const NOTE_MAX_HEIGHT = 1200
export const NOTE_DEFAULT_WIDTH = 200
export const NOTE_INITIAL_WIDTH = 260

export const NOTE_COLORS = [
  { name: 'amber', hex: '#FBBF24' }, { name: 'blue', hex: '#60A5FA' },
  { name: 'green', hex: '#4ADE80' }, { name: 'rose', hex: '#FB7185' },
  { name: 'purple', hex: '#C084FC' }, { name: 'orange', hex: '#FB923C' },
  { name: 'teal', hex: '#2DD4BF' }, { name: 'slate', hex: '#94A3B8' },
] as const

export const STICKY_NOTE_KINDS = [
  { kind: 'note', label: 'Note', title: 'Sticky Note', icon: StickyNote, color: 'amber' },
  { kind: 'info', label: 'Info', title: 'Info', icon: Info, color: 'blue' },
  { kind: 'tip', label: 'Tip', title: 'Tip', icon: Lightbulb, color: 'green' },
  { kind: 'warning', label: 'Warning', title: 'Warning', icon: TriangleAlert, color: 'orange' },
  { kind: 'danger', label: 'Danger', title: 'Danger', icon: OctagonAlert, color: 'rose' },
  { kind: 'todo', label: 'Todo', title: 'Todo', icon: ListTodo, color: 'purple' },
] as const

const kindOf = (config: Config) => STICKY_NOTE_KINDS.find(t => t.kind === config.kind) ?? STICKY_NOTE_KINDS[0]
export function changeKind(config: Config, kind: string): Config {
  const next: Config = { ...config, kind }
  if (config.color === kindOf(config).color) delete next.color
  return next
}

function luminance(hex: string) {
  const channel = (offset: number) => {
    const c = parseInt(hex.slice(offset, offset + 2), 16) / 255
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
  }
  return 0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5)
}

export function contrast(a: string, b: string) {
  const x = luminance(a)
  const y = luminance(b)
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05)
}

function foreground(bg: string) {
  const dark = contrast(bg, '#111827')
  const light = contrast(bg, '#F9FAFB')
  // Neither off-black nor off-white reaches AA on some midtones.
  if (Math.max(dark, light) < 4.5) return contrast(bg, '#000000') >= 4.5 ? '#000000' : '#FFFFFF'
  return dark > light ? '#111827' : '#F9FAFB'
}

export function noteSize(config: Config) {
  const clamp = (v: unknown, min: number, max: number) => typeof v === 'number' && Number.isFinite(v)
    ? Math.max(min, Math.min(max, Math.round(v))) : undefined
  return {
    width: clamp(config.width, NOTE_MIN_WIDTH, NOTE_MAX_WIDTH) ?? NOTE_DEFAULT_WIDTH,
    height: clamp(config.height, NOTE_MIN_HEIGHT, NOTE_MAX_HEIGHT),
  }
}

export function stickyNote(config: Config) {
  const type = kindOf(config)
  const hex = typeof config.color === 'string' && config.color.startsWith('#') ? normalizeColor(config.color) : undefined
  const preset = NOTE_COLORS.find(c => c.name === config.color) ?? NOTE_COLORS.find(c => c.name === type.color) ?? NOTE_COLORS[0]
  return {
    ...noteSize(config), type, color: hex ?? preset.name,
    text: typeof config.text === 'string' ? config.text : '',
    fontSize: config.fontSize === 'lg' || config.fontSize === 'md' ? config.fontSize : 'sm',
    showTitle: config.showTitle !== false,
    style: hex ? { '--note-bg': hex, '--note-fg': foreground(hex), '--note-accent': 'var(--note-fg)' }
      : { '--note-tint': preset.hex },
  }
}
