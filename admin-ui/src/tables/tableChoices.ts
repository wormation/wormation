import { folderPath } from '@/flow/directory'
import type { ListTablesResponse } from '@/gen/wormation/v1/table_pb'

export type TableChoice = { value: string; label: string; icon?: string; description?: string; aliases?: string[] }

export function tableLocation(folderId: string | undefined, path?: readonly string[]) {
  if (!folderId) return 'Unfiled'
  return path?.length ? folderPath(path) : 'Folder unavailable'
}

export function tableChoices({ tables, folders = [] }: ListTablesResponse, exclude?: string): TableChoice[] {
  const paths = new Map(folders.map(f => [f.id, f.path]))
  return tables.filter(t => t.id !== exclude).map(({ id, name, icon, folderId }) => {
    const description = tableLocation(folderId, paths.get(folderId ?? ''))
    return { value: id, label: name, description, aliases: [description], icon }
  }).sort((a, b) => a.label.localeCompare(b.label) || a.description.localeCompare(b.description)
    || a.value.localeCompare(b.value))
}
