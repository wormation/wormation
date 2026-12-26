import { MAX_SOURCE_BYTES, sourceBytes } from './javascriptSource'

type FormatResult = { source: string; cursor: number } | { error: string }

// Prettier includes a source excerpt in the exception. Only show its position.
function formatError(error: unknown): string {
  if (error instanceof SyntaxError && 'loc' in error) {
    const loc = error.loc
    if (loc && typeof loc === 'object' && 'start' in loc) {
      const start = loc.start
      if (start && typeof start === 'object' && 'line' in start && typeof start.line === 'number'
        && 'column' in start && typeof start.column === 'number') {
        return `Cannot format code. Check the syntax at line ${start.line}, column ${start.column}.`
      }
    }
  }
  return 'Cannot format code. Check the JavaScript syntax and try again.'
}

export async function formatJavascript(source: string, cursorOffset: number): Promise<FormatResult> {
  if (sourceBytes(source) > MAX_SOURCE_BYTES) {
    return { error: 'Shorten the script to 64 KiB or less before formatting.' }
  }
  const modules = await Promise.all([
    import('prettier/standalone'), import('prettier/plugins/babel'), import('prettier/plugins/estree'),
  ]).catch(() => undefined)
  if (!modules) return { error: 'Could not load the formatter. Try again or reload the page.' }
  const [prettier, babel, estree] = modules
  try {
    const result = await prettier.formatWithCursor(source, {
      parser: 'babel', plugins: [babel, estree], cursorOffset,
      tabWidth: 2, semi: true, embeddedLanguageFormatting: 'off',
    })
    // Keep the editor's last line convention, including single-line starter scripts.
    const formatted = source.endsWith('\n') ? result.formatted : result.formatted.replace(/\n$/, '')
    if (sourceBytes(formatted) > MAX_SOURCE_BYTES) {
      return { error: 'The formatted script would exceed 64 KiB. Shorten it and try again.' }
    }
    return { source: formatted, cursor: Math.max(0, Math.min(result.cursorOffset, formatted.length)) }
  } catch (error) {
    return { error: formatError(error) }
  }
}
