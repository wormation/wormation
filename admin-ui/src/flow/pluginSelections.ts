import { toRaw } from 'vue'
import { type Config, type Field, parameterExpression } from './schema'

// Inspectors can unmount while the canvas keeps the same configuration.
// Track only field names for each immutable edit. Never serialize picker state.
const pickedFields = new WeakMap<Config, ReadonlySet<string>>()

export function hasPluginSelections(config: Config) {
  return pickedFields.has(toRaw(config))
}

export function updatePluginSelections(
  fields: readonly Field[], previous: Config, next: Config, edited: string, fromPicker = false,
) {
  const picked = new Set(pickedFields.get(toRaw(previous)))
  for (const field of fields) {
    if (!field.lookupVariants) continue
    if (edited === field.name) {
      if (fromPicker) picked.add(field.name)
      else picked.delete(field.name)
      continue
    }
    if (!picked.has(field.name)) continue
    if (edited === 'credential' || field.lookupVariants.some(v => v.parents.some(p =>
      p.name === edited || next[p.name] !== previous[p.name]))) {
      picked.delete(field.name)
      if (parameterExpression(next, field.name) === undefined) delete next[field.name]
    }
  }
  if (picked.size) pickedFields.set(toRaw(next), picked)
  return next
}
