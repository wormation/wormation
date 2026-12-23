import { credentialClient } from '@/api/client'
import type { GrpcDefinition } from '@/gen/wormation/v1/credential_pb'

const POLL_MS = 500

/** Loads a server's definition on a worker. Rejects when `signal` aborts. */
export async function reflectDefinition(endpoint: string, credentialId: string | undefined, signal: AbortSignal): Promise<GrpcDefinition> {
  const { jobId } = await credentialClient.beginGrpcReflection({ endpoint, credentialId }, { signal })
  for (;;) {
    await new Promise(resolve => setTimeout(resolve, POLL_MS))
    signal.throwIfAborted()
    const { definition, error } = await credentialClient.getGrpcReflection({ jobId }, { signal })
    if (error) throw new Error(error)
    if (definition) return definition
  }
}

export async function uploadDefinition(files: readonly File[], signal: AbortSignal) {
  const sources = await Promise.all(files.map(async file => ({ name: file.name, text: await file.text() })))
  return inspect({ files: sources }, signal)
}

export async function inspect(request: { files?: { name: string; text: string }[]; descriptor?: string; method?: string }, signal?: AbortSignal) {
  const { definition } = await credentialClient.inspectGrpcDefinition(request, { signal })
  if (!definition) throw new Error('Invalid service definition')
  return definition
}

/** True for a JSON field that nobody has filled in yet. */
export function isBlankObject(value: unknown) {
  if (value == null || value === '') return true
  if (typeof value === 'string') return /^\s*(\{\s*\})?\s*$/.test(value)
  return typeof value === 'object' && !Array.isArray(value) && !Object.keys(value).length
}

export function formatMessage(json: string) {
  return JSON.stringify(JSON.parse(json), null, 2)
}
