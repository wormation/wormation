# Changelog

All notable changes to Wormation will be documented in this file.

The format is based on [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [0.88.1] - 2027-01-02

### Fixed

- **Docker:** Include the Screen Text example when type-checking the Admin UI.
  The missing file prevented publication of the v0.88.0 images. This is the
  first image release with passkeys, Screen Text rules in Node details,
  node descriptions and CSV exports for internal tables.

## [0.88.0] - 2027-01-02

### Added

- **Passkeys:** Local users can register passkeys in **My profile** and sign in
  without typing an email or password. Removing a key ends its sessions.
  Operators can opt in with `WORMATION_PASSKEYS_ENABLED` and the public UI URL.
- **Screen Text:** Pick an input field, redact or block matching text, or set a
  character limit in Node details. Start from a ticket-number example, use
  plain text or regular expressions and edit existing rules in Advanced → JSON.
- **Flow editor:** Document any step in the Description tab. Keep the text
  hidden on the canvas, preview it on hover or focus, show an info icon or
  attach a sticky note. MCP clients can use `set_node_description` in `patch_flow`.
- **Tables:** Download every row in the current filtered and sorted view or
  the entire table as CSV. Viewers can export too. Spreadsheet formula
  protection is on by default. MCP clients can use `export_internal_table_rows`.

## [0.87.0] - 2027-01-02

### Added

- **Cache:** Wrap one processing step or a connected chain to reuse its
  final output for matching input batches. Full manual runs of a saved
  draft use a separate cache per user. Choose HTTP lookup mode to enrich
  each item separately. Inspect hits, set expiry and clear results from
  the frame menu.

## [0.86.0] - 2027-01-02

### Added

- **Dashboards:** Show every KV Store type in Single value and Table panels,
  and numeric readings in Gauges. Map values to status labels, color numeric bands and show
  elapsed time or stale readings in Single value panels across all sources.
  Choose **Last value** to show the latest matching row from an Internal Table
  or connected database. Set a **Measure label** to name the reading above
  a Single value. Resize any panel to one or two columns and use
  **Compact** for an 80 px body. Hide the header on any panel. New Single
  value panels start with the header hidden. Drag a panel onto its own row
  or beside another panel without changing its width. Equal-height panels
  in a shared row align even when some headers are hidden.
  Upgrade readers before saving [version 5 dashboards](docs/modules/use-cases/pages/dashboards.adoc).

### Changed

- **KV Store (breaking):** Manual runs, previews and triggered flows share
  one store per tenant. A manual run can now change production data.
  Upgrades from v0.85.0 automatically promote Test-only keys, keep Live on
  collisions and archive the conflicting Test copies in `kv_upgrade_conflicts`.
  Unfinished runs resume on shared KV. No KV approval or cleanup is required.
  Stop the old fleet and back up the database before upgrading.
  Upgrade clients to `SharedKvService` and remove `live` from MCP calls.
  See [upgrade instructions](docs/modules/setup/pages/backup-restore.adoc#shared-kv).
- **KV Store → Set:** Choose a data type and enter plain text without JSON
  quotes. Date and Date and time are available in the node and KV page.
  Existing Set actions keep their JSON and expression handling under Auto.
- **KV Store → Get:** New nodes default to **Value only**, placing the stored
  value directly in the result field. Choose **Full result** for the found
  flag, key, revision and expiry. Existing Get nodes keep their full result.

## [0.85.0] - 2027-01-01

### Added

- **Plugins:** Keep a saved OAuth account when a plugin release changes only
  its HTTP routes. *Reuse existing credentials* shows the methods and paths
  added for that account's access level. Additional access needs a separate
  confirmation. Administrators can also choose **Review reuse** while
  reviewing plugin upgrades in the editor. Upgrade all servers and workers
  first. MCP clients pass `route_review` to `review_plugin_credentials`.
- **Credentials:** Move a plugin account to another version after an upgrade
  with **Move to** in its actions menu. The ID, secrets and authorization stay
  the same, and nodes on the previous version keep working. MCP clients pass
  `move_here` to `review_plugin_credentials`.

## [0.84.1] - 2027-01-01

### Fixed

- **Flow editor:** Choose a connection by name during a plugin upgrade,
  reuse the choice across matching nodes and review ready nodes separately.
  The editor shows blockers beside each node and groups shared release notes.

## [0.84.0] - 2027-01-01

### Added

- **Key-Value Store:** Open **KV** next to **Tables** to manage shared JSON
  values with optional expiry. Use the KV Store node to get, set and delete
  keys, or read a setting with `{{ kv('orders.pageSize') }}`. Consecutive
  KV Store nodes can reuse the same result field. Each step replaces that
  field on its output item. Use **Key Exists** to route unchanged items to
  `true` and `false` or filter them by whether the key exists.
- **Flow editor:** Drag next steps in **Parameters → Output Order** to choose
  which ready branch goes first. Matching numbers appear on the canvas while
  the list is open. MCP clients can use `reorder_outputs` in `patch_flow`.

### Changed

- **Variables:** Editors, tenant admins and owners can manage non-secret
  environment values from the main menu. Editors can change keys only in
  registered, unprotected environments. Existing environments (including
  `default`) and older backups start protected. New environments start
  unprotected unless an admin selects **Protected**. Delegate editor-level
  changes with `environment-variables:write`. `flows:write` alone grants no edits.
- **Environments:** Only tenant admins and owners can create or protect
  environments and transfer flow bundles, including selected drafts and
  published flows. Find these actions under **Admin settings → Environments**.
  Old bookmarks preserve the selection and open **Variables** for editors
  or **Environments** for admins. Update every server replica before enabling
  the new UI or granting access.

### Fixed

- **Flow packages:** A rejected execution cleanup now releases the retention
  lock before returning, so an immediate correction can proceed.

## [0.83.0] - 2027-01-01

### Added

- **Node updates:** Use the **Built-in upgrade assistant** in **Flows → Overview**
  to review version and configuration changes across flows and save selected
  drafts. Published flows stay unchanged until you publish each tested revision.
  The same review and save operations are available through gRPC and MCP.
- **Library:** Choose **Show dependencies** on a package version to see
  which packages, flows, revisions and runs prevent deletion. Tenant
  administrators can review and permanently clear completed package runs
  in batches of up to 20. Active runs and caller history stay intact.
  Both actions are also available through gRPC and MCP.
- **Webhooks:** Open the details of a webhook in **Flows → Overview** to copy
  a cURL command that calls it or to show the executions of its flow.

### Changed

- **Webhooks:** Webhooks are grouped by protection, paths are easier to scan,
  and each problem comes with a way to fix it.
- **Flow health:** A summary states how many published flows need attention,
  with the share of each state and the success rate of the last 24 hours.

## [0.82.0] - 2026-12-31

### Added

- **Data Flow Map:** The new **Shared systems** view opens first and shows
  which published flows read from or write to the same system. Select a system
  to see whether its flows use the same table, topic, queue, folder or mailbox
  and which ones have several writers. The previous map is available as
  **Routes**. MCP clients and `GetDataFlowMap` return the connection, endpoint
  and resource behind each use.

### Changed

- **Data Flow Map:** Systems are recognized by where a connection leads. Two
  credentials for one database form one system, plugins such as Gmail and GitHub
  are grouped by account, and GraphQL, SOAP, gRPC, SSE and RSS nodes by their
  address. Internal Tables, vector collections and the services behind AI Agent
  tools now appear as well. Bookmarks of a selected system may no longer match.

### Fixed

- **Data Flow Map:** Press Enter on a system, step or line on the map to select
  it.

## [0.81.0] - 2026-12-31

### Added

- **Extract as sub-flow…** moves one step into a reusable child flow. Execute
  Flow passes all items together and returns the child's results to the next
  step. Use **Extract as batch loop…** for serial processing with a summary.
- **AI → Skills** validates `.skill` and `.zip` archives and previews the
  instructions before you save a draft. Use **Ask Flow Assistant** to draft,
  explain or revise a skill and review the proposed changes. MCP clients can
  preview uploads with `agent_library` and `preview_upload`.
- **Package icons:** Choose an icon or emoji for a package in its draft. The
  Library shows it once you save the draft, and exports include it from the next
  release. Upgrade all servers and workers before setting icons, as earlier
  versions cannot read packages that have one.

### Fixed

- **AI → Skills** accepts descriptions up to 1,024 Unicode characters, so
  Claude skill archives with descriptions over 512 bytes can be imported
  without shortening the text.
- **Flow canvas:** Shift+Left Arrow and Shift+Right Arrow now select only
  connected nodes on the chosen side of the clicked node, leaving unrelated
  branches and notes out of the selection.
- **Flow assistant** keeps pinned items out of requests so large samples
  no longer prevent questions or edits. Renamed nodes keep their pins,
  and the review warns when a proposed edit would remove pinned output.

### Changed

- **Flows:** Select **Include subfolders** in the **Folders** view to see nested
  flows and their folder paths without starting a search. Wormation remembers
  your choice across **Folders** and **Flat list**.
- **Library** is easier to read. Packages are grouped by namespace, and each row
  shows the description, latest version and whether a draft exists. Each package
  has its own color. Opening one shows its releases on a timeline and draws
  each entry point like a node, with input and output fields wired to it
  instead of raw JSON. Results stay visible while you search.
- **Approvals** is easier to read. The list groups requests by day and shows
  the first review detail and the result, so requests with the same prompt
  can be told apart. The review leads with the status, details and decision,
  gives long text the full width, and moves version information to the end.
- **Executions** is easier to scan. Runs are grouped by day, failures stand
  out, and selecting anywhere on a run opens it. The summary shows a status
  bar and only the statuses that occurred.
- **Data Flow Map** shows systems and their configured routes by default.
  Choose **Connected only** to hide standalone systems. Cards with hidden
  or dynamic endpoints use step and flow names to help tell them apart.
  Select a line to see the published flows behind it, or use **Show steps**
  to inspect branches and transformations. API and MCP clients can request
  the same routes with `include_routes`.
- **Approval v2:** Drag custom decisions, inputs and single-choice options
  into order or use the arrow keys on a handle. Canvas outputs move with
  their decisions and keep their connections.
- **Flows → Overview → Schedules** now opens with **Active** selected in
  Timeline and Calendar. It includes scheduled and overdue triggers.
  Choose **All states** to see inactive schedules and their recorded runs.

## [0.80.0] - 2026-12-31

### Added

- **Flows → Overview → Schedules** compares upcoming starts for published
  Schedule triggers on a timeline or day, week and month calendars.
  Compare start counts with distinct triggers and inspect the agenda for
  any interval, including schedules due at the same instant. Operators
  see recorded runs alongside upcoming starts in both views and can jump
  to failures or open individual executions. Query the same rules, outcomes
  and projections with `ListSchedules` or MCP `list_schedules`.

- **Executions** shows the worker ID for each run when available. The same
  ID is available through `ListExecutions` and the MCP tool `list_executions`.

- **Flows → Overview → Data Flow Map** automatically loads connected systems
  across published flows. Search by system or plugin, zoom to a connection,
  follow named ports in full screen, or query `get_data_flow_map` over management MCP.

- **Row Exists** can filter items on a single output, so you can use it inside
  a loop. Set **Output** to **Filter** and pass items when a row exists or when
  none exists. Available in PostgreSQL, MySQL and MariaDB v3, SQL Server and
  Oracle v2, and Internal Table v4. Upgrade the server and all workers first.
  Existing nodes keep their `true` and `false` outputs. Before downgrading, stop
  flows that use these versions.

### Fixed

- On phones, node details open full screen so the title no longer wraps
  one letter per line and pushes the parameter fields out of view.
- When **Wrap in loop** rejects a selection, the message names the step or
  connection to change.

## [0.79.0] - 2026-12-29

### Added

- Plugin OAuth credentials can serve up to 16 fixed picker paths under
  existing consent. Administrators review the paths and approve each field.
  Upgrade the server and workers before enabling these credentials.

### Fixed

- Plugin upgrade review respects hidden required fields. A saved list action
  can be upgraded without entering an ID needed only by other actions.
- Pickers show an empty result when a field-masked, paginated API omits
  both the empty collection and its next token.

## [0.78.0] - 2026-12-29

### Added

- **Split Out** v2 can turn the entries of an object into items, for APIs
  that return a listing keyed by ID. Choose **Object entries** and leave
  **Field** empty to split the whole item, or enter a path to a nested
  object. Each item keeps its key. Existing nodes stay on v1 until you
  upgrade the draft.
- The expression functions `entries()` and `fromEntries()` convert objects
  to arrays and back.
- Plugin credentials can sign requests with OAuth 1.0a, using HMAC-SHA256 or
  HMAC-SHA1. The worker signs each request, so plugins never see the secrets.
  Upgrade all workers before approving such a credential type.
- A plugin lookup can serve several connection types that use the same path.
  Administrators approve it once.

### Removed

- **Breaking:** AI **Overview** and **Used Models** no longer show model
  lifecycle notices or retirement warnings. Check your provider's deprecation
  page for shutdown dates. API and MCP clients must stop sending the
  `lifecycle` filter, which is now rejected. The gRPC notice and warning
  fields stay empty, and MCP reports omit them.

### Fixed

- The page shown after an OAuth sign-in is readable in dark mode.

## [0.77.0] - 2026-12-29

### Added

- In Google Sheets **Values to send**, you can remove individual mappings
  and add columns back with empty fields. Spreadsheet data stays intact.
- Google Sheets **Update row in sheet** now offers **Values to send** for
  mapping individual columns by name. The row number selects the target.
- Plugin forms can load column names, map values to columns and let you
  choose which column to match on. They can also offer column filters and
  group optional settings under **Add option**.
- Plugins can offer a choice of OAuth access levels when you create a
  credential. Changing the access level requires a new credential. Upgrade
  all workers before approving credential types that offer this choice.
- Plugin field lookups can use OAuth credentials from the plugin or a shared
  provider. Administrators approve each lookup separately.
- Plugin OAuth credentials now show automatic refresh status and a shortcut
  to reconnect.
- Plugins that use a shared credential provider can request access to just
  the hosts they need.

### Changed

- Library, Executions, Approvals, Chat, Dashboards, AI and Environments now
  use the full page width like Flows, Tables and Credentials. Content no longer
  shifts when you switch between these pages or the AI tabs.
- The shared Google credential provider is retired. Existing accounts and
  links keep working and can be reconnected, but new ones cannot be created.
  Current Google plugins include their own credentials.

### Fixed

- Node details now show an informational message while a run waits for a
  WebAssembly plugin to compile. Only failed attempts show a retry error.
- Drag the divider between Input and Parameters in expanded node details
  or in the sidebar, even when the sidebar is at its maximum width.
  Each view remembers its own split.
- Plugin query parameters now let you edit expressions in each name and
  value. Use **Remove invalid entries** to clear blank rows created by
  applying an expression to the entire list. Valid rows stay in order.

## [0.76.0] - 2026-12-28

### Added

- AI now opens an overview of model warnings, resources and monthly activity.
  Used Models links credentials to draft and published flows. Usage compares
  daily requests, tokens and costs by model, credential, flow and
  source. The same reports are available over management MCP.
- AI Usage separates Opper charges and OpenRouter decision costs from
  credential estimates. Administrators can set a monthly USD limit alongside
  the token budget. Upgrade all workers before enabling the spending limit.

### Fixed

- AI Agent and Try tool now accept MCP responses up to 1 MiB and summarize
  large results within 16 KiB. Large catalogues can return their keys to the
  model without failing the chat. Size errors identify the tool and limit.

## [0.75.0] - 2026-12-28

### Added

- Tenant administrators can clear completed execution snapshots for one flow.
  Editors can clear unprotected revisions from Version history. Both actions
  require review and confirmation, override retention for the selected batch
  and are available through management MCP. Active runs, statistics, the draft,
  publication and revisions needed by active subflows remain available.

### Fixed

- Scheduled cleanup now protects revisions needed by serial subflow batches
  after a child execution expires. It can also remove eligible revisions when
  many older revisions are protected.

## [0.74.0] - 2026-12-28

### Added

- Tenant administrators can link an uploaded plugin or credential provider
  to a matching Marketplace release for update checks. Linking preserves the
  installed version, permissions, credential links and pinned workflows.

## [0.73.1] - 2026-12-28

### Fixed

- New quick start installations set `WORMATION_PUBLIC_BASE_URL` to the local
  Admin UI address so plugins can generate review links. The address follows
  `--port`, including retries after a port conflict. Custom URLs are preserved.

## [0.73.0] - 2026-12-28

### Added

- Protocol 0.3 plugins can request execution metadata to build links to the
  Admin UI. Set `WORMATION_PUBLIC_BASE_URL` on the server and every worker.
  Plugins can also read the run time zone and manual-run flag.

### Removed

- Removed Discord interaction callbacks, account links, server and worker
  settings, approval buttons and signed bot waits. Finish or cancel pending
  plugin waits before upgrading the fleet. Older packages requiring these
  operations cannot run. Install Discord 3.1.0, replace pinned actions and
  send a review link to the built-in Approvals inbox.

## [0.72.1] - 2026-12-27

### Fixed

- **Review release** now accepts valid plugin credentials in package flows.
  Previously, review could reject a saved connection with “select a valid
  plugin credential” and block deployment updates.

## [0.72.0] - 2026-12-27

### Changed

- **New credential** now lists service connections from approved plugins and
  credential providers. Removed all 13 built-in service presets and the old
  Telegram Bot and outbound Webhook URL types from creation. Existing accounts
  keep their IDs and settings. Select a compatible account explicitly when
  moving a flow to a plugin. API clients must omit `preset_id` when creating
  or testing credentials. [Upgrade instructions](https://github.com/wormation/wormation/blob/v0.72.0/docker/migrations/v0.72.0.md).

## [0.71.0] - 2026-12-27

### Added

- Plugins can offer optional ID pickers on a fixed public HTTPS host without a
  saved credential. Review each route, returned fields and size limit before
  granting access. Manual values and expressions work without lookup grants.
  [Upgrade the server, workers and Admin UI together](https://github.com/wormation/wormation/blob/v0.71.0/docker/migrations/v0.71.0.md).

## [0.70.0] - 2026-12-27

### Added

- Approvals shows a personal pending count and alerts you to new requests.
  Browse **Pending**, **Completed** and **Expired & cancelled** separately,
  with 30 assignments per page.
  Under **My profile → Notifications**, enable Web Push on this device,
  verified email or both for production approvals and optional reminders.
  Upgrade the server and workers before configuring external delivery.
- Library shows the version to edit (for example, **Edit v2**) and asks before
  preparing a new release. Editors can discard a shared package draft without
  affecting installed releases or tests. The `discard_package_draft` MCP tool
  requires separate OAuth consent and explicit confirmation. Upgrade all server
  replicas before allowing discard.
- Approvals show the execution's original flow revision, current publication,
  deadline and connected steps. Publication review counts pending requests.
  Upgrade a draft to Approval v2 for frozen business context, custom decisions
  and typed reviewer inputs. V2 decisions require the signed-in inbox.
  [Drain and upgrade all replicas together](https://github.com/wormation/wormation/blob/v0.70.0/docker/migrations/approval-v2.md).
- Plugins can sign in to self-hosted services that issue their own OAuth tokens.
  Users enter the Service URL, client ID and secret once. Wormation requests and
  renews the token below that address. Upgrade the server and all workers before
  approving such a credential type. Remove these packages before rolling
  back, or the older version cannot load the tenant's plugins.

### Fixed

- Service lookups no longer fail when the connection's OAuth token is renewed
  while the lookup runs or between two pages of results.

## [0.69.0] - 2026-12-26

### Added

- **Format code** in the Code node formats the whole JavaScript draft locally
  in the inspector or expanded editor. One undo restores the original script.
- Library authors can update a deployed flow package without a new release
  when its entry points stay unchanged. Choose **Edit deployed version** on
  a package or draft row to target the latest available release.
  Review and restore earlier deployments from release details, and hide
  unused older versions in release history.
  Stop dispatch and drain workers before upgrading all servers and workers
  together. See the [upgrade instructions](https://github.com/wormation/wormation/blob/v0.69.0/docker/migrations/v0.69.0.md).
- Package review preselects saved credentials for local releases and tests.
  Deployment overrides remain separate from draft test credentials.

### Fixed

- `just dev` rebuilds `target/code.wasm` when that runtime is configured
  and a clean build has removed it.

## [0.68.0] - 2026-12-26

### Added

- Plugin authors can use four earlier fields in a declared lookup, for
  example to select a comment by owner, repository, pull request and review.
  Upgrade all workers before using four-parent lookups. Existing lookups
  and manual entry remain available during the upgrade.

## [0.67.1] - 2026-12-26

### Fixed

- Closing and reopening node details on the same canvas now preserves which
  IDs came from scoped pickers. Changing the store or connection clears
  those selections. The picker shows each SKU only once.

## [0.67.0] - 2026-12-26

### Added

- Plugin fields can offer different lookups by connection, operation and
  identifier format. Review each route separately. Store scope and bracketed
  paging keys are supported after updating the server and all workers.

## [0.66.0] - 2026-12-25

### Added

- Dashboard editors can add **Rich Text** panels with instructions, metric
  definitions and links. Text stays visible during refreshes and needs no
  data source. Upgrade all servers before saving version 4 dashboards.
- **Plugin catalog** under **Settings → Plugins** lists plugins that the Wormation team
  tested, with a quality level from Bronze to Platinum, the result of every
  quality check and screenshots. **Install** downloads the tested release,
  adds missing credential providers and then asks which access to approve. If
  the file differs from the tested one, installation stops. Upgrade all servers
  and workers before using it. Set `WORMATION_PLUGIN_CURATED=false` to turn it off.
- Install a Marketplace plugin directly from the list. Wormation opens the
  review of its newest stable release.
- Agents with admin access can read the plugin catalog with `list_curated_plugins`.
- `validate_flow`, `create_flow` and `patch_flow` warn about required fields
  without a value and about unknown field names of plugin nodes. Drafts can
  still be saved.
- The MCP tools `list_flow_icon_choices` and `list_table_icon_choices` accept `search`.

### Changed

- The plugin pages have a new layout. **Installed** shows the quality level of
  tested releases, has a search and keeps nodes and access details folded.
  The marketplace is now **Community marketplace** and moved to **More**, with
  **Private sources** and **Development**. Marketplace instances are now under
  **Community marketplace → Instances**.
- Plugin administrators can select all node permissions or only field lookups
  for one installed version. Identical lookups share a row with per-node controls.
- Administrators can edit saved connection destinations, including OpenAI-compatible
  Base URLs, without replacing flow references. Changing the destination requires
  re-entering the secrets. Older clients must reload with a current editor to
  rotate secrets on connections with editable destinations.
- MCP results and resources are limited to 8 KiB so that OpenCode, Mistral Vibe,
  Antigravity CLI and Claude Code pass them to the model uncut. Longer results
  start with `complete: false` and explain how to read the rest. Clients that
  read only the first page receive less data than before.
- MCP tools return errors as tool results with `isError: true`, so every client
  shows them to the agent. Clients that match on JSON-RPC error codes need to
  check `isError` instead. Unknown tools still return a JSON-RPC error.

## [0.65.0] - 2026-12-25

### Added

- Dashboards support Single value, Area, Gauge, Funnel, Tree, Treemap,
  Parallel and Radar panels. Select chart buckets to zoom all time-filtered
  panels, share the interval and navigate back.
- Dashboard panels group by expressions, for example hour of day, day of week or
  `{{ $json.total >= 100 ? "Large" : "Small" }}`. Shortcuts cover the common date
  groups. Upgrade all servers and workers first; older versions reject
  dashboards that use expressions.
- Dashboards show the folder of each Internal Table and search by path. Switching
  the table of a configured panel asks before clearing its settings.
- Filters for Internal Tables, table nodes and dashboards offer **Not equals**,
  **Not contains**, **Not starts with** and **Not ends with**. They include empty
  values. Upgrade servers and workers before using them.
- Download panel data as JSON or CSV in the displayed order, with the current
  page and result limits shown before export.
- **Linked directories** shows the icon of each plugin.
- The plugin list shows the compiled size of each loaded plugin. **System
  overview** shows the number of loaded plugins, the limit and the total size.
- The node palette shows a plugin with several nodes as one row that expands to
  its nodes, with shorter names inside.
- **Node list density** under **Appearance** offers compact, single-line rows
  in the node palette and quick-add popup.

### Fixed

- Dashboard time filters and buckets read database columns without a UTC offset
  in the source time zone. They previously appeared in the wrong hour outside
  UTC. Minute and hour buckets on date-only database columns now show an error.
- Grouped database tables respect the selected page size. Dashboard queries
  preserve fractional seconds and bind time filters in the correct order on
  MySQL and MariaDB.
- More than 16 enabled plugins no longer push each other out of memory. This
  recompiled them endlessly, repeated "Loaded" messages in the Admin UI and
  could keep a run with more than 16 plugins waiting.

### Security

- Polling an unsaved database panel preview now rechecks dashboard editing
  and credential access, including for cached results.

## [0.64.1] - 2026-12-25

### Fixed

- A first start on a slow computer no longer fails after about 90 seconds while
  the server still sets up the database. Compose and the quick start command
  now allow five minutes.
- The Docker install guide creates credential keys without a mounted folder.
  The previous command failed on Linux with "Permission denied".

### Changed

- The Docker install guide is much shorter. It starts with the one-line
  command; a server needs one block to paste, one start command and one login.

## [0.64.0] - 2026-12-25

### Added

- `{{ slug($json.title, "de") }}` and **Transform Text** v2 → **Slugify** →
  **German** turn `Grüße aus Köln` into `gruesse-aus-koeln`. Omit the language
  to keep Unicode. Existing nodes keep their behavior. Upgrade servers and
  workers together and rebuild the Code component to use `slug` in `expr()`.
- One command starts a private local installation on macOS, Linux or Windows
  with WSL 2: `curl -fsSL https://wormation.com/install.sh | sh`. It creates
  the settings and credential keys, checks that all services run and keeps
  settings and data when you run it again. It installs v0.64.0 or later.
- Each release includes a SHA-256 checksum for `compose.production.yml`.
- The documentation has a reference page for all environment variables.
  **Admin settings → Installation → Deployment environment** now lists all of
  them too, including those for backups, network policy and plugin sources.

## [0.63.0] - 2026-12-25

### Added

- Each Webhook node can limit callers with **Allowed IP addresses**: single
  addresses, CIDR ranges or start–end ranges for IPv4 and IPv6. The webhook
  list and node panel show the published setting. Behind a reverse proxy, set
  `WORMATION_TRUSTED_PROXIES`. Upgrade all servers before using it.
- **Flows → Overview** combines **Health** with a new **Webhooks** list. It
  shows every live webhook URL of the tenant and marks it **Open**,
  **Protected** or **Unavailable**. The `ListWebhookEndpoints` RPC and the
  `list_webhook_endpoints` MCP tool return the same data with `flows:read`.
- **Flows → Overview → Node updates** lists flows with outdated built-in and
  plugin nodes, their current and available versions, and whether production
  still uses the older one. **Review update** opens the node in the editor.
  The `ListNodeUpdates` RPC and the `list_node_updates` MCP tool return the
  same data with `flows:read`.
- The Webhook and GitHub Issues Trigger settings show the published
  protection next to the production URL.
- Server, worker and Admin UI Docker images now share one version tag
  across Linux amd64 and arm64. The same Compose download works with
  Linux containers on Apple silicon and Windows with WSL 2.
- `just dev` shows which application (`server`, `worker` or `admin-ui`) is
  building or starting, and how long each Rust build took.

### Changed

- The bundled nginx adds its caller to `X-Forwarded-For` on webhook requests,
  so `headers["x-forwarded-for"]` in the webhook input can be new or longer.
- **Flow health** moved from its own button in **Flows** to
  **Overview → Health**. Its URL stays the same.
- **Health** lists flows that need attention first, with the cause and a direct
  link to the failed execution, trigger or target flow. Failed executions
  now count as a problem; targets chosen at run time no longer do. The page adds
  search, filters and 24-hour activity. The `ListFlowHealth` RPC and the
  `list_flow_health` MCP tool return the same data.
- A schedule that is more than five minutes late is reported as overdue.
- The production URL in trigger settings now uses `WORMATION_PUBLIC_BASE_URL`
  when it is set, instead of the address in the browser.
- Pushing a new stable version tag starts parallel builds on GitHub-hosted
  AMD64 and ARM64 runners. GitHub Actions publishes the verified images
  and GitHub Release. Local image commands are for testing only.

## [0.62.0] - 2026-12-24

### Added

- Plugin authors can offer **Look up** for string fields using a declared GET
  and a saved connection. Review each route under **Manage capabilities**.
  Upgrade all workers before using these lookups. Manual entry remains available.
- Create **Dashboards** from Internal Tables and connected databases
  (PostgreSQL, MySQL, MariaDB and SQL Server) with **Bar**, **Line**, **Pie**
  and **Table** panels powered by Apache ECharts (SVG), a shared URL-synced time
  filter, nested literal filters, exact string precision for bigint/decimal
  values, **View data** tables, global search, tenant backup support and MCP
  tools (`dashboards:read` / `dashboards:write`). Database panels run on a
  dedicated worker queue with read-only transactions, 30 s shared result
  caching and Operator/`runs:read` access checks.
- Choose **Inspect runs**, **Run and debug**, **Release flows**, **Inspect
  tables** or **Admin** during MCP OAuth consent. **Edit drafts** now includes
  local gRPC compilation. Tenant admins and owners can delegate every management
  tool with separate confirmations for administration and permanent deletion.
  Existing grants keep their tools. Upgrade every server and then the Admin
  UI before reopening discovery and consent.
- Change a node's ID under **Parameters → Node ID**. Connections and expressions
  such as `$('http1')` change with it in one undoable edit. The dialog lists fields
  to check by hand and what publishing the new ID resets. MCP `patch_flow` and the
  Flow assistant accept `set_node_id` and `set_node_name`. Update all servers before
  the Admin UI.
- Replace a long wire with **Link Out** and **Link In**. Select a connection and
  choose **Convert to link**, or pick destinations and sources in the node panel.
  Links stay hidden until you select one of their ends, and **Go to node** jumps to
  the other one. Both ends belong to the same flow. Update all servers and workers
  before you add links.

### Changed

- The main navigation now shows **Workflow Chat** as **Chat**.
- The header separates its links into four groups and shows an icon next to each
  label when there is room. The header keeps its height. In windows narrower than
  1280 px the links move into the menu; before, this happened below 1024 px.
  **Help** in the header is now an icon.
- The color scheme editor also checks the contrast of text on the **Header bar**.

### Fixed

- **Reload now** in Linked directories shows progress and reports the result
  for that directory, even when the build digest stays the same.
- New workflow bundles and flow packages use `wormation:credential:` placeholders.
  Existing exports still import. Upgrade the destination server before importing
  new exports that contain credentials.
- The Marketplace shows the retry time for a known GitHub rate limit even
  when the server cannot resolve GitHub's address.

## [0.61.0] - 2026-12-24

### Added

- Internal tables can share a name across folders. Search table and link
  choices by folder path and check the destination in the Quick menu. Upgrade
  the server and Admin UI together before reusing names.
- **Replace node…** keeps a draft node’s ID, position and compatible connections.
  Review lost connections, pins and pagination before confirming, or undo the edit.
- Sort table rows by up to three columns, from a column header or with **Sort**.
  Saved views keep the sort with the filters, and MCP `list_internal_rows` and
  `create_internal_table_view` accept `sort`. Update all servers before the
  Admin UI. Text sorting needs a PostgreSQL build with ICU, such as the official
  images.
- Edit Long text and JSON table cells in a large dialog with **Open editor** or
  Shift+F2. JSON is highlighted there and in the row form.
- Add table records in a form with **Add with form**. **Save and new** stores the
  record and opens the next blank form. Open an existing record with the pencil at
  the end of its row or with its row number. There, **Previous** and
  **Next** step through the rows in the grid's current filter and sort, across pages.
- Expressions can create secure random values with `randomInt`, `randomString` and
  `randomToken`, and lists of numbers such as page offsets with `range`. `uuid("v7")`
  returns time-ordered IDs. `hash` supports SHA-384 and SHA-512, and Base64 or
  Base64url output. Update all servers and workers before using them.
- Oracle Database preview: browse schemas, run parameterized SQL and PL/SQL,
  page through rows, map writes and call packaged routines. Upgrade the server
  and workers together. Workers need permission to start child processes.
  Connections are disabled by default. Use `WORMATION_ENABLE_ORACLE_PREVIEW=true`
  only for local tests with trusted direct listeners. A redirect can expose
  sign-in traffic before the worker rejects a downgrade to TCP.
- Installed plugins can define trigger nodes for services that send events to one
  callback per application. Approve `callback-trigger` for the node, configure the
  callback in `WORMATION_CALLBACK_APPS_FILE` and link accounts with
  `wormation-server callback-account`. Development links support these nodes too and
  always use the event rules of the current build. Update all servers and workers
  before installing or linking such a plugin.
- Development links accept plugins that download or upload files, send approval
  requests or wait for signed responses, such as the GitLab and Discord plugins.
  Update all servers and workers before linking such a project; older workers
  cannot claim its runs.
- Development links accept credential providers and the plugins that use them,
  such as the Google plugins, including accounts that need consent at the service
  and matching HTTP credentials as an alternative. A consumer reads the provider
  contract from `provider.toml` in its project, or from a linked provider.
- Development links accept GitHub, GitLab and Forgejo API operations, field
  lookups and protected HTTP. Protected bindings are managed below the linked
  directory and survive rebuilds.

### Changed

- **Breaking for development links:** A linked project receives the
  access in its manifest at once, and every successful rebuild becomes active
  without review. The CLI option `plugin link --confirm` and the MCP tool
  `review_dev_plugin` are removed. The gRPC method `ReviewDevPlugin` now returns
  `FAILED_PRECONDITION`.
- **Save** in the table row form keeps the form open and asks before discarding
  unsaved changes. Fields can be filled in right away; **Clear** replaces the
  **Empty** checkbox.
- **Browse…** for development plugins shows the full path of every location in
  `WORMATION_PLUGIN_DEV_BROWSE_ROOTS`, so folders with the same name can be told
  apart. A location that cannot be opened is listed with the reason and no longer
  hides the others, also in MCP `browse_dev_plugin_directories`.
- **Recently used** in the node palette can be collapsed like the node
  categories. It starts open, and the editor remembers the choice per browser.

### Removed

- **Breaking:** Flows using the built-in Strava Activity Trigger must switch to
  the [Strava plugin](https://github.com/wormation/plugin-strava) before they can
  run again. Existing callback settings and athlete links carry over.

## [0.60.0] - 2026-12-23

### Removed

- **Breaking:** Removed 21 native service actions across 19 Marketplace
  packages, including both Discord bot versions. Existing definitions are
  unchanged. Affected workflows, queued runs and suspended runs cannot execute
  on this build. Stop ingress, drain or cancel work and upgrade all servers
  and workers together. Install the corresponding plugins, review credentials
  and grants, replace the actions in drafts, test and publish again.

### Added

- **Plugins → Native integrations**, MCP `list_native_references` and
  `wormation-server node-versions --retirement --all-tenants` identify saved
  references to the removed integrations, including historical copies.
- **Send Email v2** sends HTML with an optional plain-text alternative, Cc, Bcc,
  Reply-To, attachments, inline images and replies, and returns the Message-ID.
  Existing nodes keep sending plain text until you upgrade them. Update the server
  and all workers before using v2.
- **RabbitMQ Publish** sends one persistent message per item and waits until the
  broker has routed and confirmed it. **RabbitMQ Trigger** starts a run for each
  message in a queue, at least once. Both use AMQP 0.9.1 and verified TLS by
  default. Update the server and all workers before activating the trigger.
- **Microsoft SQL Server** runs SQL, reads, counts, writes, upserts and deletes rows and
  calls functions and procedures, with the same editor and schema browser as the other
  databases. The connection is always encrypted. Tested with SQL Server 2019 and 2022.
  Update the server and all workers before use.
- **SSE Trigger** starts a run for each event of a Server-Sent Events stream. A worker
  keeps the connection open and continues after the last saved event if the service
  supports it. Trigger health shows reconnects and possible gaps. Set the number of
  connections per worker with `WORMATION_WORKER_EVENT_STREAMS` (default `50`). Update
  the server and all workers before activating the trigger.
- **FTP / FTPS** downloads, uploads, lists, renames and deletes files on servers that
  do not offer SFTP. Explicit TLS is the default and protects commands and files. The
  node never falls back to plain FTP. Update the server and all workers before use.
- **LDAP Search** finds people, groups and devices in OpenLDAP, Active Directory and
  other LDAP directories. Values from your data match only literally, and a second
  output shows when more entries exist than the limit allows. Update the server and
  all workers before use.
- **SOAP Request** calls SOAP 1.1 and 1.2 services. It adds the envelope, returns the
  response as data and fails on SOAP faults, even with HTTP status 200. A WS-Security
  password comes from a credential instead of the flow. Update the server and all
  workers before use.
- **gRPC Request** calls a unary gRPC method with JSON for each item. Load the
  service definition from the server or upload `.proto` files. The node saves it,
  so later server changes do not alter a published flow. Update the server and all
  workers before using it.
- **MCP Tool Call** runs one chosen tool on an MCP server for each item, without
  a language model. It checks arguments against the saved tool definition and
  returns structured results as items. **AI → MCP servers** also reports these
  nodes when a tool changes. Update the server and all workers before using it.
- The `escapeHtml` expression function inserts values into HTML as text.
- Local development can use a different PostgreSQL host port by setting
  `WORMATION_POSTGRES_PORT` and the matching port in `DATABASE_URL`.

### Fixed

- Several events saved from one poll are queued in their original order.

## [0.59.0] - 2026-12-22

### Added

- **AI Yes/No and AI Decide** route items by probability with an optional
  uncertain output. Ask yes/no, choice and score questions in one request
  using OpenAI, Opper AI, OpenRouter or TypeSafe decision models.
- **AI → Usage** shows monthly tokens and estimated costs. Administrators
  can set or remove a tenant token budget.
- Flow bundles and packages include pinned skill revisions. Review the
  instructions and resolve name conflicts before importing.
- AI Agent v2 requests structured results directly from supported providers
  and validates them locally. Existing agents keep their original behavior.

- **AI Agent Preview** lets you try draft skills, inspect model and tool steps,
  and approve, simulate or stop a tool call. Preview conversations are private
  and separate from the flow’s session memory.

- **AI → MCP servers** lists outbound connections, checks saved tool
  bindings and lets administrators review automatic calls for Preview.
  Editors with run access can try a tool after confirming its arguments.

- **AI Agent** lets you configure tools, bind skills and review pin updates in
  the node. AI Agent and AI Extract share a field editor that can infer a
  result schema from an example.

- **AI → Skills** lets editors write and preview Markdown, compare revisions,
  resolve draft conflicts and see which agents use a skill. The `agent_library`
  MCP tool also supports search, history, usage and restore.

- **AI → Skills** organizes skills in nested folders. Open a folder to browse
  it, search across folders and move skills by dragging or with **Move to
  folder**. Moving a skill changes neither its revisions nor the agents using it.
  The `agent_library` MCP tool offers the same folder operations.

- **HTTP Request** lets you map and preview each query parameter or header
  name and value independently. Whole-list expressions remain available.

### Changed

- **Skills** and **MCP servers** now use the Flows table layout with icons and
  row menus. Select a name to open it and use the breadcrumb to return to your
  filtered list. Search MCP servers by name or host. **Add server** defaults
  to **No authentication** and shows token fields when you choose **Bearer token**.

### Fixed

- **Find models** searches the full Opper catalogue allowed by the selected
  project key, including provider and region variants beyond the first 200
  results. Deployed dynamic routes appear first.

- **AI Agent** accepts MCP tools whose input schemas use standard JSON Schema
  keywords such as `minimum`, `maximum`, `format` and `default`. Previously,
  saving the flow failed with “unsupported MCP input schema”.

- **Delete folder** stays visible in the flow list and explains why it is
  disabled when the folder contains flows, archived flows or subfolders.

- Restoring a tenant backup that contains skills no longer fails.

- The admin toolbar counts published server releases only and refreshes automatically.
  Update checks now run hourly by default and also need access to `api.github.com`.
  If you mirror the changelog, set `WORMATION_UPDATE_RELEASES_URL` to your release
  list mirror before upgrading all server replicas.

## [0.58.0] - 2026-12-22

### Added

- **AI Assistant** in the **Code** editor writes, explains or fixes the script for the
  current mode. Review a suggestion and choose **Use script**. Update the server and
  workers before the Admin UI.

- **Copy to canvas** replaces **Debug** on executions. The draft shows the
  execution's input, output and errors on every node, and its trigger output is
  pinned. Test single nodes, use **Run from here** or **Execute** with the original event.

- **Export JSON** is available in the flow editor and exports the canvas,
  including unsaved changes.

- **Tables** now supports Multi-select and Tags. Filter by any, all or none
  of the entries and add a Standard GIN index for selective membership queries.

- **Tables** stores Decimal and Percentage as exact fixed-scale values and
  Duration in whole milliseconds. Workflows read and write all three as strings.

- **Tables** supports URL, Email, Phone number, UUID, External ID and IP
  address. Choose Standard or Unique indexes for a column. CSV preview
  checks unique columns before import. PostgreSQL 17 and 18 are supported.

- **Internal Table v3 → Row Exists** checks each input against the selected
  filters and routes it unchanged to `true` or `false`.

- **Executions** compares failure rates with the preceding period. Open **Statistics**
  to explore trends and daily failures, or use `get_execution_statistics` over MCP.

### Changed

- The **Code** editor adds line numbers, folding, find and replace, and problem markers.
  Help, examples, suggestions and checks follow **All items** or **Each item**, and
  suggestions cover callbacks, local variables and `expr` functions. The expanded editor
  can change the mode. Script errors report the correct line, and **Go to line** opens it
  after a failed test. Update the Code component on the server and all workers.

- **Tables** sets a column's index in **Edit column** instead of the column menu,
  and **Add column** offers an optional index. Name, settings and index are saved
  together. API and MCP clients can send `index_mode` when adding or updating a column.

- Opening a node in the flow editor shows labeled data from pins, tests or a
  recent execution without **Load input**. Results stay available while you move
  between nodes, and **Outdated** marks data that no longer matches the draft.

- **Pin output** is a toggle that captures all output ports. Pinned items appear in
  **Output**, and a list beside **Execute** shows every pinned node.

- `run_flow` and editor tests can reuse a run behind a pin that equals the
  node's complete recorded output.

- The flow toolbar moves **Run input**, **Search canvas**, **Version history**,
  **Flow settings** and **Autosave draft** into **More flow actions** (`…`). The
  Quick menu offers the same actions.

- **Flow settings** groups its fields into **General**, **Runs** and **History**
  and keeps **Save settings** in view. Saving now stores the draft in the same
  step, and closing the dialog asks before it discards changes. **Run timeout**
  accepts seconds, minutes or hours.

- **Add column** in **Tables** now opens on the name and type. Choose
  **Change type** to browse five categories or search all types by name or
  words such as `exact` and `website`. **Save** stays in view, and long lists of
  options and swatches use pages.

### Fixed

- Leaving or reloading a page while it checks your session no longer signs you out.
  If the server cannot be reached, you stay signed in and can select **Try again**.

- **Execute Flow** now shows the saved sub-flow’s name after reloading the
  editor. Previously, the selector could keep showing “Unavailable sub-flow”.

- **Run SQL** in PostgreSQL, MySQL and MariaDB now opens **Bound parameters**
  in **Expression** mode by default. To evaluate placeholders previously saved
  as literal text, switch from **Plain** to **Expression** and save the flow.

## [0.57.0] - 2026-12-21

### Added

- **Code** explains the inputs and return value for each JavaScript mode.
  Press Ctrl+Space after `items[0].` or `$json.` for field suggestions from
  the visible input sample.

- **Webhook Bearer**, **Webhook Basic** and **Webhook Header** credentials can
  use an approved secret-manager reference for their secret field. Workers
  derive a short-lived verifier so rotation needs no flow edit. If no current
  verifier is available, the webhook returns `503`. Deployment aliases remain
  unavailable for incoming webhooks.

- MCP clients can renew one-hour OAuth access tokens automatically for 30 days
  from approval. Reconnect once after upgrading to receive a rotating refresh
  token. **Account → MCP connections** shows when the grant ends and lets you
  restrict or revoke it between renewals.

### Changed

- **Code v2** and **Edit Fields v2 → Number** emit safe whole numbers as
  integers, so URLs can use `/1543/` without `floor()`. Fractions keep their
  value. Existing nodes retain their behavior until you upgrade the draft.

- **Inspect flows** and **Edit drafts** now include folder, tag, icon and
  subflow lookups and mapping, document and log previews. **Edit drafts** also
  allows draft tag changes. Select the preset again at consent to update a
  saved selection. Existing grants keep their permissions.

## [0.56.0] - 2026-12-21

### Changed

- **Admin settings → Network access** warns when any online worker allows HTTP
  Request nodes to reach private networks. Use `WORMATION_HTTP_ALLOW_PRIVATE_NETWORKS`
  on workers (`true` to allow, `false` to block). Existing defaults are unchanged.
  The inverse `WORMATION_HTTP_DENY_PRIVATE_NETWORKS` setting remains a fallback.

## [0.55.0] - 2026-12-21

### Added

- The Marketplace lists available plugins automatically for the selected
  source, including authenticated public GitHub and named Forgejo, GitLab and
  GitHub instances. Filter loaded plugins locally, page results, load more up
  to 10 pages or 1,000 repositories, refresh explicitly and keep query search
  for matches outside the loaded list. GitHub search and release token
  bindings are configured under **Marketplace instances** so **Marketplace**
  focuses on the plugin list. MCP adds `browse_instance_plugins`,
  `browse_public_github_plugins` and `get_marketplace_plugin_listing`.

## [0.54.0] - 2026-12-21

### Added

- Log v3 shows conditional messages, match counts and links to individual
  items in Debug and execution history. Read retained messages over MCP
  with `list_run_logs` or try a sample with `preview_log`.
- Browse public Marketplace plugins from a deployment-local GitHub topic cache,
  open `owner/repository` directly and optionally authenticate public releases
  and downloads separately from Search. Workers reserve the last ten GitHub
  Core requests for Preview.

### Changed

- Browse flow folders one level at a time. Use breadcrumbs or browser history
  to return to a parent, and clear search filters without leaving the folder.
- Installed shows dated GitHub update evidence without making background
  GitHub requests. Choose **Check for updates** for a fresh listing.

## [0.53.0] - 2026-12-21

### Added

- Protected Forgejo actions now support scoped runner enrollment, administrator
  issuance, confidential OAuth clients, account and organization secrets,
  passwords, hooks, transfers, GPG verification and time-limited job reads.
  A separate grant enables worker-signed Forgejo federation requests.
  Separate read grants return selected metadata and omit credential fragments.
- Forgejo draft upgrades infer the resource for legacy operations and preserve
  existing JSON bodies. Review flags unsupported query names and retry settings.
- Installed plugin fields can offer optional repository, branch, label and
  project choices through separately approved worker lookups in the editor and MCP.
- Administrators can bind a protected HTTP action to a dedicated connection,
  an exact target and an approved secret or single-use token destination.
  Flows receive a public receipt. Uncertain writes require reconciliation.
- Plugin forms can search choices locally and filter operations by resource.
  The editor preserves shared inputs and asks for a new operation if the
  current one no longer applies. MCP discovery supports the same filter.
- Installed plugins can upload one input file as a named form part or a
  raw POST body. Review each format under **Manage capabilities**. Existing
  Google Drive uploads keep their current permission and wire format.

## [0.52.0] - 2026-12-20

### Added

- **Linked directories** accept protocol 0.3.0 projects after a review of
  their node kinds, capabilities, retries, destinations and credential access.
  Rebuilds within that access run automatically under the same `devlink.` node
  and account. Access changes show **Review changes** and wait for approval
  while the last approved build keeps running. `PluginService` adds
  `PreviewDevPlugin` and `ReviewDevPlugin`; MCP adds `list_dev_plugins` and
  `review_dev_plugin`; `plugin link` takes `--confirm`.

### Security

- Runs record the development build they started with. A node whose build
  changed, was unlinked or was disabled stops with “Development build changed.
  Start a new run.” before any further request. Protocol 0.3.0 development
  requests and credential tests require the tenant network allowlist for
  private addresses. Workers without these checks cannot claim such runs.

## [0.51.0] - 2026-12-20

### Added

- **Remove Duplicates → Only when value changes** compares each item with
  the previous value, including across runs. For `A, A, B, A`, the node
  forwards `B, A`. Enable **Forward first value** to also send the initial `A`.
- **Remove Duplicates → Across runs** accepts an expiry of `0` to remember
  each distinct key until cleared. For `A, A, B, A`, the node forwards `A, B`.
  The default expiry remains one hour.
- **Clear data** resets both stored keys and previous values across all
  generations and both test and live runs.

## [0.50.0] - 2026-12-20

### Added

- **Plugins → Installed → Upgrade assistant** lists affected flows, prepares
  draft migrations with optional AI field mappings and checks whether the old
  version can be removed. MCP clients can list usage and authorized admin
  tokens can inspect and confirm removal of unused installations.
- Remove Duplicates nodes using **Across runs** now have a **Clear data** button in the flow editor. It shows the live key count and clears every state generation and both test and live keys after confirmation, freeing node and tenant quota immediately. The same operation is available through `FlowService.ClearNodeDedupData` and the `clear_node_dedup_data` MCP tool.

### Changed

- Network Diagnostics adds `operation`, `target`, `ok`, `status`, `checkedAt`, `durationMs` and `details` directly to each item instead of nesting them under `network`.

### Fixed

- Tenant backup and restore preserves across-run Remove Duplicates keys, so repeating events remain suppressed after restoring a tenant.

## [0.49.0] - 2026-12-19

### Added

- HTTP Request v2 returns the parsed body directly and turns each element of a JSON response array into a separate item. Select **Raw data (full response)** to keep `status`, `headers`, and `body` together. Existing HTTP Request nodes keep their saved behavior.
- Webhook v2 and Kafka Trigger v2 process JSON arrays one item at a time in one run. Webhook’s **Use raw data** checkbox passes each parsed body element directly to downstream steps. Existing flows keep their saved trigger behavior.
- Expression previews on recorded data use the selected item's position, input list and available links to earlier nodes.
- Schedule sends `scheduledLocal` with the UTC offset alongside the planned and actual UTC times. Manual Schedule runs with empty input generate a tick at launch.
- Debug from Executions opens the trigger's recorded data. Compare the original event with the items delivered to the next step, including RSS stories and webhook requests.

### Fixed

- RSS, File, IMAP, MQTT and Kafka triggers at v2 keep every item in manually supplied arrays that mix objects and scalars.

## [0.48.0] - 2026-12-19

### Changed

- Uncompiled plugin components compile in the background instead of blocking
  the node palette or hanging runs. The editor refreshes automatically when
  compilation finishes, **Linked directories** shows a **Compiling** status,
  compiling canvas nodes show an info status while loading, and runs needing
  an uncompiled component wait visibly with a retry delay.

### Fixed

- You can change TLS mode on a saved MQTT credential without relinking flows.
  Password-protected connections require the password again before testing or saving.

## [0.47.0] - 2026-12-19

### Changed

- Plugin nodes show their connection first in the sidebar and expanded inspector.
  Forms built with plugin SDK 0.3.0 and hand-written schemas display field help,
  required markers and inline errors. Unsupported controls keep their saved
  values and show a diagnostic.

### Fixed

- Changing a plugin credential's Service URL now saves the new destination
  and requires you to re-enter the secret.
- Only administrators see credential creation actions in the picker.
- Plugin select fields preserve explicitly defined empty options.

## [0.46.0] - 2026-12-18

### Added

- The flow toolbar now includes **Undo** and **Redo** buttons beside **Version history**.
- Set a default time zone in **Tenant profile** or override it in **Flow settings**.
  New flows inherit it for schedules, expressions, Date & Time and local Internal
  Table values. `$now` and `now()` include the flow's current UTC offset.
  Use `$now.toIso()` for UTC. Existing flows keep UTC. Publish shows the
  effective zone and next scheduled run before a change reaches production.
- In Internal Table mappings and filters, choose **Use current time** or
  type `$now` in Expression. The preview and worker adapt the clock to
  Date, Time, Date and time, or Date and time with time zone.
- Use `toDateString()`, `toTimeString()` and `toDateTimeString()` on `$now`
  or an input timestamp to get text without an offset or fractional seconds.
  Use the flow default or supply a time zone such as `Europe/Berlin`.
- The expression editor offers date and time recipes, searchable format codes
  and completion inside `formatDate` and `parseDate`. **Use current time**
  is also available for discovered PostgreSQL timestamps with time zone.
- The Flow assistant uses the same date reference and flags invalid formats
  before offering an expression or draft change.

### Fixed

- The flow editor skips unchanged drafts when saving from the toolbar, the
  Quick menu or the keyboard, preventing duplicate versions.
- `$now` and `now()` truncate the expression clock to whole microseconds.
  Clock-derived values now fit Internal Table timestamps even on nanosecond
  clocks. Supplied timestamps keep their precision. Table errors distinguish
  malformed timestamps, missing offsets and nonzero sub-microsecond digits,
  including digits beyond the ninth.

## [0.45.0] - 2026-12-18

### Added

- Loop over items v2 can process successive pages or poll until a condition
  is met. Sequential iterations resume from saved progress and return a
  completion summary or the final iteration. Existing loops keep For each.

### Changed

- The flow editor shows **Review plugin upgrades** only when a newer stable
  release is enabled and counts each eligible node once.
- The Workers page refreshes node types after plugin protocol activation
  and lets you retry if the refresh fails.
- Internal Table v2 **Select Rows** returns the first batch on `main` by default.
  Enable **Paginate results** for a cursor and `page` output. Upgrading a v1
  read keeps pagination on. The editor asks before removing connections or pins
  when changing pagination or switching to or from Row Exists.
- PostgreSQL, MySQL and MariaDB v2 now list **Row Exists** (previously **Record Exists**)
  beside **Select Rows**. Legacy nodes explain how to access v2.
- Internal Table now calls Create row **Insert row**. Use **Column values → Add column**
  to choose which columns to insert, update or upsert. Column expressions now use
  the same highlighted editor and preview as PostgreSQL. Existing mappings are preserved.

## [0.44.0] - 2026-12-18

### Added

- Create the first administrator from the login page on fresh local installations.
  Production deployments can opt in over a private loopback connection.
- Import up to 10,000 CSV rows into an existing Internal Table from the grid
  or MCP. Map columns, preview typed values and append the entire file atomically.

### Changed

- Marketplace batches GitHub tag lookups and reuses public version listings
  for ten minutes per worker. Refresh versions and Preview still check GitHub live.

## [0.43.0] - 2026-12-18

### Added

- Internal Table now supports **Upsert row**. Choose one or more mapped columns
  to update a matching row or insert a new one without looking up its row ID.

## [0.42.0] - 2026-12-18

### Added

- Administrators can force removal of a plugin version when only draft nodes
  block it. Drafts keep their nodes and require repair or reinstallation.

## [0.41.0] - 2026-12-18

### Changed

- Installation administrators can activate plugin protocol 0.3.0 from
  **Workers** while compatible, drained workers stay online. The page shows
  which worker checks are pending. Upgraded servers pick up the change without
  restarting. Global pause stays on until an administrator resumes processing.

## [0.40.0] - 2026-12-18

### Added

- **Workers** shows the active plugin protocol, the server target and each
  worker’s reported support. Installation administrators can activate the
  supported protocol during maintenance from this page.

## [0.39.0] - 2026-12-18

### Added

- Installation administrators can pause workflow claims on one worker or across
  all tenants, monitor draining and resume processing from **Workers**.
- New installations enable versioned nodes and plugin protocol 0.3.0
  automatically. Existing installations can upgrade both during maintenance
  with `wormation-server migrate --activate-plugin-protocol`.
- Expand node details to edit parameters alongside input data, test the node
  and inspect output. Restore the sidebar without losing your edits.

### Fixed

- Executions now offers Debug only for finished runs with retained trigger
  output, avoiding a failed replay when successful runs discard their data.
- The HTTP credential editor accepts a full test URL on the allowed origin
  or a path, and shows the field directly for service presets.

## [0.38.0] - 2026-12-17

### Added

- MCP clients can read authoring guides, tenant context and example flows,
  search the same content with tools and generate integration node settings
  from installed plugin descriptors.
- Coding agents can search installed nodes, inspect configuration-dependent
  ports and use `get_flow_authoring_guide` for working MCP request examples.
- Open **Account → My profile** to check your account and tenant role,
  copy the MCP server URL and access Appearance and API tokens.
- Connect a coding agent over OAuth at `/mcp`, select the tools it may use
  and restrict or revoke access in **Account → MCP connections**. Agents can
  check their management context and guard draft edits against stale versions.

### Changed

- *API tokens* lists manual bearer tokens. *MCP connections* lists OAuth
  grants and provides setup examples for eight clients.
- Newly issued API tokens use the `wmt_` prefix.

## [0.37.0] - 2026-12-17

### Added

- Marketplace admins can use a GitHub API credential for public-only search.
  Search shows remaining quota, reset and retry times, and labels cached pages
  served during throttling. Server replicas and workers share search budgets.
- The Plugin Marketplace documentation and User Guide explain why service
  integrations such as GitHub are installed as plugins instead of shipping
  with the base installation, with diagrams of the split and the update path.
- New documentation diagrams show the plugin version lifecycle, run statuses,
  items flowing over ports, trigger sources and tenant storage. The crate,
  system, plugin and tutorial diagrams are regrouped for readability, and
  `contribute.adoc` describes the diagram conventions.
- Code blocks in the documentation now get syntax highlighting at build time.

## [0.36.0] - 2026-12-17

### Added

- Plugin header credentials can declare a fixed authentication prefix such as
  `Token ` so users paste only the secret.

## [0.35.0] - 2026-12-17

### Added

- Editors can open the Flow assistant from the app header. Outside the flow
  editor it answers questions using the current page’s User Guide article,
  even when no flow exists.
- Installation administrators can prepare tenant deletion, download its
  recovery point and confirm by typing the tenant slug. Only tenants with
  zero credentials and zero flows skip backup.
- Installation administrators can download encrypted tenant backups and
  restore them into new, inactive tenants for review.
- Review installed plugin upgrades for selected draft nodes in the editor or MCP, with optional Flow Assistant field mappings. Existing publications stay pinned.
- Choose existing SSH and SFTP files or an SFTP upload destination without running the node.
- Browse remote directories over pinned SSH or SFTP connections through a worker. Deploy workers first.
- Browse approved server directories when linking a development plugin. Set `WORMATION_PLUGIN_DEV_BROWSE_ROOTS=/projects` for a mounted project tree.

### Changed

- New Discord workflows use separate bot, webhook and approval plugin nodes.
  Draft replacement preserves legacy send behavior and pending native waits.
- New Forgejo, GitLab and GitHub actions use Marketplace packages. Replacement
  keeps the saved API or HTTP credential and leaves inbound triggers in place.
- New Sheets and Gmail flows use Marketplace packages. Draft replacement
  supports linked Google accounts or the original approved HTTP binding.

## [0.34.0] - 2026-12-17

### Added

- Discord bot plugins can request signed choices and text replies. The host
  verifies the responder and resumes the waiting run.

### Changed

- New Notion, Slack, Telegram, Google Drive and Calendar flows use Marketplace packages.
  Draft replacement keeps Notion and Slack HTTP bindings and prompts for
  an explicitly linked Calendar account with the appropriate permission.

## [0.33.0] - 2026-12-17

### Added

- A pinned OAuth consumer can offer an existing HTTP credential at the same
  origin after separate administrator approval for the installed node kind.
- Plugin administrators can approve a GitHub, GitLab or Forgejo API
  credential type for an installed node kind. Existing HTTP grants alone
  do not grant access to forge credentials.
- File downloads can preserve the HTTP status and redacted response headers
  alongside a reference to the stored file.

### Changed

- New YouTube flows use the Marketplace package and a linked read-only
  Google account. Editor and MCP replacement previews show the saved page
  limits and require explicit account selection.

## [0.32.0] - 2026-12-17

### Added

- Consumers can bind a subset of a pinned credential provider's types.
  Only those types are available for approval and account linking.

### Changed

- New Airtable flows use the Marketplace package. Draft replacement keeps
  the existing HTTP credential after explicit confirmation.

## [0.31.0] - 2026-12-17

### Added

- Protocol 0.3 plugins can require a generic HTTP credential and opt into
  10 MiB request and response bodies for batched requests.

### Changed

- New WordPress flows use the Marketplace package. Draft replacement keeps
  public reads anonymous and preserves Basic or bearer authentication.

## [0.30.0] - 2026-12-17

### Added

- Protocol 0.3 batched plugins can opt into 100-page reads and fresh random
  values per input. The aggregate request limit stays at 1,024.

### Changed

- New NocoDB, Todoist and Home Assistant flows use Marketplace packages. Existing native nodes stay
  available, with optional draft replacement in the editor and MCP.

## [0.29.0] - 2026-12-17

### Added

- Plugin credentials can inject the fixed `xc-token` authentication header.
- Batched plugins can opt into bounded GET pagination and render expressions
  inside JSON code fields.

### Changed

- New Capacities and Postiz flows use Marketplace packages. Existing native nodes
  remain executable. The editor and MCP can preview and save a replacement
  in the draft with a separately selected plugin credential.

## [0.28.0] - 2026-12-17

### Added

- Opt-in plugin protocol 0.3 supports per-kind retry policy, execution time,
  field expressions and item outcomes. Installations must upgrade all workers
  and activate the protocol before installing these packages.
- Administrators can grant file transfers and approval notifications per
  installed node. Standalone providers support OAuth authorization code with
  PKCE and scoped routes. Secret paths and stored webhook URLs stay on the host.

## [0.27.0] - 2026-12-16

### Added

- Installation administrators can allow private IP addresses and subnets per
  tenant under **Network access**. Upgrade all workers before enabling ranges.
- **Discord Webhook** sends confirmed channel messages without a bot using
  an encrypted Webhook URL credential. Upgrade workers before adding the node.
- Credentials and OAuth apps can reference approved 1Password Connect fields.
  Upgrade workers before enabling the provider.
- Flow editors show other viewers, refresh clean drafts and protect local edits
  with conflict comparison. Optional autosave shares draft revisions without publishing.
- Installed plugins show **Outdated** with the newest version installed in this
  tenant and the newest stable release listed by the recorded source.

### Changed

- The plugin host and examples now use the independent Wormation plugin SDK.
  The `wormation:node@0.2.0` contract and legacy component support are unchanged.

## [0.26.0] - 2026-12-16

### Added

- The Team audit log and JSON export show the access channel for each new event.
- Tenant administrators can review failed password and live single sign-on attempts in the audit log.
- Load input previews direct pins without running upstream steps. Manage pinned ports, capture all outputs together and test the selected node in isolation.
- Execute an unsaved SQL statement with one JSON test input and inspect paged results in a resizable pane inside the full-screen editor.
- Marketplace results and Versions show the source forge and mark official Wormation repositories on GitHub and Codeberg.
- New GitHub Releases include version-pinned production Compose downloads and migration guidance after all three images are verified.
- Check DNS, ICMP, domain registration (RDAP), TLS expiry and TCP availability from workers with Network Diagnostics. An unset or blank `WORMATION_NETWORK_POLICY` permits public checks, using Cloudflare (1.1.1.1) for DNS and IANA's registry directory for RDAP. Set a JSON allowlist to restrict targets or `{"mode":"disabled"}` to deny all checks.
- Discord v2 manages channels, messages and members and can suspend a run for a signed choice or text response.
- Create and update WordPress posts, pages and users, browse categories and tags, and read multiple pages in one operation.
- Render Markdown as HTML fragments with tables, strikethrough, escaped raw HTML and filtered links.
- Chain up to eight expressions on each Map Fields v2 connection, preview the typed result and reorder steps before conversion.
- Remember non-secret flow and tenant values across runs with Variable, and carry temporary JSON across steps with Stack. Manage test and live values separately.
- PostgreSQL, MySQL and MariaDB nodes v2 can route original items based on whether a matching record exists, count, update or delete matching rows, and call functions or procedures with ordered parameters.
- Write SQL with PostgreSQL, MySQL and MariaDB highlighting and completion. The full-screen schema browser opens at the working schema on desktop, remembers open branches and lets you refresh metadata or drag quoted names into a statement.
- Explore GraphQL schemas, complete queries with field suggestions and run queries or mutations without running the rest of the flow. MCP clients can load schemas with `begin_graphql_schema` and `get_graphql_schema`.
- Expand Map Fields, JavaScript and raw node JSON into a full-screen editor with a separate draft.
- Filter, If and Switch now support typed comparisons, date and array operations, and optional per-rule type conversion.
- Build minute, hourly, daily, weekly and monthly schedules without cron syntax. Search time zones in Schedule, Date & Time and Google Calendar.

### Changed

- Plugin removal now lists blocking accounts and compatible versions, with links to review usage and grant reuse before rechecking.
- The flow editor opens at the leftmost trigger, leaving room for downstream steps. Icons distinguish the tabs in the node panel.
- The MCP authorization page now shows the tenant, redirect URL and a plain-language description of each requested permission in a centered layout with light and dark modes.
- Release builds generate architecture-specific license notices and verify the downloads and all three images before publication.
- The documentation now groups installation, development, architecture, plugins, nodes, AI, use cases and tutorials by task. Existing page bookmarks still work.

### Fixed

- **Check for updates** and **Outdated** now include prereleases for plugins installed from a prerelease, even when the tag looks stable.
- The quick menu waits for the initial page to load so opening it after a refresh no longer loses the search.
- Discord v2 accepts expressions in React with Emoji and requires one Unicode emoji sequence or a custom `name:id` for both literals and rendered values.
- Discord v2 rejects message responses with missing or non-string content or an incorrect channel. Empty message text remains valid.
- Network Diagnostics now reports TCP socket timeouts as `timeout` rather than `unreachable`, with `open: null`.

## [0.25.0] - 2026-12-16

### Added

- Configure SSH commands, working directories and file transfers in the flow editor with dedicated password or private-key credentials and an optional jump host.

### Fixed

- Deployment environment now lists `WORMATION_SSH_COMMANDS_FILE` under Server and worker.

## [0.24.1] - 2026-12-15

### Fixed

- PostgreSQL insert and upsert column mappings coerce text values to the target column type, so timestamp, UUID, numeric and other typed columns no longer fail.
- Query results include PostgreSQL `CHAR` and `CHAR[]` columns as text instead of reporting them as unsupported.

## [0.24.0] - 2026-12-15

### Added

- HTTP Request supports sequential and bounded parallel batches, ordered responses and optional pauses between batches.
- Loop over items runs inline steps in sequential or parallel batches. Wrap a chain, nest loops, inspect iterations or extract reusable steps. Node groups organize the canvas without changing execution.
- Loop frames can be resized and show standard input and Done connectors. Failed batches report the underlying step error directly.

### Fixed

- Load input inside a loop now previews the first batch without executing the selected step or the rest of the loop.
- Plugin approval actions stay visible on small screens while administrators scroll through credential types.

## [0.23.0] - 2026-12-15

### Added

- Standalone credential providers let administrators approve connection types and save accounts before installing any consumer. Accounts survive removal of the last consumer.
- OpenTelemetry spans for native and WASM node attempts, plugin operations, HTTP requests, AI, database and vector calls. Workers expose request and plugin metrics and optionally forward W3C trace context to selected origins.
- Independent tenant plugins can share saved connections through a versioned, data-only credential provider. Each consumer pins its contract and requires separate administrator approval. Removal checks protect dependent plugins and credentials.
- Installation administrators can create, preview, contrast-check and transfer custom light and dark schemes in **Platform appearance**. Use the active tenant’s Flow assistant to draft colors, then save them for everyone to choose in **Appearance**.

## [0.22.0] - 2026-12-15

### Added

- Set `WORMATION_PLUGIN_DEV_LINKS=true` on a development server to link any number of independent project directories per tenant in **Plugins → Development**. Rebuilds refresh the editor and subsequent runs without uploading a package. Runs show the executed SHA-256, and invalid builds leave the last good build active.
- Plugin credentials can describe a whole connection. Credential types declare public connection fields, including selects with defaults, and with `expose = true` the plugin receives the credential's Service URL and public fields, never its secrets. A new `oauth2_client_credentials` strategy exchanges a client ID and secret at the publisher's approved token URL and refreshes the token on the worker. A node can accept several credential types, for example a token connection and an OAuth connection. Fields can carry help texts and placeholders, the Service URL of a plugin credential can be changed by entering its secrets again, and types can accept a base path in it, such as a tenant ID.
- Installation administrators can preview light and dark color schemes in **Platform appearance** before saving them for everyone.
- Installation administrators can set a default corner radius, starting at `0.375rem`. Users can override it and preview both color schemes and corners under **Account menu → Appearance** before saving their browser preferences.
- Search the topic list when choosing an icon or emoji for a flow or table.

### Changed

- The active navigation underline now animates unless you prefer reduced motion. Settings pages, creation dialogs and changelog filters have more consistent spacing. Thanks to @ResuBaka for [PR #1](https://github.com/wormation/wormation/pull/1).
- The default corner radius increased from 2px to 6px. Existing installations using 2px automatically switch to 6px.

### Fixed

- **New conversation** in Workflow Chat now clears the selected workflow and unsent message even when you're already on the new conversation screen.

## [0.21.0] - 2026-12-15

### Added

- Administrators can share selected credentials with compatible versions of the same tenant plugin under **Manage capabilities**. Switch a draft node to an approved version without copying its secret. Rotation affects all linked versions; access can be revoked independently.
- The installed plugin list shows credential usage per version, including shared and unavailable accounts and links to inspect their flows.
- Each installed plugin version shows its linked node and flow counts. Remove unused versions directly, with a check for package dependencies, unfinished runs and retained history.

## [0.20.0] - 2026-12-15

### Added

- Merge can match on several fields at once. In **Combine by matching field**, choose **Add field** for each additional condition.
- Tenant plugins can ship their own icons. A manifest declares up to eight SVG icons under `[icons]` and a package icon with `icon`; each node chooses `plugin:<name>` or a built-in icon in its descriptor. `plugin pack` embeds the files, and the server keeps only an allowlist of shapes, attributes and colours. The Plugins page, the marketplace preview, the palette, the canvas and the node panel show the icons.

### Changed

- New **Edit Fields** nodes start with *Keep only edited fields* checked. Existing nodes, and nodes saved without the option, keep extending each item.
- The plugin manifest limit rises from 16 KiB to 96 KiB to make room for icons.

## [0.19.0] - 2026-12-15

### Added

- Tenant plugins can take their destinations from credentials. With `hosts_from_credentials = true`, a plugin credential type without a fixed `origin` accepts any public HTTPS Service URL, and the plugin may call the URL of the credential selected on the node. Connect one marketplace package to any number of self-hosted services without approving each host.

## [0.18.0] - 2026-12-15

### Added

- Tenant plugins for self-hosted services can let administrators approve their destinations. With `tenant_hosts = true` in the manifest, *Manage capabilities* accepts exact host names, and plugin credential types without a fixed `origin` store a Service URL per credential on an approved host. One marketplace package now serves any number of installations.

## [0.17.2] - 2026-12-15

### Fixed

- Browser smoke tests now verify workspace access after membership removal without racing a redirect and expect Retention in the administrator's User Guide.

## [0.17.1] - 2026-12-15

### Changed

- The plugin SDK now generates bindings for `wormation:node@0.2.0`. Updated hosts also run existing `rustmation:node@0.2.0` components.

## [0.17.0] - 2026-12-15

### Added

- Tenant plugins can define version-specific Bearer, Basic or custom header credentials, bind them to individual nodes and offer a connection test. Administrators approve each type and destination separately.
- Tenant admins can register multiple Forgejo and GitLab instances, search each marketplace and install pinned plugin releases. GitHub.com also supports authenticated discovery.
- GitHub API, GitLab API and Forgejo API credentials work in both integration nodes and the marketplace. Create, test or edit credentials directly from marketplace instances and private Git sources.
- After installing a plugin, administrators can review permissions and enable that version immediately or leave it disabled.
- The Plugins page now includes a Development tab with starter repositories, build and test commands, and publishing instructions.
- Installed plugin versions list their exported nodes, with editor names and descriptions for enabled nodes.
- Discover plugin releases on GitHub or register a private HTTPS Git source. Preview exact packages, compare permissions and install versions side by side.
- Set separate retention limits for successful and failed executions, saved revisions and snapshot storage. Automatic cleanup preserves execution statistics for the lifetime of the flow.
- Pin built-in node behavior after a coordinated cutover. Preview draft upgrades, audit references and worker support with `node-versions`, and choose count-only logging with Log v2.
- Publish standalone Rust (`wormation/plugin-hello-rust`), JavaScript (`wormation/plugin-hello-javascript`), and Python (`wormation/plugin-hello-python`) Hello World GitHub Template and example plugin repositories showcasing host-rendered editor fields, dynamic ports, host logging, and a dummy HTTP credential connected to Postman Echo, and update the developer documentation to reference them.
- Publish Rust, JavaScript and Python starter plugins as verified GitHub Release assets with `wormation/plugin-release-action`.
- Start standalone Rust, JavaScript and Python plugins from tested templates. The Format greeting example shows how compiled plugins can add conditional controls to the running editor.
- Redesign the API tokens page as a getting-started hub: a three-step guide, an overview of the MCP server, gRPC-Web API, `wormationctl` and webhooks with their endpoints and typical scopes, and highlighted copy-ready snippets for Claude Code, Claude Desktop, Cursor, OpenCode, Google Antigravity, Vibe, curl, `buf curl` and TypeScript. Token creation offers scope presets with descriptions and shows an `export WORMATION_API_TOKEN=…` line for the new token.

### Fixed

- Large JavaScript and Python plugins now have a separate validation timeout after download. Admin settings shows installation progress, a live validation log, clearer marketplace status badges and expandable package details.
- Reject malformed plugin field and select option entries during upload or directory registration before they reach the editor.

## [0.16.0] - 2026-12-14

### Added

- Configure Insert row and Upsert row by column in PostgreSQL, MySQL and MariaDB. Choose Add column to map typed values or highlighted expressions, and select conflict keys for upserts. Fields is the default for empty configurations. Existing JSON configurations still work.

### Fixed

- Read MySQL and MariaDB TIMESTAMP columns with the driver's timestamp decoder.
- Close failed execution and live update error banners above the canvas without losing access to node errors.

## [0.15.0] - 2026-12-14

### Added

- Choose Valkey/Redis or Kafka for run dispatch and live status updates. System overview shows connectivity and pending dispatches; Workers flags mismatched backends.
- Format sticky notes in Rich text or Markdown, choose a callout type and color, and resize notes directly on the canvas.
- Installation administrators can check for newer releases in System overview or Changelog. The header flags security updates and withdrawn releases.
- Choose a workspace after signing in to multiple tenants. Tenant administrators can add descriptions, tags, icons and logos to distinguish workspaces.
- Set independent light and dark installation logos. Uploads resize automatically without cropping. Preview each logo at its actual header and sign-in sizes before saving. Each mode uses only its own upload or the built-in Wormation artwork.
- Installation administrators can search the running server's release history in Admin settings → Changelog.
- Browse open-source licenses from Sign in or the Account menu, and find the same notices under `/licenses/` in every published image.
- Open the technical docs from the in-app User Guide, or browse the node catalog from the Flow editor help article.

## [0.14.0] - 2026-12-14

### Added

- Click a node and press Shift+Right Arrow or Shift+Left Arrow to select it and all nodes on that side of the canvas.

### Changed

- Click once to select a node. Double-click or press Enter to open details, then click once to inspect another node. Escape closes details before clearing the selection.

### Fixed

- Right-click inside a multi-node selection to open Canvas actions without clearing the selection.

## [0.13.1] - 2026-12-14

### Added

- Drag the **+** beside a node output onto empty canvas to choose and connect a node at the drop point.

### Fixed

- Keep Quick Add open when releasing a connector on empty canvas so you can start typing immediately.

### Changed

- Choose the TLS mode from a dropdown when creating MySQL, Redis/Valkey, Kafka, MQTT and SMTP credentials.

## [0.13.0] - 2026-12-14

### Added

- Administrators can edit the selected credential directly from a node’s settings.
- Choose PostgreSQL TLS mode from a dropdown, including encryption without certificate or hostname verification (`require`).
- Align flow nodes left to right or top to bottom. Shift+drag selects whole nodes to move, disable or delete together.
- Drag an input field onto **Add field** in **Edit Fields** to create a named expression mapping. Reorder fields by dragging their grips or using the up and down arrow keys.
- Shift dates with `sub`, `minus` and `plus`, for example `{{ $now.minus(15, "minutes") }}`. The expression editor’s **Ask AI** can write, explain or fix a selection and preview the result before insertion.

### Fixed

- Keep the credential editor open when you click outside it so you don’t lose unsaved changes.
- Keep the expression editor steady as function hints, preview results and errors change while typing.

## [0.12.1] - 2026-12-13

### Fixed

- **Limit** preserves links to the original input rows and accepts whole-number expression results such as `2.0`. Find it by searching for “maximum items” in the node palette or Quick Add.
- Fix the Docker image build: the example Code plugin now passes the current time to date-aware expression function calls.

## [0.12.0] - 2026-12-13

### Added

- Transform text, extract or replace regex matches, and calculate per-item results with **Transform Text**, **Regex** and **Math**. Enable advanced statistics in **Compute Metrics** for quartiles, percentiles and population statistics.
- Calculate relative dates and calendar boundaries, convert Unix timestamps, and use `clamp`, `compact`, `chunk`, `endsWith` and `defaultIfEmpty`. Search expression Help with F1, insert examples and jump to preview errors.
- Load Internal Table columns on either side of Map Fields. Choose **Use mapped fields** on Create row or Update row to fill matching inputs while preserving existing assignments.

## [0.11.0] - 2026-12-13

### Added

- Map records visually with **Map Fields**, including database column discovery, offline auto-matching, optional AI suggestions and a row preview before writing.
- Convert documents in **Format Parser** and preview the source, parsed data and next item side by side. Choose structured values or JSON, YAML, XML, HTML or CSS text.
- Configure, test and activate OpenID Connect from **Admin settings → Authentication**. Tenant owners can require SSO after verifying a fresh owner sign-in.
- Connect OpenBao or HashiCorp Vault KV v2 in **Admin settings → Secret managers**, test Token or AppRole access from a worker, and reuse keys in credentials and OAuth apps without editing worker files.
- Show non-secret OAuth 2 connection status badges (**Connected**, **Not connected**, and **Connected · no refresh token**) in **Credentials**, inside the credential editor, in node credential pickers (with a quick **Authorize** action for admins), and in read-only MCP `list_credentials`.
- Add **Admin settings → OAuth apps** so tenant administrators can register reusable OAuth 2.0 client credentials once per provider (sealed or external secret alias, rotated atomically with `credentials rotate`) for one-click **Save & Connect** flows on matching service presets.
- Add guided third-party service presets (including Google Calendar, Google Drive, YouTube, Gmail, GitHub, Todoist, Capacities, Postiz, NocoDB, Home Assistant, Discord Bot, and Telegram Bot) with node-aware pre-selection, copyable OAuth callback URL, built-in read-only test endpoints, and an inline **Save & Connect** 3-legged OAuth flow inside the credential editor.
- Test credential connections directly inside the **New credential** and **Edit credential** dialogs before saving, including pre-save SFTP host key fingerprint discovery and connection tests for AI provider and MCP Server credentials.
- Add a task-oriented **Install on a server with Docker** guide (published GHCR release images, `docker/compose.production.yml`, first login, TLS reverse proxy, credential keys, upgrades, scaling) linked from the docs overview and Quick Start; the deployment reference now covers the Compose stack's ports, volumes, environment variables, and upgrade path.

### Changed

- Define Map Fields targets by name and data type, preview fields from example JSON, and see how to connect a database for column discovery. Applying a target schema now brings the first columns into view.
- The XML **Values** output of **Format Parser** and **Parse XML** keeps source prefixes such as `xhtml:link`, includes explicit `xmlns` declarations, and puts attributes directly on element objects unless they share a key with a child. Update mappings that use braced namespace keys, stripped prefixes, or `@attributes` for fields without a collision.
- Move the canvas **+** button farther from the output connector so it's easier to click the intended control.

### Fixed

- Map Fields accepts explicit IDs for PostgreSQL `GENERATED BY DEFAULT` and MySQL/MariaDB `AUTO_INCREMENT` columns. Reload saved target schemas to pick up the corrected metadata.
- Dragging an array from **Input → Fields** into **Split Out** sets its plain field path.
- Highlight JSON in Format Parser previews and keep syntax highlighting in node data views for large results, including parsed sitemaps.

## [0.10.0] - 2026-12-13

### Added

- Tables and standalone flows share a searchable icon picker with the full Lucide catalog grouped by topic and a collection of emoji. Change a flow icon from the directory or the editor's **Flow settings** without publishing.
- Send a **Workflow Chat** message with **⌘+Enter** on macOS or **Ctrl+Enter** on Windows and Linux.
- Render Markdown in **Workflow Chat** replies, including tables and code blocks.

### Changed

- `just dev` now stops existing dev servers, workers and Admin UI instances in the same checkout before restarting them.

## [0.9.0] - 2026-12-13

### Added

- Import flows with missing credentials as inactive drafts. Canvas warning triangles identify nodes that need configuration and explain what to fix.
- Show Workflow Chat input fields before a run, load sample chat input in the editor, and set up per-conversation AI Agent memory in one click.
- Add versioned skills and MCP tool discovery to **AI Agent**, with explicit tool bindings, on-demand instructions and tool details in the execution trace.
- Let users permanently delete their own **Workflow Chat** conversations.
- Document direct Gemini, DeepSeek, and Mistral setup for AI nodes. Gemini agents can continue after tool calls, and DeepSeek supports locally validated structured results and tool calls.
- Let published flows serialize triggered runs by a business key, while unrelated keys can run concurrently.
- Add **NocoDB** to look up, filter, create, and update records in a configured base and table.
- Add **Todoist** to create and retrieve tasks or list the active tasks in a project.
- Add **YouTube** to list the authorized user's liked videos with read-only OAuth and bounded pagination.
- Add **Strava Activity Trigger** to start flows from activity notifications for linked athletes using one callback per application.
- Add **Capacities** to append Markdown to daily notes, create objects from Markdown, and save web links.
- Add a read-only **Home Assistant** node for entity state, attributes, and timestamps.
- Add **Discord Approval Request** to send **Approve** and **Reject** buttons for a durable Approval. Only the linked Discord account of the assigned tenant approver can decide.
- Add **Postiz** to schedule a text post on a connected account, including from the approved branch of an **Approval** node.
- Extend **Forgejo** with repository and pull request details and binary file reads by ref.
- Add **Workflow Git** to clone, pull, commit, and push workflow files through a configured HTTPS repository.
- Add **Workspace Files** to write, find, and read named files in a workspace that follows the run between workers.
- Add **Parse iCalendar** to extract events from text and `.ics` files, preserving local times and recurrence rules.
- Add **Workflow Chat** for signed-in users to start and continue conversations with active, published workflows.
- Add `wormationctl` to check API and workflow health, inspect executions, and administer tenants and memberships over gRPC-Web.
- Discover and map input for all 13 built-in triggers before a run. Prepare examples or capture events for the mapper, then load the selected sample to test upstream steps.
- Organize **Tables** in nested folders with drag-and-drop, keyboard-accessible move actions, and a searchable flat list.
- Add table icons and configurable Rating, Color, Checkbox, and Single select fields to Internal Tables.
- Add **Google Calendar** to list events in a time window and create or update all-day or timed events.
- Add **Screen Text** to block or redact selected text fields before a model call.
- Let **Execute Flow** choose a published sub-flow with an expression and a list of allowed aliases.
- Validate **AI Agent** final results against a JSON schema, with optional one-call repair that does not repeat tools.
- Count items and calculate grouped numeric summaries with **Compute Metrics**.
- Upload run-scoped files to Google Drive with a filename, media type, and optional parent folder.
- Start workflows from signed GitHub issue events, with repository and action filters, delivery deduplication, and trigger health.
- Invoke a fixed agent endpoint with typed arguments and validated results using **Call External Agent**.
- Find and read posts as plain text with the read-only **WordPress** node.
- List object metadata and grouped prefixes in **S3 Storage** with bounded pagination, and create zero-byte folder markers.
- Press **Ctrl+K** (**⌘+K** on macOS) to open the Admin UI Quick menu. Run actions for the current page, jump to another page, switch tenants, or search resources in the active tenant. The same permission-aware resource search is available through MCP.

### Changed

- Manage the Flow assistant in **Admin settings → Flow assistant**. It starts disabled for new tenants, and an administrator chooses which default model it uses. Existing configured models are kept; tenants that relied on the built-in Anthropic model must choose one.
- In the flow editor, **Ctrl/⌘+Shift+F** opens Search canvas directly. You can also open it from the Quick menu.

### Fixed

- Group **Internal Table** with the other **Data** nodes in the flow editor.

## [0.8.0] - 2026-12-12

### Added

- Build nested AND/OR filters in the table grid and saved views, in If, Filter, and Switch, and in Select Rows on PostgreSQL, MariaDB, and MySQL. SQL filters run in the database before pagination.
- List, create, and delete saved internal table views through MCP.
- Publish version-tagged server, worker, and Admin UI Docker images to GitHub Container Registry.
- Run a production Docker Compose stack using the published container images and a persistent PostgreSQL volume.

### Changed

- The Flows list displays tags in a dedicated column and keeps each flow on one line. Open the **+** count to see extra tags.

## [0.7.0] - 2026-12-12

### Added

- Run operator-approved SSH commands using tenant-bound credentials and pinned host keys. Interrupted commands are never replayed automatically.
- Read and write run-scoped JSON files and round-trip arbitrary file bytes as Base64.
- Combine items across up to four Merge inputs by position or matching fields, with linked-item ancestry for every contributing row.
- Manage typed, linked tenant data in **Tables** and read or change it in workflows with **Internal Table**. The gRPC and MCP APIs support the same catalog, revision checks, filtering and paging.
- Save a table’s filters as a named, bookmarkable view shared with the tenant.
- Build nested **All (AND)** and **Any (OR)** filters in **Internal Table → List rows**, including **Starts with** and **Ends with** for text. The MCP row-list tool also accepts grouped filters.
- Archive and restore standalone workflows without losing version or execution history. Admins can preview dependencies and permanently purge selected archived flows.
- Export selected flow drafts together from the Flows page. Bundle downloads use `.bundle.json`.
- Open the English User Guide from **Help** on any Admin UI page. The matching article opens over your current work, with screenshots for key tasks and a shareable link.
- Browse **Credentials** in folders by type or as a flat list, open the flows that reference each credential, filter for credentials with no flow references, and see whether secret values are stored in Wormation, externally, or both.
- Choose **Wormatia** for light and dark mode in the Admin UI, with colors from the VfR Wormatia 08 Worms website.

### Changed

- Flow names have a workflow icon in the Admin UI lists, making them easier to spot among folders.
- Open **Flow health** from the **Flows** list to inspect or export published flows. Existing **Published fleet** links still work.
- Admin UI error popups stay open until dismissed. **Copy error** includes the full message and available details, such as a gRPC status or the failed execution’s run and node.
- **Breaking:** `DeleteFlow` now archives the flow. Permanent deletion requires `flows:purge` and a selection from the archive preview.
- Edit existing table rows directly in the grid. New columns default to **Short text** (`varchar`, 255 characters), and the column picker uses plain-language type names.
- Choose column types in groups with icons and example values in the **Add column** dialog.
- Work in a spreadsheet-style table with a fixed header, arrow-key selection, Tab-to-save editing, and a column **+** in the header. Add rows in place and keep them at the end of the table after saving.
- **Breaking:** **Internal Table** emits flat row items with `id`, `revision`, and column keys at the top level. Update downstream expressions from `$json.values.<key>` to `$json.<key>`. Restart paging from the first page if you have a cursor from before the upgrade.
- Use `.wormation-plugin` for new WASM plugin bundles. The Admin UI and `plugin test` still accept existing `.rmplugin` bundles.

### Fixed

- **Import JSON** on the Flows page accepts flow bundles without variables, including the node smoke test examples.

## [0.6.0] - 2026-12-12

### Added

- Browse and create tenant environments, manage their non-secret variables, and select existing environments in flow settings, bundles, Git sync, and packages.
- Free an occupied local development port with `just dev-free-port <port>`. `just dev` reports API and Admin UI port conflicts before startup when `lsof` is available.
- Publish, import, and export versioned flow packages in **Library**. Organize their flows and folders by dragging them as in **Flows**, and call a named entry on an exact release from other flows.
- Publish package drafts as automatically numbered releases (`v1`, `v2`, …) and open the editable draft from an installed release.
- Add and edit package entry points in a guided form with reachable result nodes and typed output fields.
- Test a saved package member directly from its Sub-flow trigger, including private members with no entry point.
- Load upstream input and test individual nodes on an unsaved package member canvas.
- Pick required environment variables from existing names when editing a package draft.
- Bring recorded execution data into the flow editor to retest a node or rerun a draft with a node's retained output.
- Set node breakpoints for interactive debug runs. Inspect a paused node's input, then continue or cancel without affecting automatic executions.
- Select a recorded execution for debugging directly from history. **Execute** uses the selected execution’s trigger data and honors editor breakpoints.
- See which connections carry data: a short pulse shows direction during execution, and the routed connections stay highlighted afterward.
- Delete unused deprecated Library releases. Library explains which saved caller, dependent release, or execution history still uses a release.
- Define Sub-flow input fields with a name, type, and required checkbox. Open **Edit JSON schema** when you need the underlying contract.
- Widen the **Input** pane from the panel's outer left edge without narrowing **Parameters**. Input opens on color-coded **Fields**, followed by **JSON** and **Table**.
- Use typed expressions for runtime node parameters, including numbers, booleans, dropdowns, arrays, and objects. Switching back to **Plain** restores the last fixed value.
- Use `mapBy`, `filterBy`, and `findBy` to transform or select array elements with bounded expressions.
- Generate seeded sample records or fill fields on existing items with the **Faker** node. Choose from 34 generators for contacts, addresses, products, prices, timestamps, and more.
- Generate plain-text or Markdown placeholder paragraphs with the **Lorem Ipsum** node.
- Read CSV files as items and export items as CSV binary objects for S3 or SFTP.
- Inspect execution timings in the editor or over MCP; opt in to detailed node phases and waits with `WORMATION_EDITOR_TRACE_DETAIL=true`.
- Ask the Flow assistant to explain execution timings and follow its references back to the trace.
- Resolve credential fields at runtime from Vault, OpenBao KV v2, or AWS Secrets Manager.
- Cancel active runs and retry failed executions from MCP with a scoped token.
- Show the latest outcome and schedule for published event triggers in the editor and over MCP.
- Organize workflows into nested folders or switch to a flat list. Expand draft or published sub-flow calls and edit tags from the flow list.
- Open a sub-flow from its **Execute Flow** node and use the editor breadcrumbs to return to a caller or the Flows list.
- Open the menu beside a folder breadcrumb to jump directly to another flow in that folder.
- Open a flow’s folder or any parent folder directly from its editor breadcrumbs.
- Drag flows and folders between folders. Find management actions in each row's **…** menu in the flow list.
- Delete a standalone flow directly from **Flow settings**.
- Select multiple flows in **Folders** or **Flat list** and move them together to a folder or to **Unfiled**.
- Remember each user's flow list filters per tenant. Save named views for frequently used combinations and confirm before overwriting one.
- Browse credentials grouped by type or as a flat list, and filter by name, type, or encryption key status.
- Find potentially unused workflows with execution activity filters that stay accurate after run history is pruned.
- Show configuration checks in System overview for worker connectivity and missing or mismatched credential keys.
- Add a MariaDB node and a Select Rows query builder for PostgreSQL, MySQL, and MariaDB, with schema and table browsing, column selection, filters, sorting, and pagination.
- Run one SQL statement directly in a new database node and choose whether it runs once or for each incoming item.
- Compare two datasets by explicit key pairs and route equal, changed, and unmatched rows to separate ports.
- Configure up to sixteen inputs on Merge and forward a selected branch.
- Reference an item's actual upstream source with `$('node-id').linked()` after filtering, sorting, splitting, or merging.
- Select the first or last item of the current input or a completed node's output in expressions.
- Let downstream steps continue after an empty result by opting in to one empty item on a node's main output.
- Follow linked-item references through Compare Datasets to the original records from either input.
- Run sub-flows in resumable serial batches with a completion summary and optional child results.
- Remove duplicates across runs using tenant-scoped workflow state with expiry, without an external database credential.
- Follow bounded next-page links in HTTP Request and collect JSON items in page order.
- Stream HTTP file requests and responses using binary references, and convert UTF-8 files to and from text.
- Extract text, markup, and attributes with CSS selectors and convert HTML to Markdown with resolved links.
- Convert between JSON, YAML, XML, HTML, and CSS with **Format Parser** and **Write Document**. Format Parser emits the parsed value directly; map fields when the target needs a different structure.
- Publish workflows as MCP tools with endpoint-specific tokens, input contracts, and bounded results.
- Fetch and decode IMAP messages, move them by UID, and save reply drafts without sending mail.
- Select or change MQTT 3.1, 3.1.1, or 5.0 on the credential used by MQTT Publish, MQTT Trigger, and connection tests. Credentials without a version keep using 3.1.1.
- Pause workflows for a named reviewer and route approved, rejected, and expired requests separately.
- Chunk and embed documents with source metadata, replace stale chunks atomically, and retrieve ranked excerpts.
- Inspect published workflows, dependencies, models, and health in the Admin UI and over MCP, and export the fleet as a portable bundle.

### Changed

- Browse Library by package, expand exact release history, and resume work from a dedicated Drafts view.
- Open Debug and Trace from below the flow canvas, next to the tools they control.
- Identify Run input with a JSON icon so it is easier to distinguish from Flow settings.
- Use icon-only Flow assistant and Version history buttons to save space in the editor toolbar.
- Map upstream data beside the node editor. **Load input** stops before the open node; **Test this node** reuses retained input and runs only the open node.
- Edit fixed values in **Plain** mode or use **Expression** mode for syntax highlighting, nested field and function completion, and input-sample previews.
- Renamed Rustmation to Wormation. The binaries, container images, configuration prefix (`WORMATION_`), and gRPC namespace (`wormation.v1`) use the new name. See [Upgrade from Rustmation](docs/modules/setup/pages/deployment.adoc#upgrade-from-rustmation) for existing installations.
- Updated the Wormation logo and icons in the Admin UI and documentation.
- Rename the **Set** node to **Edit Fields** in the editor. Existing flows keep working.
- Credential tests show a green checkmark on success and a red error panel with details on failure.
- Parse XML now returns nested JSON values by default. Select **DOM tree** in workflows that depend on the previous output shape.
- Folders in the Flows list start collapsed, and the browser remembers which folders you leave open.

### Fixed

- Select a recorded execution for debugging while another run is active. The execution overview only offers replay for standalone flows.
- Insert both parentheses when completing a function in the expression editor and place the cursor where arguments go.
- Report whether the flow assistant produced a usable proposal, and show the canvas after applying it.
- Show the SQL and write fields for the selected operation in the database node editor.
- Flag credentials saved under a different encryption key and let admins re-enter their secrets without changing flow references.

## [0.5.0] - 2026-12-10

### Added

- View registered workers, their versions, and last heartbeats in Admin settings, with a warning for mixed online builds.
- Let opted-in flows run two independent nodes at a time on workers with spare parallel node slots.
- Browse or query executions across the active tenant with filters, recent run statistics, and the trigger node from each run's snapshot.
- Run up to a node or execute just that step from its canvas context menu.
- Read RSS, Atom, and JSON Feed entries as individual items from inside an existing flow with **RSS Feed Read**.
- Add a sticky note directly from the flow canvas context menu.
- Parse JSON, YAML, XML, HTML, and CSS text into structured data with five built-in Data nodes.
- Watch **Log** nodes in the flow editor's **Debug** panel and jump from each entry to its output.
- Show or hide sample values in **Input fields** to choose the right field when mapping a node parameter.

### Changed

- Show input fields beside the node editor so you can drag them into parameters while scrolling the form independently.
- Hide node coordinate changes in the flow publish review.
- Show execution errors above the flow canvas, highlight failed nodes, and jump straight to the node's error details.
- Group the documentation sidebar into collapsible sections.

### Fixed

- Let HTTP and OAuth credential tests target a protected endpoint and report its HTTP status on failure.
- Keep authorization-code tokens usable until expiry when the provider issues no refresh token.
- Accept a bare Ollama server URL by using its `/v1` API, and show immutable credential fields as read-only when editing.
- Connect to SFTP servers that use RSA host keys with SHA-2 signatures.
- Fetch the latest RSS or Atom entry when testing an RSS Feed trigger without sample input.
- Keep the starter node at normal size when opening a new flow by capping fit-to-view at 100% zoom.

### Removed

- **Breaking:** Remove the experimental third-party workflow importer from the Admin UI, CLI, gRPC API, and MCP. Existing flows are unaffected; callers of the removed import commands or methods must update their integrations.

## [0.4.0] - 2026-12-10

### Added

- Upload, resize, or reset the instance logo in Platform appearance. It appears in the header, on sign-in, and on invitation pages across all tenants.
- Disable individual workflow steps and pass their input through to downstream steps.
- Pan across the flow canvas and resize the editor's side and run-data panels.
- Verify and trust an SFTP server's SSH host key during a credential connection test.

### Fixed

- Load the bundled JavaScript Code node when its Rust WASI standard library imports `exit-with-code`.
- Wait for the API to become ready before starting the worker and UI with `just dev`.

## [0.3.0] - 2026-12-10

### Added

- List or create installation tenants and switch between your memberships from Admin settings.
- View deployment environment variables in Admin settings, with configured values from the serving replica and secrets masked.

### Changed

- Store tenant workflow data and execution details in PostgreSQL schemas named after each tenant's slug.
  Existing installations should back up PostgreSQL and stop API and worker replicas before upgrading.

## [0.2.0] - 2026-12-10

### Added

- Insert a node into an existing connection or remove the connection directly from the flow canvas.
- Choose light and dark color schemes in the Admin UI. Installation administrators can set defaults for both modes.
- Open Admin settings from the account menu to manage tenant and installation settings in a dedicated sidebar.

### Changed

- Manage environment variables and Git sync in Admin settings. Editors can still look up variables and import or export flow bundles in Environments.

## [0.1.0] - 2026-12-10

Initial release.

### Added

- Self-hosted workflow automation with a visual editor and Rust workers backed by a durable PostgreSQL queue. Run workflows manually, on a schedule, through webhooks, or from MQTT, Kafka, IMAP, RSS, and file events.
- Debug workflows with live run status, paged node inputs and outputs, partial runs, single-step execution, and pinned test data. Reuse workflows as subflows and configure retries, timeouts, and error flows.
- Publish workflow versions independently of drafts, review version diffs, and restore earlier versions as drafts. Move workflows between environments with bundles or sync them through Git.
- Connect HTTP APIs, databases, storage, email, messaging, and other services with built-in nodes and encrypted credentials. Extend the node catalog with sandboxed WebAssembly plugins or run JavaScript in the sandboxed Code node.
- Use the flow assistant to propose draft edits and add AI nodes for chat, extraction, classification, embeddings, vector search, and tool-using agents. AI providers include Anthropic, OpenAI-compatible endpoints, Ollama, Opper AI, and OpenRouter.
- Discover, build, run, and inspect workflows from MCP clients using scoped API tokens or OAuth authorization.
- Manage tenant access with roles, invitations, audit logs, and local or OpenID Connect sign-in.
- Deploy with Docker Compose or Helm, scale API replicas and workers independently, and monitor the installation with Prometheus metrics and OpenTelemetry traces.

[Unreleased]: https://github.com/wormation/wormation/compare/v0.88.1...main
[0.88.1]: https://github.com/wormation/wormation/compare/v0.88.0...v0.88.1
[0.88.0]: https://github.com/wormation/wormation/compare/v0.87.0...v0.88.0
[0.87.0]: https://github.com/wormation/wormation/compare/v0.86.0...v0.87.0
[0.86.0]: https://github.com/wormation/wormation/compare/v0.85.0...v0.86.0
[0.85.0]: https://github.com/wormation/wormation/compare/v0.84.1...v0.85.0
[0.84.1]: https://github.com/wormation/wormation/compare/v0.84.0...v0.84.1
[0.84.0]: https://github.com/wormation/wormation/compare/v0.83.0...v0.84.0
[0.83.0]: https://github.com/wormation/wormation/compare/v0.82.0...v0.83.0
[0.82.0]: https://github.com/wormation/wormation/compare/v0.81.0...v0.82.0
[0.81.0]: https://github.com/wormation/wormation/compare/v0.80.0...v0.81.0
[0.80.0]: https://github.com/wormation/wormation/compare/v0.79.0...v0.80.0
[0.79.0]: https://github.com/wormation/wormation/compare/v0.78.0...v0.79.0
[0.78.0]: https://github.com/wormation/wormation/compare/v0.77.0...v0.78.0
[0.77.0]: https://github.com/wormation/wormation/compare/v0.76.0...v0.77.0
[0.76.0]: https://github.com/wormation/wormation/compare/v0.75.0...v0.76.0
[0.75.0]: https://github.com/wormation/wormation/compare/v0.74.0...v0.75.0
[0.74.0]: https://github.com/wormation/wormation/compare/v0.73.1...v0.74.0
[0.73.1]: https://github.com/wormation/wormation/compare/v0.73.0...v0.73.1
[0.73.0]: https://github.com/wormation/wormation/compare/v0.72.1...v0.73.0
[0.72.1]: https://github.com/wormation/wormation/compare/v0.72.0...v0.72.1
[0.72.0]: https://github.com/wormation/wormation/compare/v0.71.0...v0.72.0
[0.71.0]: https://github.com/wormation/wormation/compare/v0.70.0...v0.71.0
[0.70.0]: https://github.com/wormation/wormation/compare/v0.69.0...v0.70.0
[0.69.0]: https://github.com/wormation/wormation/compare/v0.68.0...v0.69.0
[0.68.0]: https://github.com/wormation/wormation/compare/v0.67.1...v0.68.0
[0.67.1]: https://github.com/wormation/wormation/compare/v0.67.0...v0.67.1
[0.67.0]: https://github.com/wormation/wormation/compare/v0.66.0...v0.67.0
[0.66.0]: https://github.com/wormation/wormation/compare/v0.65.0...v0.66.0
[0.65.0]: https://github.com/wormation/wormation/compare/v0.64.1...v0.65.0
[0.64.1]: https://github.com/wormation/wormation/compare/v0.64.0...v0.64.1
[0.64.0]: https://github.com/wormation/wormation/compare/v0.63.0...v0.64.0
[0.63.0]: https://github.com/wormation/wormation/compare/v0.62.0...v0.63.0
[0.62.0]: https://github.com/wormation/wormation/compare/v0.61.0...v0.62.0
[0.61.0]: https://github.com/wormation/wormation/compare/v0.60.0...v0.61.0
[0.60.0]: https://github.com/wormation/wormation/compare/v0.59.0...v0.60.0
[0.59.0]: https://github.com/wormation/wormation/compare/v0.58.0...v0.59.0
[0.58.0]: https://github.com/wormation/wormation/compare/v0.57.0...v0.58.0
[0.57.0]: https://github.com/wormation/wormation/compare/v0.56.0...v0.57.0
[0.56.0]: https://github.com/wormation/wormation/compare/v0.55.0...v0.56.0
[0.55.0]: https://github.com/wormation/wormation/compare/v0.54.0...v0.55.0
[0.54.0]: https://github.com/wormation/wormation/compare/v0.53.0...v0.54.0
[0.53.0]: https://github.com/wormation/wormation/compare/v0.52.0...v0.53.0
[0.52.0]: https://github.com/wormation/wormation/compare/v0.51.0...v0.52.0
[0.51.0]: https://github.com/wormation/wormation/compare/v0.50.0...v0.51.0
[0.50.0]: https://github.com/wormation/wormation/compare/v0.49.0...v0.50.0
[0.49.0]: https://github.com/wormation/wormation/compare/v0.48.0...v0.49.0
[0.48.0]: https://github.com/wormation/wormation/compare/v0.47.0...v0.48.0
[0.47.0]: https://github.com/wormation/wormation/compare/v0.46.0...v0.47.0
[0.46.0]: https://github.com/wormation/wormation/compare/v0.45.0...v0.46.0
[0.45.0]: https://github.com/wormation/wormation/compare/v0.44.0...v0.45.0
[0.44.0]: https://github.com/wormation/wormation/compare/v0.43.0...v0.44.0
[0.43.0]: https://github.com/wormation/wormation/compare/v0.42.0...v0.43.0
[0.42.0]: https://github.com/wormation/wormation/compare/v0.41.0...v0.42.0
[0.41.0]: https://github.com/wormation/wormation/compare/v0.40.0...v0.41.0
[0.40.0]: https://github.com/wormation/wormation/compare/v0.39.0...v0.40.0
[0.39.0]: https://github.com/wormation/wormation/compare/v0.38.0...v0.39.0
[0.38.0]: https://github.com/wormation/wormation/compare/v0.37.0...v0.38.0
[0.37.0]: https://github.com/wormation/wormation/compare/v0.36.0...v0.37.0
[0.36.0]: https://github.com/wormation/wormation/compare/v0.35.0...v0.36.0
[0.35.0]: https://github.com/wormation/wormation/compare/v0.34.0...v0.35.0
[0.34.0]: https://github.com/wormation/wormation/compare/v0.33.0...v0.34.0
[0.33.0]: https://github.com/wormation/wormation/compare/v0.32.0...v0.33.0
[0.32.0]: https://github.com/wormation/wormation/compare/v0.31.0...v0.32.0
[0.31.0]: https://github.com/wormation/wormation/compare/v0.30.0...v0.31.0
[0.30.0]: https://github.com/wormation/wormation/compare/v0.29.0...v0.30.0
[0.29.0]: https://github.com/wormation/wormation/compare/v0.28.0...v0.29.0
[0.28.0]: https://github.com/wormation/wormation/compare/v0.27.0...v0.28.0
[0.27.0]: https://github.com/wormation/wormation/compare/v0.26.0...v0.27.0
[0.26.0]: https://github.com/wormation/wormation/compare/v0.25.0...v0.26.0
[0.25.0]: https://github.com/wormation/wormation/compare/v0.24.1...v0.25.0
[0.24.1]: https://github.com/wormation/wormation/compare/v0.24.0...v0.24.1
[0.24.0]: https://github.com/wormation/wormation/compare/v0.23.0...v0.24.0
[0.23.0]: https://github.com/wormation/wormation/compare/v0.22.0...v0.23.0
[0.22.0]: https://github.com/wormation/wormation/compare/v0.21.0...v0.22.0
[0.21.0]: https://github.com/wormation/wormation/compare/v0.20.0...v0.21.0
[0.20.0]: https://github.com/wormation/wormation/compare/v0.19.0...v0.20.0
[0.19.0]: https://github.com/wormation/wormation/compare/v0.18.0...v0.19.0
[0.18.0]: https://github.com/wormation/wormation/compare/v0.17.2...v0.18.0
[0.17.2]: https://github.com/wormation/wormation/compare/v0.17.1...v0.17.2
[0.17.1]: https://github.com/wormation/wormation/compare/v0.17.0...v0.17.1
[0.17.0]: https://github.com/wormation/wormation/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/wormation/wormation/compare/v0.15.0...v0.16.0
[0.15.0]: https://github.com/wormation/wormation/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/wormation/wormation/compare/v0.13.1...v0.14.0
[0.13.1]: https://github.com/wormation/wormation/compare/v0.13.0...v0.13.1
[0.13.0]: https://github.com/wormation/wormation/compare/v0.12.1...v0.13.0
[0.12.1]: https://github.com/wormation/wormation/compare/v0.12.0...v0.12.1
[0.12.0]: https://github.com/wormation/wormation/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/wormation/wormation/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/wormation/wormation/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/wormation/wormation/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/wormation/wormation/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/wormation/wormation/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/wormation/wormation/releases/tag/v0.6.0
[0.5.0]: https://github.com/wormation/wormation/releases/tag/v0.5.0-clean
[0.4.0]: https://github.com/wormation/wormation/releases/tag/v0.4.0-clean
[0.3.0]: https://github.com/wormation/wormation/releases/tag/v0.3.0-clean
[0.2.0]: https://github.com/wormation/wormation/releases/tag/v0.2.0-clean
[0.1.0]: https://github.com/wormation/wormation/tree/v0.1.0
