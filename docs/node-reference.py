"""Render the registry and versioned smoke inputs as Antora reference pages."""
import json
import re
import sys
from collections import defaultdict
from pathlib import Path

root = Path(__file__).resolve().parents[1]
pages = root / 'docs/modules/nodes/pages'
fixtures = root / 'examples/node-smoke-tests'
examples = {}
overview = (pages / 'node-overview.adoc').read_text()
features = dict(re.findall(r'^`([\w.]+)`\n\|[^\n]+\n\|([^\n]+)', overview, re.M))
for file in sorted(fixtures.glob('*.json')):
    for flow in json.loads(file.read_text())['flows']:
        for node in flow['definition']['nodes']:
            if node['type'] not in ('integration.discord', 'integration.smtp') or node.get('behaviorVersion') == 2:
                examples.setdefault(node['type'], (file.name, node.get('config', {})))

availability = {
    'integration.discord': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#discord-actions[Discord bot plugin].',
    'integration.discordWebhook': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#discord-webhook[Discord webhook plugin].',
    'integration.discordApproval': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#discord-approvals[Discord approval plugin].',
    'integration.forgejo': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_forge_actions[Forgejo plugin].',
    'integration.github': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_forge_actions[GitHub plugin].',
    'integration.gitlab': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_forge_actions[GitLab plugin].',
    'integration.sheets': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_google_sheets_and_gmail[Google Sheets plugin].',
    'integration.gmail': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_google_sheets_and_gmail[Gmail plugin].',
    'integration.googleDrive': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_upload_files_to_google_drive[Google Drive plugin].',
    'integration.telegram': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_telegram[Telegram plugin].',
    'integration.notion': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_notion[Notion plugin].',
    'integration.slack': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_slack[Slack plugin].',
    'integration.googleCalendar': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_list_create_and_update_google_calendar_events[Google Calendar plugin].',
    'integration.youtube': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_list_liked_youtube_videos[YouTube plugin].',
    'integration.airtable': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_airtable[Airtable plugin].',
    'integration.wordpress': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_wordpress[WordPress plugin].',
    'integration.homeAssistant': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_read_home_assistant_entity_state[Home Assistant plugin].',
    'integration.todoist': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_create_and_read_todoist_tasks[Todoist plugin].',
    'integration.nocoDb': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_read_and_write_nocodb_records[NocoDB plugin].',
    'integration.postiz': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_schedule_a_text_post_with_postiz[Postiz plugin].',
    'integration.capacities': 'Legacy built-in. For new flows use the xref:nodes:integrations.adoc#_write_to_a_capacities_space[Capacities plugin].',
    'core.shell': 'Requires `WORMATION_ENABLE_SHELL_NODE=true` on server and workers. Commands run directly on the worker host.',
    'ai.vectorStore': 'Requires pgvector and `WORMATION_ENABLE_VECTOR_STORE=true`.',
    'integration.sshCommand': 'Requires an approved operation in `WORMATION_SSH_COMMANDS_FILE`.',
}
details = {
    'core.loop': 'Behavior v2 adds Pagination and Condition. Use one seed and a sequential body. See xref:development:subflows.adoc#controlled-loops[control bindings and checkpoints].',
    'integration.discordWebhook': 'Behavior v1. See xref:nodes:integrations.adoc#discord-webhook[webhook setup, limits and delivery errors].',
    'integration.grpc': 'See xref:nodes:integrations.adoc#grpc-request[definitions, messages, limits and errors].',
    'integration.mcpTool': 'See xref:nodes:integrations.adoc#mcp-tool-call[result shapes, limits and repeated calls].',
    'core.network': 'See xref:nodes:nodes.adoc#network-checks[worker permissions, service checks and result fields].',
    'integration.discord': 'Behavior v2. See xref:nodes:integrations.adoc#discord-actions[permissions, paging and responses]. Legacy and v1 nodes retain the generic Send contract.',
    'integration.smtp': 'Behavior v2 adds HTML, Cc, Bcc, Reply-To, attachments, inline images and replies. See xref:nodes:integrations.adoc#send-email[formats, files and limits]. Legacy and v1 nodes send plain text and return only `code`.',
    'integration.wordpress': 'See xref:nodes:integrations.adoc#_wordpress[WordPress operations, permissions and pagination limits].',
    'core.htmlToMarkdown': 'Connect to xref:nodes:data/markdown-to-html.adoc[Markdown to HTML] to render the resulting Markdown.',
    'core.markdownToHtml': 'Reads `markdown` from xref:nodes:data/html-to-markdown.adoc[HTML to Markdown] by default. See xref:nodes:nodes.adoc#document-markdown[link policy and limits].',
    'core.set': 'In v2, *Number* writes safe whole numbers as integers. For example, `1543.0` becomes `1543` in a URL. Fractions stay unchanged. Choose *String* for IDs with leading zeros.',
    'core.mapFields': 'Behavior v2 requires `version: 2` and accepts `transforms` on each rule. See xref:nodes:nodes.adoc#map-fields[Map Fields] for expression scope and upgrade steps.',
    'core.variable': 'See xref:nodes:nodes.adoc#variable-stack[scope, lanes and revision checks].',
    'core.stack': 'See xref:nodes:nodes.adoc#variable-stack[run lifetime and stack limits].',
    'core.if': 'The true and false branches partition input items. Empty conditions match every item. See xref:nodes:nodes.adoc#_conditions[typed comparisons and regex limits].',
    'core.filter': 'Only matches pass. See xref:nodes:nodes.adoc#_conditions[comparison rules].',
    'core.switch': 'Each rule adds a zero-based numbered port. Enable fallback for unmatched items. See xref:nodes:nodes.adoc#_conditions[conditions].',
    'core.merge': 'Input count determines the numbered inputs. See xref:nodes:nodes.adoc#merge-inputs[merge strategies].',
    'core.internal_table': 'Row Exists (v3) sends each input unchanged to `true` or `false`. Select Rows retrieves matching rows on `main`. Enable Paginate results in v2 or later for `page` metadata. Legacy reads always paginate. Supply URL, Email, Phone number, External ID, UUID, IP address, Decimal, Percentage (points) and Duration (milliseconds) as strings. Supply Multi-select keys and Tags as arrays of strings. Filter them with Contains any, Contains all or Contains none. A unique conflict rolls back the batch. See xref:development:internal-tables.adoc[].',
    'core.log': 'Version 3 counts matches and shows up to ten examples in xref:development:editor-tools.adoc#_watch_log_nodes[Debug → Logs]. Messages follow output retention. Version 1 writes items to worker debug logs. Version 2 only writes items when enabled. Upgrading a draft to v3 removes that option.',
    'core.deduplicate': 'Across-run keys are scoped by node, generation and execution mode. See xref:nodes:nodes.adoc#_remove_duplicates_across_runs[expiry, quotas and Clear data].',
    'core.note': 'Canvas annotation only. The worker does not execute this node.',
    'core.http': (
        'Behavior v2 returns the parsed body directly. Top-level JSON arrays and paginated collections produce one item per element. Enable *Raw data (full response)* to keep `status`, `headers` and `body` together, as in v1. Binary downloads always include metadata.\n\n'
        'In *Query parameters* and *Headers*, choose *Plain* or *Expression* independently for each name and value. '
        'For example, `X-Region-{{ $json.region }}` with `order-{{ $json.id }}` sends `X-Region-EU: order-42` for an item with region `EU` and ID `42`. '
        'Use *Preview with* to select a sample when several items are available, then expand the expression to check it without sending a request.\n\n'
        'Cells evaluate for each input item. *Expression* above the list evaluates once using the first item and returns an ordered array of `{name, value}` pairs. '
        'Strings in that array stay literal. Select *Plain* above the list to restore the saved rows.'
    ),
    'ai.classify': 'Each configured category adds an output; unmatched items go to other.',
    'ai.yesNo': 'Routes to `true` or `false`. Enable `uncertain` for declined or low-probability answers.',
    'ai.decide': 'Use `main`, or route by one predicate or choice. Choice ports start at `0` in option order. Enable `uncertain` for declined, missing-probability or low-probability answers.',
    'ai.extract': 'Supply an object schema and check the returned fields. See xref:tutorials:extract.adoc[] for a failure check.',
    'trigger.webhook': 'Behavior v2 splits a JSON array body into ordered items. Read each order with `$json.body.id`, or enable *Use raw data* and read `$json.id`. Legacy and v1 nodes keep one request item. See xref:nodes:triggers.adoc#_webhook[authentication and response limits] and xref:tutorials:echo.adoc[].',
    'trigger.rabbitmq': 'See xref:nodes:integrations.adoc#rabbitmq[delivery, message format and oversized messages].',
    'trigger.sse': 'See xref:nodes:integrations.adoc#sse[delivery, limits and connection health].',
    'integration.ftp': 'See xref:nodes:integrations.adoc#ftp[encryption, uploads and listings].',
    'integration.ldap': 'See xref:nodes:integrations.adoc#ldap[filters, results and Active Directory].',
    'integration.soap': 'See xref:nodes:integrations.adoc#soap[messages, faults and WS-Security].',
    'integration.rabbitmq': 'See xref:nodes:integrations.adoc#rabbitmq[confirmation, message IDs and errors].',
    'trigger.kafka': 'Behavior v2 splits a JSON array in `payload` into one item per element, keeping the record metadata. Legacy and v1 nodes keep one item per record.',
}
for db in ('postgres', 'mariadb', 'mysql'):
    details['integration.' + db] = 'Select Rows with pagination adds a `page` output. Version 2 also supports Row Exists with `true` and `false` outputs. See xref:nodes:integrations.adoc#database-nodes[database settings].'
