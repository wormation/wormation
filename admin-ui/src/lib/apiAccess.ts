/**
 * Static catalog for the API tokens page: the public APIs a token unlocks,
 * copy-ready connection snippets and human-readable scope descriptions.
 */

import { docsUrl } from './docs'

export type SnippetLanguage = 'shell' | 'json' | 'toml' | 'ts'

export interface Snippet {
  id: string
  label: string
  language: SnippetLanguage
  /** File name or command context shown in the snippet header. */
  file: string
  /** One sentence on where the snippet goes. */
  hint: string
  code: string
}

export type ApiId = 'mcp' | 'grpc' | 'cli' | 'webhook'

export interface ApiSurface {
  id: ApiId
  name: string
  tagline: string
  description: string
  protocol: string
  endpoint: string
  audience: string
  scopes: string[]
  docs: string
  snippets: Snippet[]
}

const TOKEN_ENV = '${WORMATION_API_TOKEN}'

export const scopeDescriptions: Record<string, string> = {
  'flows:read': 'Read flows, node types and expression docs; validate graphs.',
  'flows:write': 'Create and edit drafts, publish and toggle production triggers.',
  'flows:purge': 'Permanently purge archived flows and their history.',
  'runs:read': 'Read execution history, statuses, node data and traces.',
  'runs:execute': 'Start, retry and cancel runs, including webhook calls.',
  'credentials:read': 'List credential names, IDs and types (never secrets).',
  'tables:read': 'Read internal tables, rows and saved views.',
  'tables:write': 'Create, update and delete internal table rows.',
  'tables:manage': 'Change internal table schemas.',
  admin: 'Issue service tokens and administer MCP workflow endpoints.',
}

export interface ScopePreset {
  id: string
  label: string
  description: string
  scopes: string[]
}

export const scopePresets: ScopePreset[] = [
  { id: 'observe', label: 'Read-only', description: 'Inspect flows and executions', scopes: ['flows:read', 'runs:read'] },
  { id: 'agent', label: 'AI agent', description: 'Build, run and debug flows', scopes: ['flows:read', 'flows:write', 'runs:read', 'runs:execute', 'credentials:read'] },
  { id: 'trigger', label: 'Trigger only', description: 'Start runs from another system', scopes: ['runs:execute'] },
]

function mcpSnippets(endpoint: string): Snippet[] {
  const remoteServers = `{
  "mcpServers": {
    "wormation": {
      "url": "${endpoint}",
      "headers": {
        "Authorization": "Bearer ${TOKEN_ENV}"
      }
    }
  }
}`
  return [
    {
      id: 'claude-code',
      label: 'Claude Code',
      language: 'shell',
      file: 'Terminal',
      hint: 'Registers the server for the current project. Add --scope user to use it everywhere.',
      code: `claude mcp add --transport http wormation ${endpoint} \\
  --header "Authorization: Bearer ${TOKEN_ENV}"`,
    },
    {
      id: 'claude-desktop',
      label: 'Claude Desktop',
      language: 'json',
      file: 'claude_desktop_config.json',
      hint: 'Open Settings → Developer → Edit config, add the server and restart the app.',
      code: remoteServers,
    },
    {
      id: 'cursor',
      label: 'Cursor · Windsurf · Zed',
      language: 'json',
      file: 'mcp.json',
      hint: 'Most MCP-capable editors accept this remote server shape.',
      code: remoteServers,
    },
    {
      id: 'opencode',
      label: 'OpenCode',
      language: 'json',
      file: 'opencode.json',
      hint: 'OpenCode expands {env:…} from your shell environment.',
      code: `{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "wormation": {
        "type": "remote",
        "url": "${endpoint}",
        "oauth": false,
        "headers": {
          "Authorization": "Bearer {env:WORMATION_API_TOKEN}"
        }
      }
    }
  }
}`,
    },
    {
      id: 'antigravity',
      label: 'Antigravity',
      language: 'json',
      file: '~/.gemini/config/mcp_config.json',
      hint: 'Use .agents/mcp_config.json instead to scope the server to one project.',
      code: `{
  "mcpServers": {
    "wormation": {
      "serverUrl": "${endpoint}",
      "headers": {
        "Authorization": "Bearer ${TOKEN_ENV}"
      }
    }
  }
}`,
    },
    {
      id: 'vibe',
      label: 'Vibe',
      language: 'shell',
      file: 'Terminal',
      hint: 'Adds the server to ~/.vibe/config.toml.',
      code: `vibe mcp add wormation \\
  --url ${endpoint} \\
  --transport streamable-http \\
  --header "Authorization: Bearer ${TOKEN_ENV}"`,
    },
    {
      id: 'mcp-curl',
      label: 'Test with curl',
      language: 'shell',
      file: 'Terminal',
      hint: 'Lists the tools the server exposes; a JSON reply confirms the token works.',
      code: `curl -s ${endpoint} \\
  -H "Authorization: Bearer $WORMATION_API_TOKEN" \\
  -H "Content-Type: application/json" \\
  -H "Accept: application/json, text/event-stream" \\
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'`,
    },
  ]
}

