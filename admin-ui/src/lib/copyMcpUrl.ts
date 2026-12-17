import { toast } from 'vue-sonner'

export async function copyMcpUrl(url: string) {
  try {
    await navigator.clipboard.writeText(url)
    toast.success('MCP URL copied')
  } catch {
    toast.error('Select the URL and copy it manually.')
  }
}
