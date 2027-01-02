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
  'tables:read': 'Read internal tables and saved views, and read or export rows.',
  'kv:read': 'Read shared key-value entries.',
  'kv:write': 'Change shared key-value entries. Requires kv:read.',
  'environment-variables:write': 'Add, edit and remove variables in registered, unprotected environments.',
  'tables:write': 'Create, update and delete internal table rows.',
  'tables:manage': 'Change internal table schemas.',
  'dashboards:read': 'View dashboards and execute saved panels.',
  'dashboards:write': 'Create, edit, duplicate and delete dashboards.',
  admin: 'Administer environments, including protected values, and MCP workflow endpoints. Bundle transfers also require flows:write.',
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

export function oauthSnippets(url: string, requested: readonly string[] = ['flows:read']): Snippet[] {
  const json = (config: object) => JSON.stringify(config, null, 2)
  const scopes = requested.join(' ')
  const check = 'This example relies on client discovery. Check the requested scopes at sign-in. If the client omits scopes, access defaults to inspection.'
  return [
    {
      id: 'claude-code', label: 'Claude Code', language: 'json', file: '.mcp.json',
      hint: 'Merge into the project configuration. Open /mcp, select wormation and authenticate.',
      code: json({ mcpServers: { wormation: { type: 'http', url, oauth: { scopes } } } }),
    },
    {
      id: 'codex', label: 'OpenAI Codex', language: 'toml', file: '~/.codex/config.toml',
      hint: 'Run codex mcp login wormation, then check /mcp.',
      code: `[mcp_servers.wormation]\nurl = ${JSON.stringify(url)}\noauth_resource = ${JSON.stringify(url)}\nscopes = ${JSON.stringify(requested)}`,
    },
    {
      id: 'opencode', label: 'OpenCode v2', language: 'json', file: 'opencode.json',
      hint: 'Merge into your configuration. Open /mcps, select wormation and sign in.',
      code: json({ $schema: 'https://opencode.ai/config.json', mcp: { servers: { wormation: { type: 'remote', url, oauth: { scope: scopes } } } } }),
    },
    {
      id: 'vibe', label: 'Mistral Vibe', language: 'shell', file: 'Terminal',
      hint: 'Run the command to open browser sign-in.',
      code: `vibe mcp add wormation --url '${url.replaceAll("'", "'\\''")}' ${requested.map(s => `--scope ${s}`).join(' ')}`,
    },
    {
      id: 'claude-desktop', label: 'Claude Desktop', language: 'shell', file: 'Remote connector URL',
      hint: `In Settings → Connectors, add a custom connector with this public URL. Choose OAuth and automatic registration (DCR). ${check}`,
      code: url,
    },
    {
      id: 'cursor', label: 'Cursor', language: 'json', file: '.cursor/mcp.json',
      hint: `Enable the server and follow the sign-in prompt. ${check}`,
      code: json({ mcpServers: { wormation: { url } } }),
    },
    {
      id: 'vscode', label: 'VS Code / GitHub Copilot', language: 'json', file: '.vscode/mcp.json',
      hint: `Start the server in VS Code and sign in. ${check}`,
      code: json({ servers: { wormation: { type: 'http', url } } }),
    },
    {
      id: 'antigravity', label: 'Google Antigravity', language: 'json', file: '.agents/mcp_config.json',
      hint: `Select wormation in the MCP server manager and authenticate. ${check}`,
      code: json({ mcpServers: { wormation: { serverUrl: url } } }),
    },
  ]
}

function mcpSnippets(endpoint: string): Snippet[] {
  const headers = { Authorization: 'Bearer ${env:WORMATION_API_TOKEN}' }
  return [
    {
      id: 'claude-code',
      label: 'Claude Code',
      language: 'json',
      file: '.mcp.json',
      hint: 'Set WORMATION_API_TOKEN in the environment before opening Claude Code.',
      code: JSON.stringify({ mcpServers: { wormation: { type: 'http', url: endpoint, headers: { Authorization: `Bearer ${TOKEN_ENV}` } } } }, null, 2),
    },
    {
      id: 'codex',
      label: 'OpenAI Codex',
      language: 'toml',
      file: '~/.codex/config.toml',
      hint: 'Set WORMATION_API_TOKEN before starting Codex.',
      code: `[mcp_servers.wormation]\nurl = ${JSON.stringify(endpoint)}\nbearer_token_env_var = "WORMATION_API_TOKEN"`,
    },
    {
      id: 'cursor',
      label: 'Cursor',
      language: 'json',
      file: '.cursor/mcp.json',
      hint: 'Cursor reads the token from the environment.',
      code: JSON.stringify({ mcpServers: { wormation: { url: endpoint, headers } } }, null, 2),
    },
    {
      id: 'vscode', label: 'VS Code', language: 'json', file: '.vscode/mcp.json',
      hint: 'VS Code reads the token from the environment.',
      code: JSON.stringify({ servers: { wormation: { type: 'http', url: endpoint, headers } } }, null, 2),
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
      hint: 'Replace YOUR_API_TOKEN locally and protect this file as a secret. For browser sign-in, use MCP connections.',
      code: `{
  "mcpServers": {
    "wormation": {
      "serverUrl": "${endpoint}",
      "headers": {
        "Authorization": "Bearer YOUR_API_TOKEN"
      }
    }
  }
}`,
    },
    {
      id: 'vibe',
      label: 'Vibe',
      language: 'toml',
      file: '~/.vibe/config.toml',
      hint: 'Set WORMATION_API_TOKEN before starting Vibe.',
      code: `[[mcp_servers]]
name = "wormation"
transport = "streamable-http"
url = "${endpoint}"
[mcp_servers.auth]
type = "static"
api_key_env = "WORMATION_API_TOKEN"
api_key_header = "Authorization"
api_key_format = "Bearer {token}"`,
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
      name: 'MCP with a bearer token',
      tagline: 'For clients using an API token',
      description: 'The token’s scopes govern access. Start with flows:read for inspection. Adding flows:write may allow publishing and activation. Individual tool restrictions require OAuth.',
      protocol: 'Streamable HTTP',
      endpoint: mcpEndpoint,
      audience: 'Claude, Cursor, OpenCode and other MCP clients',
      scopes: ['flows:read'],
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