export function apiSurfaces(origin: string): ApiSurface[] {
  const mcpEndpoint = `${origin}/mcp`
  return [
    {
      id: 'mcp',
      name: 'MCP server',
      tagline: 'For AI agents and coding assistants',
      description: 'Agents discover node types, build and validate flows, start runs and debug executions through Model Context Protocol tools.',
      protocol: 'Streamable HTTP',
      endpoint: mcpEndpoint,
      audience: 'Claude, Cursor, OpenCode and other MCP clients',
      scopes: ['flows:read', 'flows:write', 'runs:execute', 'runs:read'],
      docs: docsUrl('ai-agents'),
      snippets: mcpSnippets(mcpEndpoint),
    },
    {
      id: 'grpc',
      name: 'gRPC-Web API',
      tagline: 'For scripts and custom integrations',
      description: 'The same typed Protobuf API the Admin UI uses: flows, runs, tables and credential metadata. Each method checks the token’s scopes.',
      protocol: 'gRPC-Web · Protobuf',
      endpoint: `${origin}/wormation.v1.*`,
      audience: 'Any language with a gRPC-Web or Connect client',
      scopes: ['flows:read', 'runs:read'],
      docs: docsUrl('architecture'),
      snippets: [
        {
          id: 'buf-curl',
          label: 'buf curl',
          language: 'shell',
          file: 'Terminal',
          hint: 'Run from a Wormation checkout so --schema can read the proto/ contract.',
          code: `buf curl --protocol grpcweb --schema proto \\
  -H "Authorization: Bearer $WORMATION_API_TOKEN" \\
  ${origin}/wormation.v1.FlowService/ListFlows`,
        },
        {
          id: 'typescript',
          label: 'TypeScript',
          language: 'ts',
          file: 'client.ts',
          hint: 'Uses @connectrpc/connect-web with clients generated from proto/wormation/v1.',
          code: `import { createClient } from '@connectrpc/connect'
import { createGrpcWebTransport } from '@connectrpc/connect-web'
import { FlowService } from './gen/wormation/v1/flow_pb'

const transport = createGrpcWebTransport({
  baseUrl: '${origin}',
  interceptors: [(next) => (req) => {
    req.header.set('Authorization', \`Bearer \${process.env.WORMATION_API_TOKEN}\`)
    return next(req)
  }],
})

const flows = createClient(FlowService, transport)
console.log(await flows.listFlows({}))`,
        },
      ],
    },
    {
      id: 'cli',
      name: 'wormationctl',
      tagline: 'For terminals and CI pipelines',
      description: 'Check an installation, find flows, review flow health and inspect failed executions from a shell.',
      protocol: 'CLI over gRPC-Web',
      endpoint: origin,
      audience: 'Operators, developers and CI jobs',
      scopes: ['flows:read', 'runs:read'],
      docs: docsUrl('wormationctl'),
      snippets: [
        {
          id: 'ctl',
          label: 'Quick start',
          language: 'shell',
          file: 'Terminal',
          hint: 'Install once with cargo install --locked --path crates/cli from a Wormation checkout.',
          code: `export WORMATION_URL=${origin}
export WORMATION_API_TOKEN=wmt_…

wormationctl whoami
wormationctl flow find 'order intake'
wormationctl run list --status failed --limit 20`,
        },
      ],
    },
    {
      id: 'webhook',
      name: 'Webhooks',
      tagline: 'For systems that start flows',
      description: 'Start an enabled flow with a JSON payload. Webhook triggers in the editor can also expose their own URL and authentication.',
      protocol: 'HTTP POST · JSON',
      endpoint: `${origin}/hooks/{flow_id}`,
      audience: 'CRMs, shops, monitoring and other services',
      scopes: ['runs:execute'],
      docs: docsUrl('triggers'),
      snippets: [
        {
          id: 'hook-curl',
          label: 'curl',
          language: 'shell',
          file: 'Terminal',
          hint: 'Replace FLOW_ID with the ID from the flow’s URL in the editor.',
          code: `curl -X POST ${origin}/hooks/$FLOW_ID \\
  -H "Authorization: Bearer $WORMATION_API_TOKEN" \\
  -H "Content-Type: application/json" \\
  -d '{"order_id": 42}'`,
        },
      ],
    },
  ]
}

function escapeHtml(text: string): string {
  return text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;')
}

const TOKEN_PATTERNS: Record<SnippetLanguage, RegExp> = {
  json: /("(?:[^"\\]|\\.)*")(\s*:)?|\b(true|false|null|-?\d+(?:\.\d+)?)\b/g,
  toml: /("(?:[^"\\]|\\.)*")|(#.*$)/gm,
  shell: /('(?:[^'])*'|"(?:[^"\\]|\\.)*")|(\$\{?[A-Z_]+\}?)|(^|\s)(--?[a-z][\w-]*)|(#.*$)/gm,
  ts: /('(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`)|\b(import|from|const|await|return)\b|(\/\/.*$)/gm,
}

const span = (cls: string, text: string) => `<span class="${cls}">${escapeHtml(text)}</span>`

/** Minimal, dependency-free syntax highlighting. Returns escaped HTML. */
export function highlight(code: string, language: SnippetLanguage): string {
  const pattern = TOKEN_PATTERNS[language]
  let html = ''
  let last = 0
  for (const match of code.matchAll(pattern)) {
    const index = match.index ?? 0
    html += escapeHtml(code.slice(last, index))
    const [all] = match
    if (language === 'json') {
      if (match[1]) html += span(match[2] ? 'tok-key' : 'tok-string', match[1]) + escapeHtml(match[2] ?? '')
      else html += span('tok-literal', all)
    } else if (language === 'toml') {
      html += span(match[1] ? 'tok-string' : 'tok-comment', all)
    } else if (language === 'shell') {
      if (match[1]) html += span('tok-string', all)
      else if (match[2]) html += span('tok-var', all)
      else if (match[4]) html += escapeHtml(match[3] ?? '') + span('tok-flag', match[4])
      else html += span('tok-comment', all)
    } else {
      if (match[1]) html += span('tok-string', all)
      else if (match[2]) html += span('tok-keyword', all)
      else html += span('tok-comment', all)
    }
    last = index + all.length
  }
  return html + escapeHtml(code.slice(last))
}
