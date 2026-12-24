export type Dialect = 'PostgreSQL' | 'MySQL' | 'MariaDB' | 'SQL Server' | 'Oracle'
export const sqlDragType = 'application/x-wormation-sql-name'

export interface SqlBrowserState {
  namespace?: string
  expanded: { path: string[]; search: string; offset: number }[]
}

/** The schema new users start in. MySQL and MariaDB have databases instead. */
export function defaultSchema(dialect: Dialect) {
  return ({ PostgreSQL: 'public', 'SQL Server': 'dbo' } as Partial<Record<Dialect, string>>)[dialect]
}

export function identifier(dialect: Dialect, ...names: string[]) {
  if (dialect === 'SQL Server') return names.map(name => `[${name.replaceAll(']', ']]')}]`).join('.')
  const mark = dialect === 'PostgreSQL' || dialect === 'Oracle' ? '"' : '`'
  return names.map(name => mark + name.replaceAll(mark, mark + mark) + mark).join('.')
}
