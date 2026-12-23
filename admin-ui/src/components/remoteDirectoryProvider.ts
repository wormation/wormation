import { credentialClient, errorMessage } from '@/api/client'
import type { Directory, FileProvider, FileEntry } from './directoryProvider'

function directory(path: string): Directory {
  return { kind: 'directory', name: path.split('/').at(-1) || '/', key: path, value: path }
}

function provider(protocol: 'ssh' | 'sftp' | 'ftp', credentialId: string, jumpId?: string, files = false): FileProvider {
  return {
    start(value) {
      if (!value || value.includes('{{')) return
      if (!files) return value
      const slash = value.lastIndexOf('/')
      return slash < 0 ? undefined : value.slice(0, slash) || '/'
    },
    destination(dir, name) {
      if (!dir.value || !name || name === '.' || name === '..' || name.includes('{{')
        || name.includes('\0') || name.includes('/') || name.includes('\\')) return
      return `${dir.value === '/' ? '' : dir.value}/${name}`
    },
    async list(path, signal) {
      if (!credentialId || path?.includes('{{')) throw new Error('Choose a saved credential and a literal path.')
      try {
        const page = await credentialClient.browseRemoteDirectory({ protocol, credentialId, jumpId, path, includeFiles: files }, { signal, timeoutMs: 35000 })
        if (files && !page.filesIncluded) throw new Error('File browsing is unavailable.')
        const regular = files ? page.files.map((value): FileEntry => ({
          kind: 'file', name: directory(value).name, key: value, value,
        })) : []
        return { current: directory(page.path), ancestors: page.ancestors.map(directory), children: [...page.directories.map(directory), ...regular] }
      } catch (e) {
        throw new Error(`${errorMessage(e)} You can still enter the path manually.`)
      }
    },
  }
}

export const SshDirectoryProvider = (credential: string, jump?: string, files = false) => provider('ssh', credential, jump || undefined, files)
export const SftpDirectoryProvider = (credential: string, files = false) => provider('sftp', credential, undefined, files)
export const FtpDirectoryProvider = (credential: string, files = false) => provider('ftp', credential, undefined, files)
