import { credentialClient, errorMessage } from '@/api/client'
import type { Directory, DirectoryProvider } from './directoryProvider'

function directory(path: string): Directory {
  return { kind: 'directory', name: path.split('/').at(-1) || '/', key: path, value: path }
}

function provider(protocol: 'ssh' | 'sftp', credentialId: string, jumpId?: string): DirectoryProvider {
  return {
    start: value => value && !value.includes('{{') ? value : undefined,
    async list(path, signal) {
      if (!credentialId || path?.includes('{{')) throw new Error('Choose a saved credential and a literal path.')
      try {
        const page = await credentialClient.browseRemoteDirectory({ protocol, credentialId, jumpId, path }, { signal, timeoutMs: 35000 })
        return { current: directory(page.path), ancestors: page.ancestors.map(directory), children: page.directories.map(directory) }
      } catch (e) {
        throw new Error(`${errorMessage(e)} You can still enter the path manually.`)
      }
    },
  }
}

export const SshDirectoryProvider = (credential: string, jump?: string) => provider('ssh', credential, jump || undefined)
export const SftpDirectoryProvider = (credential: string) => provider('sftp', credential)
