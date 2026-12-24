export type Directory = { kind: 'directory', name: string, key: string, value?: string }
export type FileEntry = { kind: 'file', name: string, key: string, value: string }
export type Listing = {
  current?: Directory
  ancestors: Directory[]
  children: (Directory | FileEntry)[]
  unavailable?: { path: string, reason: string }[]
}
export interface DirectoryProvider {
  start(value: string): string | undefined
  list(key: string | undefined, signal: AbortSignal): Promise<Listing>
}
export interface FileProvider extends DirectoryProvider {
  destination(directory: Directory, basename: string): string | undefined
}