details['integration.mssql'] = 'Select Rows with pagination adds a `page` output. Row Exists has `true` and `false` outputs. See xref:nodes:integrations.adoc#sql-server[SQL Server settings and data types].'


def emit(name, content):
    dest = pages / (name + '.adoc')
    text = content.rstrip() + '\n'
    if '--check' in sys.argv:
        if not dest.exists() or dest.read_text() != text:
            raise SystemExit(f'Stale node reference: {dest}')
    else:
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(text)


def literal(value):
    return '`' + json.dumps(value, ensure_ascii=False).replace('|', '\\|') + '`'


categories = defaultdict(list)
for node in json.loads(Path(sys.argv[1]).read_text()):
    kind, title = node['kind'], node['displayName']
    category = {'Flow': 'Flow control'}.get(node['category'], node['category'])
    if kind in ('core.fileConvert', 'core.textFile', 'core.workspaceFiles', 'core.readCsv', 'core.writeCsv'):
        category = 'Files'
    folder = category.lower().replace(' ', '-')
    slug = re.sub(r'([a-z])([A-Z])', r'\1-\2', kind.split('.')[1]).lower().replace('_', '-')
    name = folder + '/' + slug
    categories[category].append(f'* xref:nodes:{name}.adoc[{title}] (`{kind}`)')
    filename, config = examples[kind]
    guide = {'AI': 'ai:ai-nodes', 'Triggers': 'nodes:triggers', 'Integrations': 'nodes:integrations'}.get(category, 'nodes:nodes')
    def ports(side):
        return ', '.join(f'`{p}`' for p in node[side]) or 'None'
    credentials = '; '.join(
        f"`{c['field']}` ({'required' if c['required'] else 'optional'}): " + ', '.join(c['types'])
        for c in node['credentials']) or 'No credential field declared'
    text = f"""= {title}
// Generated by docs/node-reference.py from the registry and smoke flows.

`{kind}` — {node['description']}

Availability:: {availability.get(kind, 'Built-in')}
Credentials:: {credentials}
Inputs:: {ports('inputs')}
Outputs:: {ports('outputs') if not node['dynamicOutputs'] else 'Configuration-dependent. ' + details[kind]}

{features.get(kind, '')}

{'' if node['dynamicOutputs'] else details.get(kind, '')}

== Options

"""
    fields = node['configSchema'].get('fields', [])
    if fields:
        text += '[cols="2,2,2,3",options="header"]\n|===\n|Field |Key |Control |Editor default or choices\n'
        for field in fields:
            choices = ', '.join(literal(o['value']) for o in field.get('options', []) if isinstance(o, dict) and 'value' in o)
            default = literal(field['default']) if 'default' in field else '—'
            control = field['type'] + (' (required)' if field.get('required') else '')
            text += f"|{field.get('label', field['name'])} |`{field['name']}` |{control} |{default}" + ('; ' + choices if choices else '') + '\n'
        text += '|===\n'
    else:
        text += 'No standard form fields. See the example configuration below.\n'
    text += f"""
== Example configuration

From `examples/node-smoke-tests/{filename}`. Replace fixture references with
local resources and select credentials in the editor before running.

[source,json]
----
{json.dumps(config, indent=2, ensure_ascii=False)}
----

See xref:{guide}.adoc[behavior and limits] and xref:development:error-handling.adoc[errors and retries].
"""
    emit(name, text)

index = '= Find a node by kind\n\nUse the browser search to find a display name or kind. Open the category to compare related nodes.\n\n'
for category, rows in sorted(categories.items()):
    folder = category.lower().replace(' ', '-')
    links = '\n'.join(sorted(rows))
    emit(folder + '/index', '= ' + category + '\n\n' + links)
    index += f'== xref:nodes:{folder}/index.adoc[{category}]\n\n{links}\n\n'
emit('catalog', index + '== Optional runtime\n\n* xref:nodes:code.adoc[Code] (`core.code`)')
