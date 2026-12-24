import { errorMessage, pluginClient } from '@/api/client'
import type { DevPluginDirectory } from '@/gen/wormation/v1/plugin_pb'
import type { Directory, DirectoryProvider } from './directoryProvider'

function directory({ name, path }: DevPluginDirectory): Directory {
  return { kind: 'directory', name, key: path, value: path }
}

export const ServerDirectoryProvider: DirectoryProvider = {
  start: value => value || undefined,
  async list(path, signal) {
    try {
      const { current, ancestors, children, unavailable } = await pluginClient.browseDevPluginDirectories({ path }, { signal })
      return { current: current && directory(current), ancestors: ancestors.map(directory), children: children.map(directory), unavailable }
    } catch (error) {
      throw new Error(`${errorMessage(error)} You can still enter the path manually.`)
    }
  },
}
