import type { GuideArticle } from '../topics'

export default {
  intro: 'Build workflows by connecting nodes on the canvas. Test the current draft, inspect its data, and publish a version when it is ready for production.',
  sections: [
    {
      title: 'Configure a plugin node',
      steps: [
        'Open the node. If it uses a connection, choose a saved credential at the top. Anonymous is available for optional connections. Administrators can use + to create a credential or the pencil to edit it.',
        'Choose a resource and operation when offered. Fill in the fields marked * and read the help below each control. Changing the operation can hide fields without clearing their values.',
        'In a searchable list, type words in any order. Use the arrow keys and Enter to choose, or Escape to cancel. Search runs locally. If you change Resource, choose a new Operation when the old one no longer applies. Replace any unavailable saved selection before testing.',
        'For query parameters, add a row for each name and value. Keep repeated names in the order the service expects. Use Test this node to check the active fields. Testing can perform external actions.',
      ],
      paragraphs: ['If the selected credential is unavailable, choose a replacement or ask an administrator to review the plugin version’s access. Expanding node details keeps the same fields and connection.'],
    },
    {
      title: 'Share a draft',
      paragraphs: [
        'Viewing lists other people with the saved flow open. A clean canvas follows new drafts. If your edits conflict, Compare shows which nodes, connections and settings differ without displaying values. Copy local draft includes configuration and pinned data. Keep editing preserves your work; Reload latest discards it after confirmation.',
        'Autosave draft is off by default. Turn it on in More flow actions (…) for this browser to share changes after three idle seconds, at most once every 30 seconds. Close open editing panels first. Each autosave uses a history entry. Save draft bypasses the delay. Publishing and activation remain manual.',
      ],
    },
    {
      title: 'Review plugin upgrades',
      paragraphs: [
        'The toolbar shows Review plugin upgrades when a newer stable release is enabled for at least one node. The count includes each eligible node once. To switch to another enabled version manually, open the node settings.',
        'Select an installed release and the nodes to change. Check digest prefixes and origins. Review selection shows changed fields and disconnected ports. Edit the temporary JSON or ask the Flow Assistant for field mappings. Accept a mapping only if the fields mean the same thing.',
        'Deselect blocked nodes or correct them, then review again. Apply to draft makes one undoable edit. Test downstream expressions before publishing. Keep the old installation and grants for rollback.',
      ],
    },
    {
      title: 'See where node data comes from',
      id: 'node-data',
      paragraphs: [
        'Open a node to see its input and output. The label names the source, such as Execution · 14:03 · Webhook, Test · just now or Pinned. If you have not run anything yet, the editor shows data from a recent execution when there is one. Opening a node never runs it.',
        'Data stays available while you move between nodes. After you test a node, the next node uses its new output. Outdated means that a step, connection or pin before the node has changed. Choose Refresh input to run the upstream steps again. They can have side effects.',
        'If Test this node is unavailable, the reason appears below it.',
      ],
    },
    {
      title: 'Test with pinned data',
      steps: [
        'In Output choose Pin output. It keeps the items of every output port, even on a filtered page. The button then reads Pinned. Choose it again to unpin the node. More pin actions (…) can pin just one port. The other ports then return no items. In Input use Pin source output to capture the named upstream port.',
        'Choose Pinned on a canvas node to see its items in Output. To paste a JSON array of objects, open More pin actions (…) → Edit pinned data. You can switch ports before you save. Keep the total under 1 MiB per node. Saving the flow stores these items for manual use only.',
        'The pinned count beside Execute lists every pinned node. Open or unpin each one there, or choose Unpin all. Undo in the message restores a pin.',
        'Open a node after a pinned one. Its pinned input appears immediately without a run. For other inputs choose Load input: required branches still run and can have side effects. An enabled pin replaces all outputs. Omitted ports and empty arrays supply no items.',
        'Map fields and choose Test this node to execute only the open node. If an expression needs an earlier node hidden by a pin, unpin or change the sample. Production runs ignore pins.',
      ],
    },
    {
      title: 'Set the time zone once',
      steps: [
        'Open Flow settings → General → Time zone. New flows use the tenant default. Older flows keep UTC until you choose Use tenant default or a specific zone. Choose Save settings.',
        'For Schedule and Date & Time, leave Use flow default selected or choose a separate zone for that node. In expressions, omit the zone to inherit it. Choosing UTC explicitly keeps UTC even if the default changes.',
        'Check the preview. At 22:30 UTC on 1 July, {{ $now.toDateString() }} gives 2 July in Europe/Berlin. {{ $now.toDateString("UTC") }} gives 1 July.',
        'Select Publish to review the effective time zone and the next scheduled run. After an administrator changes the tenant default, you can publish the new zone without editing the graph. Queued and paused runs keep their original zone.',
        'Open a past execution and choose More flow actions (…) → View retention and time zone to check the time zone recorded for that run.',
      ],
    },
    {
      title: 'Schedule a flow in local time',
      steps: [
        'Add Schedule. Under Guided, choose Weekly, select Weekdays and set At to 09:00. Search Time zone for Berlin and choose Europe/Berlin. Check the sentence before saving.',
        'Minute intervals start on the hour. Monthly schedules skip months without the chosen day. After downtime, Catch up once queues a single missed run; Skip waits for the next one.',
        'Use scheduledLocal for the planned time with its UTC offset. Compare scheduledAt and triggeredAt to see how late the run started. Execute with empty input creates a tick for the current time.',
        'Use Advanced (cron) for custom patterns or seconds. If Guided cannot reproduce a schedule exactly, choose Replace with preset only when you want to start over.',
      ],
      paragraphs: ['Date & Time and Google Calendar use the same search. Type new york and press Enter to select America/New_York. Escape keeps the current value. For Calendar create and update, you can clear the optional zone or use an expression.'],
    },
    {
      title: 'Run commands and transfer files with SSH',
      steps: [
        'In Plain mode, select a saved credential and choose Browse… beside Working Directory or Target Directory. The worker uses SFTP through the selected jump host and checks both host keys. Use this directory confirms the selection. If browsing fails, enter the path manually or use Expression mode.',
        'Add SSH. Select or create SSH (Password) or SSH (Private Key). Enter the host, port (default 22), username and password or complete private key with optional passphrase. Test the credential and verify the host fingerprint with the administrator before approving it. Anyone who can use this credential can run remote commands as that account.',
        'For a private target, select a separate SSH credential under Jump host. The jump host must allow forwarding to the target host and port. Test connection in the credential dialog connects directly, so enter the independently verified target fingerprint manually if only the jump host can reach it. Run the node to test the complete route. Choose Direct connection to remove the jump host.',
        'Choose Execute Command for a literal command and optional POSIX working directory. Each input runs it once. Check exitCode, stdout and stderr. A nonzero exit code is returned as data. After a timeout, check the remote result before running again.',
        'Choose Download File for a full remote path. File Property defaults to binary. To upload, select Upload File, set Input Binary Field to that property and enter a Target Directory. File Name overrides the original name and is required on upload if the file has no name.',
      ],
      paragraphs: [
        'Use Browse… for SSH downloads or SFTP Remote path. Filter filenames, select a file and confirm its full path. For SFTP uploads you can enter a new filename. Choosing an existing destination may overwrite it when you run the flow. Selecting a delete path does not delete anything until execution.',
        'For operator-approved operations with an SFTP credential, use SSH Command instead.',
      ],
    },
    {
      title: 'Exchange files over FTP or FTPS',
      id: 'ftp',
      steps: [
        'Use SFTP if the server offers it. Otherwise create an FTP / FTPS credential, keep Explicit TLS and select Test connection. Choose None only if the server has no encryption.',
        'Add FTP / FTPS and select the credential. Choose an operation, then Browse… beside Remote path, or enter a path or expression.',
        'To fetch new files, use List folder on a schedule, then Remove Duplicates with Scope set to Across runs, Expiry 0 and {{ $json.path }} as the key, then a second FTP / FTPS node with Download and {{ $json.path }}.',
        'Upload writes to a temporary name and then renames it, so others never see a partial file. If the server forbids renaming, turn on Upload directly.',
        'If an error says that a file may already have been renamed or deleted, check the server before you run the flow again.',
      ],
      paragraphs: ['List folder returns name, path, type, size and modifiedAt. The last two are empty if the server does not report them reliably. A folder may have up to 10,000 entries.'],
    },
    {
      title: 'Call a SOAP service',
      id: 'soap',
      steps: [
        'Add SOAP Request. Copy the endpoint URL and the soapAction of the operation from the service’s WSDL, and choose the SOAP version.',
        'In Body, enter only the content of soap:Body, such as <o:GetOrder xmlns:o="urn:orders"><o:id>{{ escapeHtml($json.id) }}</o:id></o:GetOrder>. Wrap every inserted value in escapeHtml().',
        'If the service expects a username and password in the message, create an HTTP Basic credential with the service’s origin and select it as WS-Security credential. For an HTTP sign-in, use Credential.',
        'Read the response by name, such as {{ $json["o:Order"]["o:status"] }}. Turn on Raw data (full response) if you also need the status or headers.',
      ],
      paragraphs: ['A SOAP fault fails the item with its code and reason, even if the server answers with HTTP status 200.'],
    },
    {
      title: 'Find people and groups in LDAP or Active Directory',
      id: 'ldap',
      steps: [
        'Create an LDAP credential with an account that can only read. Keep LDAPS, enter the Base DN, such as dc=example,dc=com, and select Test connection.',
        'Add LDAP Search, select the credential and enter a Filter with a name for each value, such as (&(objectClass=person)(mail=:mail)). For Active Directory, use (&(objectCategory=person)(objectClass=user)(mail=:mail)).',
        'Under Filter values, set mail to {{ $json.email }}. The value matches literally, so a * in your data does not match everyone.',
        'List the Attributes you need, such as cn, mail, manager. Read the first value with {{ $json.attributes.mail[0] }}.',
        'To find the manager, add a second LDAP Search with {{ $json.attributes.manager[0] }} as Base DN and Only the base entry as Scope.',
      ],
      paragraphs: [
        'main returns one item per entry. summary returns one item per search with returned, truncated and skippedReferrals. If truncated is true, more entries exist than the limit allows.',
        'Attributes the account cannot read are missing, just like attributes without a value. Password attributes are never returned.',
      ],
    },
    {
      title: 'Explore a GraphQL API',
      paragraphs: [
        'Enter the endpoint and optionally select an HTTP credential. Load schema enables Ctrl+Space suggestions. Open playground also loads the schema. Browse Query or Mutation, follow a return type and click + beside a field to insert it. Replace argument placeholders with values or declare variables in the document.',
        'Enter Variables as a JSON object. Select an operation if the document has several. Raw JSON payload is the entire POST body, including query, variables and operationName. Use it for custom templates. If introspection is disabled you can still write and run a document.',
        'Run sends a real request and records an isolated draft run. Confirm mutations carefully: Cancel cannot reverse changes on the API. For expressions, choose Resolve with first input from a selected run or copy the request and supply concrete values. Apply to node keeps your original expressions; Cancel discards playground edits.',
      ],
    },
    { title: 'Match on multiple fields in Merge', paragraphs: ['Choose Combine by matching field and enter a field path for each input. Select Add field to enter another set of paths. For example, match customer_id first and order_id second to keep orders from different customers separate. All fields must match. Use the × beside an extra condition to remove it.'] },
    { title: 'Connect a plugin node', paragraphs: ['Use + beside the credential picker to create a credential for this package version. Verify the destination, test the connection if available, then save. A selection can be reused by other nodes bound to the same type. If access was revoked, restore the approval or clear an optional selection before running again.'] },
    {
      title: 'Find more flow actions',
      id: 'more-actions',
      paragraphs: [
        'Choose More flow actions (…) at the end of the toolbar for Run input, Search canvas, Version history, Flow settings, Export JSON and Autosave draft. The Quick menu offers the same actions. Autosave on appears below the toolbar while autosave is active.',
        'Export JSON downloads what is on the canvas, including unsaved changes. It does not save or publish. Import the file with Import JSON in Flows to create an inactive draft. The file includes pinned data and references to credentials, but no credential secrets or captured trigger samples. Remove sensitive pinned data before you share it.',
      ],
    },
    {
      title: 'Change flow settings',
      id: 'settings',
      paragraphs: [
        'Choose More flow actions (…) → Flow settings to find General, Runs and History. A dot marks each section you have changed. Save settings, or Ctrl/⌘+S, saves every section and the draft in one step, including unsaved canvas changes. It never publishes. Cancel discards your changes to the settings.',
        'In Runs, set Run timeout as a number and a unit, up to 24 hours. It starts when a worker first picks up the run and includes waiting time. Max concurrent runs holds extra runs in the queue. Run nodes in parallel lets up to two independent nodes overlap when the worker has capacity. Leave a limit empty to turn it off.',
        'In History, Keep node data for decides which triggered runs keep the input and output of their nodes. Status and item counts always remain.',
        'If the draft cannot be saved, the dialog says why and names what was already saved. Choose Keep in draft to close it and keep the settings as unsaved canvas changes, for example to compare them with a newer draft.',
      ],
    },
    { title: 'Choose how much history to keep', paragraphs: ['Open Flow settings → History → Edit limits. Set days and runs for each outcome, or keep the tenant default. Choose Review changes, then Save limits. Limits save separately from the other settings and the graph. Changes apply to existing history on cleanup. A tenant using combined limits must adopt split limits first.', 'Version history keeps the newest saved revisions plus the current publication. A run can still show an expired revision number. Refresh history if a version disappears while you are comparing it.'] },
    { title: 'Review a node behavior upgrade', paragraphs: ['After your operator enables versioned nodes, the node panel shows the selected behavior. New nodes use the current version. Older nodes stay on their original behavior, even when copied or restored.', 'For a deprecated version, choose Preview upgrade and review the configuration change. Upgrade the draft and test it before publishing. Use Undo to revert. Upgrading Log to v3 removes Include item contents and stops sending item payloads to worker debug logs.', 'For a plugin node with a credential binding, choose Switch draft to for another enabled version. Ask an administrator to approve reuse of the selected credential first. The switch preserves connections and settings; test before publishing.'] },
    { title: 'Style and resize sticky notes', paragraphs: ['Select a note to choose Note, Info, Tip, Warning, Danger or Todo. The icon and default color follow the type. Choose a swatch to override the background. Edit opens the details panel for a custom hex color, font size and title visibility.', 'Drag an edge or corner, or enter Width and Height in pixels. Reset size restores a width of 200 and fits the content vertically. Select a fixed-size note to scroll its contents.', 'Switch between Rich text and Markdown to format headings, links, lists and checklists. Tick tasks in Rich text. Notes store up to 32 KiB of Markdown. Images do not load. Save the draft to keep your changes.'] },
    {
      title: 'Change the flow icon',
      steps: [
        'In the editor for a standalone flow, open Flow settings and choose Change icon.',
        'Choose an icon or emoji, or select Default flow icon to reset it.',
        'Choose Save settings. The new icon appears in the editor header and the Flows directory without publishing a version.',
      ],
    },
    {
      title: 'Add a connected node',
      paragraphs: [
        'Drag an output connector or its plus button to an empty spot on the canvas. Search for a node and select it to place it there and connect it to that output. Press Escape to cancel. You can also click the plus button to add a node beside the current one.',
        'Use the node overview to compare what each built-in node can do. It follows the same categories as the palette.',
      ],
      // Use the next docs until the node overview is part of a stable docs release.
      links: [{
        label: 'Browse all nodes',
        href: 'https://docs.wormation.com/wormation/next/node-overview.html',
      }],
    },
    {
      title: 'Edit a credential from a node',
      paragraphs: [
        'In the node settings, select a credential and click the pencil beside it. Administrators can test and save changes without leaving the flow. Saving updates the shared credential for every flow that uses it. To use different settings for this node only, click the plus button to create a credential instead.',
      ],
    },
    {
      title: 'Use the Flow assistant',
      steps: [
        'Select the Flow assistant sparkles button next to Help in the app header. If it is missing, ask a tenant administrator to enable the assistant in Admin settings → Flow assistant.',
        'Ask for a draft change, an execution explanation, or help with an expression. Review any proposed changes before applying them to the draft, then save the flow when ready.',
      ],
    },
    {
      title: 'Fix configuration warnings',
      id: 'configuration-warnings',
      steps: [
        'Hover over a warning triangle or double-click the node to read the issue in Parameters. Fix the setting and the editor checks it again automatically.',
        'For a missing credential, choose a compatible credential or use the plus button to create one. Save the repaired draft before publishing. These checks do not test provider access.',
      ],
    },
    {
      title: 'Route items with AI Yes/No or AI Decide',
      id: 'decision-models',
      steps: [
        'Use AI Yes/No for one question and AI Decide for up to 32 questions in one request per item. AI Classify uses a chat model for a category; AI Extract returns fields from a schema.',
        'Choose an OpenAI-compatible, Opper AI or OpenRouter credential. For TypeSafe use https://api.typesafe.ai/v1. Find models or enter an exact decision model ID. Input defaults to the whole item.',
        'Name each question. Add 2–50 options for Choice or 2–10 levels from low to high for Score. Route by a Yes/No or Choice question. Use Switch on a score or its most probable level when available.',
        'Read $json.decision.answer for AI Yes/No or $json.decision.team.answer for a question named team. The output field replaces any previous value. Yes starts at 0.5. With uncertain enabled at 0.8, Yes needs 0.8 or more and No needs 0.2 or less.',
        'For Choice the minimum applies to the selected option’s probability. Low or missing probabilities and declined answers use uncertain. Without that output, a declined routed answer fails the item. An unrouted refusal has a null answer.',
        'Probabilities are estimates. Input text can influence answers, so check important actions with a rule or approval. Retries repeat all items. The input price applies across models unless OpenRouter reports the cost.',
      ],
    },
    {
      title: 'Use Gemini, DeepSeek, or Mistral directly',
      id: 'direct-ai-providers',
      steps: [
        'Create an OpenAI-compatible API credential with your provider key. Set the base URL to https://generativelanguage.googleapis.com/v1beta/openai/ for Gemini, https://api.deepseek.com for DeepSeek, or https://api.mistral.ai/v1 for Mistral.',
        'Select the credential on the AI node and use Find models or enter an exact model ID. Check that the model supports structured results for AI Extract or function calling for AI Agent tools.',
        'Search by provider, region or part of the model ID. Opper applies the project key’s access rules and lists deployed dynamic routes first for chat. Use Find models again after access changes.',
        'With DeepSeek, Wormation requests a JSON object and validates it against your schema. It uses non-thinking mode when calling a model with tools.',
      ],
    },
    {
      title: 'Run one event at a time for each customer or record',
      id: 'keyed-run-admission',
      steps: [
        'In Flow settings → Runs, find Run in order by. Enter a dotted path such as body.customer_id for incoming JSON that contains a customer ID in the webhook body. Choose Save settings and publish the flow.',
        'Runs with the same key wait for the preceding run to finish, including when that run is waiting or retrying. Runs for other keys can proceed within your concurrency limits.',
        'The selected input must be a non-blank string or number of at most 256 bytes. Missing or invalid keys create a failed execution. Editor runs bypass this setting.',
      ],
    },
    {
      title: 'Run an editor action from the keyboard',
      paragraphs: [
        'Press Ctrl+K (⌘+K on macOS) to open the Quick menu. Flow editor actions can open the node picker, align nodes, save the current draft, or execute or test it when the equivalent editor control is available.',
        'Choose Search canvas in the Quick menu or press Ctrl+Shift+F (⌘+Shift+F on macOS) from the canvas. Search canvas finds nodes and commands in the open flow. Typing in the Quick menu searches resources in the active tenant.',
      ],
    },
    {
      title: 'Arrange and edit groups of nodes',
      id: 'canvas-actions',
      paragraphs: [
        'Click once to select a node without opening its details. Double-click a node or select it and press Enter to open the side panel. While the panel is open, click another node once to inspect it.',
        'Press Escape to close the panel and keep the node selected. Press Escape again to clear the selection, or click empty canvas to close the panel and clear the selection together.',
        'Right-click empty canvas or anywhere inside a multi-selection to open Canvas actions. Choose Add sticky note to write a note there. With the canvas focused, Shift+F10 or the Context Menu key opens Canvas actions at the center of the view.',
        'Choose Align nodes in the footer, Canvas actions or Search canvas. Left to right arranges steps in columns; Top to bottom arranges them in rows. Both arrange the whole draft and leave notes in place. You need at least two nodes other than notes.',
        'Drag empty space to pan. Shift+drag selects only nodes fully inside the rectangle. Shift+click adds or removes a node. Click empty space to clear the selection.',
        'Click a node and press Shift+Right Arrow or Shift+Left Arrow to select it and all nodes farther in that direction across every row. Press the opposite shortcut to switch sides from the same node.',
        'Drag a selected node or the selection box to move the group. Hold it near an edge or corner to keep panning. Release to drop the group.',
        'With the canvas focused, press D to disable selected steps, or enable them if all are disabled. Triggers, notes and steps without a bypass stay unchanged. Delete or Backspace removes selected nodes and their connections unless that would remove every trigger.',
        'Use Undo and Redo in the flow toolbar to step through changes. A group edit counts as one step. With the canvas focused, press Ctrl+Z to undo or Ctrl+Shift+Z to redo (⌘+Z or ⌘+Shift+Z on macOS).',
      ],
      figures: [{
        file: 'flow-canvas-actions.png',
        width: 160,
        height: 135,
        alt: 'Canvas actions with Left to right, Top to bottom and Add sticky note.',
        caption: 'Right-click empty space to arrange the flow or add a note at that spot.',
      }],
    },
    {
      title: 'Replace a node',
      id: 'replace-node',
      steps: [
        'Right-click a node or open Node actions (…) and choose Replace node…. Search for a new step or, for a trigger, another trigger. Press Escape to cancel.',
        'The new node starts empty with its default settings. Matching connections stay. Other incoming connections use free inputs, and the primary output can move to the new primary output.',
        'Review any connections, pinned output or pagination settings that would be lost. Undo restores the previous draft. Breakpoints are cleared.',
        'Configure and test the new node. Its ID stays the same, so review expressions that read its output: field names may have changed. Saved keys and memory for that ID stay in place.',
      ],
    },
    {
      title: 'Replace a long connection',
      id: 'link-nodes',
      steps: [
        'Select the connection and choose Convert to link. A Link Out appears after the source and a Link In before the destination. Both belong to the same flow.',
        'Double-click either end. Destinations or Sources lists the other ends. Choose Go to node to move to one of them.',
        'Choose Choose destinations… or Choose sources… to change the other ends. Search by name or ID, tick one or more and choose Apply. Create Link In or Create Link Out adds a new one.',
        'Links are hidden until you select one of their ends. A Link In receives the items of all its Link Outs as one list, in the order of the connections.',
        'If an end shows a warning triangle, connect it to at least one other end. Autosave waits until then.',
      ],
    },
    {
      title: 'Change a node ID',
      id: 'node-id',
      steps: [
        "Double-click a node. Display name changes its label. Node ID is the name that expressions use, as in {{ $('http1').item.id }}.",
        'Choose Change… beside Node ID and enter a new ID. Start with a letter and use letters, digits, _ and -.',
        'Review the fields that will change. Update the fields under Check these yourself by hand. They may use the old ID and stay as they are.',
        'Read the notes under When you publish. Stored data such as Remove Duplicates keys and AI memory stays with the old ID. Choose Change ID. Undo restores the old ID and its references.',
      ],
    },
    {
      title: 'Configure a node',
      id: 'configure',
      steps: [
        'Use the plus after an existing node to insert a connected step, or add a node from the palette and connect the handles yourself.',
        'A plugin with several nodes appears as one row in its category, for example Forgejo. Click the row to show its nodes. Wormation keeps it open in this browser until you close it. Search always lists matching nodes directly.',
        'To hide the Recently used nodes in the palette, click the Recently used heading. It stays collapsed in this browser until you open it again.',
        'Double-click a node on the canvas or select it and press Enter. Use Parameters to set its inputs. Where a field offers an Expression mode, switch to it to use incoming data or values from earlier nodes.',
        'Choose Expand node details beside Close to give the form and input data more room. Choose Restore sidebar or press Escape to return with your edits intact. If a field editor is open, Escape closes that editor first.',
      ],
      figures: [{
        file: 'flow-parameters.png',
        width: 420,
        height: 465,
        alt: 'Limit node with Parameters selected and Maximum items set to 1.',
        caption: 'Parameters contains the settings for the selected node. Limit keeps up to the number of items you enter.',
      }],
    },
    {
      title: 'Create a field from input data',
      id: 'edit-fields',
      steps: [
        'Double-click Edit Fields. If you need sample data, choose Load input. Open Input → Fields.',
        'Drag a field to “Drop an input field here” beside Add field. For example, dragging customer.email creates email with the expression {{ $json.customer.email }}. The auto type keeps the value’s original type for each item.',
        'Rename the field if needed. A second email becomes email_2. Dots in a key become underscores in the suggested name because dots in output names create nested fields.',
        'To edit an existing field instead, drop onto its value. To enter a name and value manually, choose Add field.',
        'In Edit Fields v2, choose Number to convert "1543.0" to the integer 1543. Fractions keep their value. Choose String to preserve leading zeros in text such as "001543".',
        'To change the order, drag the grip beside a field onto another row, or focus the grip and press the up or down arrow key. Edit Fields applies the rows from top to bottom.',
      ],
    },
    {
      title: 'Create a slug from a title',
      id: 'slugs',
      steps: [
        'Use {{ slug($json.title) }} to join lowercase words with hyphens. “Grüße aus Köln” becomes “grüße-aus-köln”.',
        'For “gruesse-aus-koeln”, enter {{ $json.title.slug("de") }}. German also accepts regional tags such as “de-AT” and “de-CH”. Other letters, such as é, stay intact.',
        'In Transform Text v2, choose Slugify and set Language to German. Older nodes keep Unicode. Choose Preview upgrade to v2 and then Upgrade draft to see the language choice.',
        'Include a separate ID if you need unique values. Both Müller and Mueller become mueller in German.',
      ],
    },
    {
      title: 'Create codes, tokens and page offsets',
      id: 'random-values',
      steps: [
        'In a field that offers Expression, enter {{ randomString(6, "digits") }} for a one-time code, {{ randomToken() }} for a link token or {{ uuid("v7") }} for a time-ordered ID.',
        'Every call returns a new value, also in the preview and on a retry. To use a value more than once, write it to a field with Edit Fields and read that field in later steps.',
        'To send about 10% of items down another path, add If and compare {{ randomInt(1, 100) }} using Number → is less than or equal to and 10. For more than two paths, save the number in a field first and compare that field in Switch.',
        'To read pages when you know the total, write {{ range(0, $json.total - 1, 100) }} to a field, add Split Out for one item per offset and request each page in a loop.',
        'Generated values appear in the node output. Check Keep node data for in Flow settings → History before you create tokens or codes.',
      ],
    },
    {
      title: 'Limit how many items reach the next step',
      id: 'limit-items',
      steps: [
        'If one item contains an array, use Split Out to turn its entries into separate items. Add Sort first if you need a particular order, such as lowest score first.',
        'Search for Limit in the node palette or use the plus after the previous node. Set Maximum items to 2 to keep the first two items. Turn on Keep last items to keep the final two in their original order.',
        'Run the flow, select Limit and check Output before connecting a step that sends email or writes records.',
      ],
      paragraphs: [
        'Limit defaults to 10 items. It passes shorter lists through unchanged. Set the maximum to 0 to pass nothing. The cap applies each time Limit runs. It does not reduce how much data earlier steps fetch.',
      ],
    },
    {
      title: 'Write a Code node script',
      id: 'code-node',
      steps: [
        'Choose a Mode. All items runs the script once: items is an array, and you return an array of objects such as return items.map((item, index) => ({ ...item, position: index + 1 }));. Return [] for no results.',
        'Each item runs the script once per item: $json is the current item, $index is its position from 0, and you return one object such as return { ...$json, position: $index + 1 };. items still holds all input.',
        'Choose Examples to start from a script for the mode. It replaces an untouched script. In an edited script it is added as a comment. Reference lists the available names, limits and shortcuts.',
        'Choose Format code to tidy the whole script in either editor, even when you select only part of it. Formatting happens in your browser without running the script. Undo restores the original in one step. If formatting fails, check the indicated syntax or the 64 KiB size limit and try again.',
        'Load input to get field suggestions while you type, for example after items[0]. or item. inside items.map(item => …). Press Ctrl+Space to open suggestions. They use the visible input page and never insert sample values.',
        'Problems are marked beside the line numbers. Point at a marker or press F8 for the message and a fix, such as switching the mode. They never block editing or saving. Changing the mode keeps your script.',
        'Choose AI Assistant to Write, Explain or Fix the script. Clear Share input field names to leave them out. Review the suggestion, then choose Use script. Undo restores your script. The assistant never runs or saves it. If it is unavailable, ask a tenant admin to enable the Flow assistant.',
        'Choose Expand editor for longer scripts. You can change the mode there too. Apply updates mode and script together without running them; Cancel discards both.',
        'Choose Test this node to run the script with the available input. It can make allowed HTTP requests. If the script fails, choose Go to line to jump to the error. Inspect Output before publishing.',
        "For a node with ID validateId, use https://bookmarks.example.test/api/bookmarks/{{ $('validateId').item.id }}/ in the next HTTP Request. Replace the example host with your own. A numeric ID of 1543 gives /bookmarks/1543/.",
        'Code v2 writes safe whole numbers as integers. Keep long identifiers and leading zeros as strings. For older Code and Edit Fields nodes choose Preview upgrade to v2, then Upgrade draft. Test URLs that previously included .0 before publishing.',
      ],
    },
    {
      title: 'Edit a large node configuration',
      steps: [
        'Choose Expand editor below JavaScript in Code or under Edit as JSON. The editor starts with your current text. For JSON, correct any errors and enter a JSON object.',
        'For Map Fields, choose Edit field mapping. Search and scroll each pane independently, then select a source followed by a target. On a small screen, scroll down to reach the next pane. Undo removes the last rule change. Collapse Preview results to see more rules.',
        'Apply returns your changes to the draft without running the node. Save the draft separately. Cancel, Close editor or Escape discards only changes made in the expanded editor.',
      ],
    },
    {
      title: 'Render Markdown as HTML',
      steps: [
        'Connect HTML to Markdown directly to Markdown to HTML, or choose Markdown to HTML under Data. Leave {{ $json.markdown }} for the default field, enter {{ $json.body }} for another string, or type Markdown directly.',
        'Run the node and inspect html for a fragment without styles or a document wrapper. Tables and strikethrough are supported. The conversion does not restore original HTML exactly.',
        'Raw HTML is escaped. Links and images accept relative paths, fragments and HTTP(S) without credentials. Blocked destinations keep their labels. Each input and fragment can contain up to 1 MiB.',
      ],
    },
    {
      title: 'Send an HTML email with attachments',
      id: 'send-email',
      steps: [
        'In Send Email v2, choose HTML or HTML and plain text under Format. Write the HTML message. After Markdown to HTML, choose Expression and enter {{ $json.html }}. For an older node, choose Preview upgrade to v2, then Upgrade draft.',
        'To insert a value as text, choose Expression above the HTML message and use {{ escapeHtml($json.name) }}. Without escapeHtml, markup in the value becomes part of the email.',
        'Separate addresses in To, Cc and Bcc with commas. Only you see the Bcc addresses. If the server rejects one address, nobody receives that message.',
        'Set Attachments to {{ $json.attachments }} to forward files from IMAP Email. To answer that email, set In reply to to {{ $json.headers.messageId }}. Each message can contain up to 32 files and 10 MiB.',
        'Run the node with your own address first. The output code 250 means that the mail server accepted the message. Use messageId to refer to it later.',
      ],
    },
    {
      title: 'Check a service from a worker',
      steps: [
        'Choose Network Diagnostics under Network. Enter one public hostname or {{ $json.service }}. By default DNS queries go to Cloudflare (1.1.1.1) and registration checks use the HTTPS registry listed by IANA. Ping requires unprivileged ICMP.',
        'For private services or a policy denial, ask the operator to check the exact host, operation and port in WORMATION_NETWORK_POLICY on each worker. Drafts use the same policy.',
        'Run up to ten items. Check status and details directly on each item. For TLS, branch on expiresSoon even when valid. For TCP, open is false only for refusal; null means timeout or unreachable. A missing ping reply does not prove an outage.',
      ],
    },
    {
      title: 'Map records between tables',
      id: 'map-fields',
      steps: [
        'In Map Fields v2, connect email and choose Add step → Trim, then Lowercase. Edit the expressions directly, move steps up or down, or use Undo. Preview compares sample rows with the final conversion without writing to the destination.',
        'Each of up to eight steps receives the previous result as $value. $json is the original row. In mapBy, filterBy and findBy, $value and $index refer to the current array element. Missing fields set to Omit skip all steps. Fallbacks and retained null enter the chain.',
        'For older mappings, choose Preview upgrade to v2 and review before choosing Upgrade draft. This requires versioned writes and compatible workers. Test and publish the draft separately.',
        'For internal tables, connect Internal Table (Select Rows or Get row) → Map Fields → Internal Table (Insert row, Upsert row or Update row). Select a table on each node. Use the main output for rows. You can also use an external database on either side.',
        'In Edit field mapping, choose Refresh from table under Source and Load target columns from a table under Target. Confirm each schema. After applying your rules, open the destination Internal Table and choose Use mapped fields. Existing values and clears are preserved. For Update row, supply the destination row ID.',
        'For database columns, connect the output of Map Fields directly to a PostgreSQL, MySQL, MariaDB, Oracle Database or Microsoft SQL Server node. Set that node to Insert row or Upsert row and select a table. Reopen Edit field mapping, choose Load target columns from a table and review the columns before choosing Use schema.',
        'Use schema brings the first target columns into view. Choose Add or load fields beside Target to refresh the table or add more fields.',
        'To preserve IDs, map id to id when the target shows DB default. Leave it unmapped to generate new IDs. Computed columns and PostgreSQL or Oracle GENERATED ALWAYS identities are read-only.',
        'Without a database, choose Add field under Target. Enter the output name and choose its data type. Select a source first to add and connect in one step. Keep source type preserves values such as “007”.',
        'Alternatively, choose From example and paste a JSON record shaped like the output you want. Review the detected fields. Only names and types are used, not example values.',
        'Choose Auto-map to match names locally. Review types and tick the connections to keep. To connect a field manually, drag it to its target or select the source and then the target with Enter.',
        'To join two names, connect the first name, select the second source field and choose Join with selected field on the rule. Use Missing and null values to omit missing columns that have database defaults.',
        'With the flow assistant enabled, Suggest with AI shows the names and types first. Send schema contacts the provider. Select suggestions and apply them to the draft, or discard them.',
        'Preview up to ten rows without writing. Apply mapping, then choose JSON under Upsert column values, switch to Expression, enter {{ $json }} and enter the conflict key. Running the flow writes the mapped rows.',
      ],
    },
    {
      title: 'Convert a document',
      id: 'convert-document',
      steps: [
        'Open Format Parser → Source → Data → Output. Choose the source format and set Text to the document or an expression such as {{ $json.body }}.',
        'Select an input item or paste a temporary sample. Choose Preview to inspect typed values. Click a field name to copy its path.',
        'Keep Structured value to work with fields, or choose a text format and preview again. Show next item reveals the envelope: read {{ $json.text }} downstream.',
        'If the output shape is incompatible, map the structured data before Write Document. Apply settings saves the configuration, never the temporary sample.',
      ],
    },
    {
      title: 'Read an XML sitemap',
      id: 'parse-xml-sitemap',
      steps: [
        'In HTTP Request, choose Text as the response format. Connect Format Parser, choose XML and Values, and set Text to {{ $json.value }}. For v1 or Raw data (full response), use {{ $json.body }}.',
        'Inspect Output for urlset and its xmlns declarations. Repeated url elements become an array. Inside a url, one xhtml:link is an object and repeated links are an array in document order. If there are no links, the key is absent.',
        'Connect Split Out and choose Load input. Drag url from Input → Fields into Array field, or enter urlset.url in Plain mode. Set Output field to url to read the location of each emitted item as $json.url.loc.',
        'Read rel, hreflang, and href directly on each link. Use bracket notation for names with a colon, such as ["xhtml:link"]. If you need to write the XML back with its attributes and element order, select DOM tree in both Format Parser and Write Document.',
      ],
    },
    {
      title: 'Insert or update an Internal Table row',
      steps: [
        'Choose Insert row, Update row or Upsert row and select a table. Under Column values, choose Add column for each field to write. Enter a value, drop an input field or choose Use mapped fields from Map Fields.',
        'Choose Expression from the value type menu to edit a template such as {{ $json.email }}. Use Expand expression and preview to check it against input data.',
        'For Date, Time, Date and time or Date and time with time zone, choose Use current time. This inserts {{ $now }}. You can also type $now alone in Expression. Local values use the flow time zone. Date and time with time zone keeps the instant in UTC.',
        'Expand to check the result without writing a row. If a format ends in Z and the column expects a local date and time, choose Use current time to replace the expression. For another time zone, open Date & time, choose the zone and insert Today, Local date and time or Local time.',
        'Remove a column or choose Omit to leave it untouched on update. Choose Clear value to empty the cell.',
        'For Upsert row, check Conflict key on each column that identifies a row. For example, map Email to {{ $json.email }} and select it as the key. Map Name to {{ $json.name }}.',
        'Email keys ignore case. Phone number keys keep + and leading zeros but ignore formatting. URL and External ID match exactly. Pass these fields, UUID and IP address as strings. A duplicate in another unique column fails the entire batch.',
        'Upsert updates the row matching all keys or creates one if none matches. A missing or null key or multiple matching rows fail the whole batch. Testing writes real data.',
      ],
    },
    {
      title: 'Process pages or poll for a result',
      steps: [
        'Use Loop over items v2 with one input item. In Pagination mode, put Select Rows first inside the frame, turn on Paginate results and connect main to your processing steps.',
        'Choose the source and page output. Keep the cursor preset for Internal Table or offset for SQL. The loop checks hasMore after all processing succeeds. For APIs select a query parameter or GraphQL variable and map the response fields.',
        'Condition mode checks While before each pass or Until after each pass. For polling, set a delay in milliseconds. Use Next input to map the last result to the next request.',
        'Choose Completion summary or Last iteration. Open View iterations for child runs. A failed step or a limit reached with more work left stops the loop.',
      ],
    },
    {
      title: 'Filter rows in an Internal Table node',
      id: 'internal-table-filters',
      steps: [
        'In the Internal Table node’s Parameters, choose Select Rows. Search by table name and folder path, for example “Europe orders”. Check the path below the name, or Unfiled. Choosing a different table clears filters, mappings, keys and the page cursor.',
        'Under Row filters, choose All (AND) to require every condition or Any (OR) to require at least one.',
        'For a date or time filter, choose Use current time or enter $now in Expression. This works on either end of an inclusive range. For example, choose On and $now to select today’s date in the flow time zone.',
        'Limit defaults to 50. More rows may match. Enable Paginate results to get one page item even for zero rows. If hasMore is true, pass {{ $json.nextCursor }} from page to Page cursor on another read with the same table and filters. Keep a fixed time cutoff across pages because a changed filter invalidates the cursor.',
        'Legacy and v1 nodes always paginate. Preview the upgrade in an editable draft to keep pagination enabled. Turning it off clears the cursor. Review connections and pins before confirming. Undo restores them together.',
        'In Internal Table v3, choose Row Exists to route up to 100 inputs. With Email equal to {{ $json.email }} and Active set to Is true, orders A/X and C/X go to true if X is active. B/Y goes to false if Y is inactive. Multiple matches still send one unchanged order. No filters checks whether any row exists. Use Select Rows to retrieve records.',
        'To find requests with priority above 2 that are open or awaiting review, keep All (AND) at the top. Add a Priority condition with Greater than and 2, then choose Add group and set that group to Any (OR).',
        'In the group, add two conditions on Status: Starts with open and Ends with review. These operators ignore case and match the text you enter literally. Use Expression next to a value to read it from the workflow input.',
        'Execute the workflow and open the node’s Output to check the matching rows. If a column is unavailable, choose another column or remove its condition before running again.',
        'For Rating, use a number; for Color, use a six-digit hex value; and for Checkbox, use true or false. Single select uses an option key. Filters can still match archived keys, but row writes require active options.',
      ],
    },
    {
      title: 'Combine conditions in If, Filter, or Switch',
      id: 'workflow-conditions',
      steps: [
        'In If or Filter, open Conditions. In Switch, add a routing rule first. Use Add condition to compare a left value and, where needed, a right value. Switch either value to Expression to read from the current item.',
        'Select a type and operation, or search for one. For example, compare {{ $json.line_count }} using Number → is greater than and enter 4. Only numeric values match unless you enable Convert types where required for this group or Switch rule. Automatic (legacy) comparisons keep their original behavior.',
        'To keep priority orders, use Array → contains on {{ $json.tags }} and enter priority as a String. Add an Any group: {{ $json.dueAt }} is before a deadline with an explicit offset, or {{ $json.customer }} is empty. An empty object matches; an object with an email key set to null does not.',
        'Choose All (AND) to require every condition or Any (OR) to require at least one. Use Add group when part of the rule needs different logic. For example, put Status is equal to open and Status is equal to review in an Any group inside an All group that also requires Priority > 2.',
        'Test the node and check its outputs. If routes to true or false. Filter keeps matching items. Switch applies its First matching rule or All matching rules setting and can send unmatched items to Fallback.',
      ],
    },
    {
      title: 'Remember keys, detect changes and clear Remove Duplicates data',
      id: 'clear-deduplicate-data',
      steps: [
        'Choose Across runs to keep one item per distinct key such as {{ $json.alertId }}. Expiry starts on first acceptance and defaults to 3,600 seconds. Set it to 0 to remember every key until cleared. A, B, A then forwards A and B.',
        'Choose Only when value changes to monitor a single value such as {{ $json.ip }}. The first item sets a baseline silently unless you enable Forward first value. A, A, B, A forwards B and the final A. Items are compared in order, even within a run.',
        'The two scopes store data separately for each flow, node, state generation and run mode (test or live). Changing expiry affects new keys only. Clear permanent data before removing the node to free quota.',
        'Choose Clear data. The confirmation shows the live key count and names the flow and node. Confirm to delete every stored generation for both test and live runs; Cancel changes nothing.',
        'Clearing frees node and tenant quota immediately and lets repeated items pass again. A run already in progress may process some items again, so check any external side effects. The draft does not need a reload.',
      ],
    },
    {
      title: 'Remember a cursor or flag across runs',
      steps: [
        'Add Variable and choose Manage variables, or open Flow settings → Runs → Variables. Changes there save immediately. Test runs and Live runs are separate. This flow shares values across revisions; Tenant shares them with all workflows. Values appear in run history. Do not store secrets.',
        'Search for a name such as enabled, choose Create, select Boolean and save false. Use in node fills the name and scope. Get returns found, value and revision under variable. Missing is distinct from a stored null.',
        'For a cursor, Set after successful processing. Choose If absent the first time and If revision matches thereafter. Reload on conflict or review the latest value and keep your draft before saving. Increment changes a counter atomically. Delete returns its previous value.',
        'Each operation runs once for the batch, using the first item. Choose an unused result field. A later failure does not undo a change.',
      ],
    },
    {
      title: 'Carry temporary JSON through a run',
      steps: [
        'Add Stack, choose Push and enter {{ $json.orderId }}. After a step replaces the input, Pop from the same name and read {{ $json.stack.value }}. Peek reads without removing. Check found for an empty stack.',
        'Size and Clear report the new depth. Use separate result fields or remove the previous result first. Link steps to order changes. Stacks survive waits and end with the run. Child runs start empty.',
      ],
    },
    {
      title: 'Write a parameterized SQL statement',
      steps: [
        'Choose either Run SQL operation. SQL is literal. For PostgreSQL enter SELECT $1::text AS value. For MySQL or MariaDB enter SELECT ? AS value. For Microsoft SQL Server enter SELECT @P1 AS value. PostgreSQL and SQL Server positions start at one; each ? takes the next value.',
        'In Bound parameters, use Expression and enter ["{{ $json.value }}"]. If an existing node shows this array in Plain mode, choose Expression, check the array and save the flow. Plain keeps the braces and their contents as literal text.',
        'Choose Expand editor and press Ctrl+Space for suggestions. With a credential selected, Browse schema opens alongside the editor on desktop. On narrow screens, open it from the toolbar.',
        'The browser tries the configured schema, the last one you browsed, then public for PostgreSQL, dbo for SQL Server or the connection database for MySQL and MariaDB. Expand a table or view for columns. Use the magnifying glass in the toolbar or beside an expanded name to search that list. Press Enter to apply and use × on the filter to clear it.',
        'Choose Refresh schema browser to reload metadata. The editor remembers open branches and whether you hid the desktop pane while editing this node.',
        'Drag a name to its place in the SQL, or select it and choose Insert to replace selected text or insert at the caret. Use arrow keys to navigate and Enter to insert. The editor quotes names and includes the schema or database for tables and views.',
        'In a standalone flow, choose Execute to try the entire draft statement with the selected credential. Test input is one JSON object for $json in Bound parameters, for example {"value":"sample"}. Other flow nodes do not run. Inspect rows or rowsAffected under Results. Stop requests cancellation.',
        'The query and Results share the space equally by default. Drag the divider or focus it and use the Up and Down arrow keys to resize the panes. Double-click the divider to restore the 50/50 split.',
        'Execution creates a run in history and writes can commit. Cancel discards your edits, not database changes. Apply to node changes only the SQL. For actual workflow input, use Load input and Test this node. Legacy statements keep their behavior until you choose Enable direct SQL.',
      ],
    },
    {
      title: 'Read and write Oracle Database (preview)',
      id: 'oracle',
      steps: [
        'Choose an Oracle Database credential and expand the SQL editor. Browse schema starts with your own schema. Use the exact spelling from the catalog. Oracle usually reports unquoted names in uppercase.',
        'Try SELECT :1 + :1 AS total FROM dual with [21] in Bound parameters. The result is one item with TOTAL equal to 42. For PL/SQL use Run SQL (affected rows), keep the final semicolon and omit the client slash line.',
        'Map dates as ISO 8601 text. Oracle stores empty text as NULL. Choose a unique constraint for Upsert row and supply nonempty keys. DDL commits pending writes. Stop cannot undo a commit. A running call may retain locks until Oracle notices the disconnect.',
        'Use PACKAGE.ROUTINE or a standalone routine name. Match argument modes and order. Procedures return named outputs in out and cursors in resultSets. Choose Return rows for a cursor or pipelined function.',
        'Fractions and integers outside the safe JSON range arrive as text. Convert LONG, LONG RAW, BFILE, XMLTYPE, VECTOR and objects in your query.',
      ],
    },
    {
      title: 'Read and write Microsoft SQL Server',
      id: 'sql-server',
      steps: [
        'Create a Microsoft SQL Server credential with host, port, SQL user name, password and database. The connection is always encrypted. If the server uses its own self-signed certificate, install a trusted one or choose Encrypt without verification on a network you trust.',
        'Add Microsoft SQL Server and choose an operation. All operations are available in v1. The schema is usually dbo.',
        'In Run SQL, use @P1 and @P2 for Bound parameters. Remove GO, name every result column and return one result set. The node runs all items in one transaction, so do not begin or commit your own.',
        'Large bigint, decimal and money values arrive as text to stay exact. Dates use ISO 8601. Convert geometry, geography and hierarchyid to text in the query.',
        'For Paginate results, a table without a primary key needs a sort column. For Upsert row, choose keys that identify one row.',
      ],
    },
    {
      title: 'Insert or upsert rows in a database',
      id: 'database-writes',
      steps: [
        'Choose Insert row or Upsert row. Select a credential, schema or database, and table. Under Fields, choose Add column, then Select column. Pick a column and set its value. Repeat for each column you want to write. If browsing is unavailable, type the name and choose Add.',
        'For a discovered PostgreSQL or Oracle timestamp with time zone, choose Use current time to insert {{ $now }}. Date & time suggests expressions by column type. Oracle DATE includes hours, minutes and seconds.',
        'Drop id from Input onto customer_id, or choose Expression and enter {{ $json.id }}. Type new into status. Choose Number, True or False for typed values. Text keeps leading zeros such as 007.',
        'Leave created_at out to use its database default on insert. Use × to remove a column. NULL writes an explicit null. Empty text writes NULL on Oracle and an empty string on other databases.',
        'For Upsert row, check Conflict key beside each mapped key column or enter the names separated by commas. PostgreSQL, Oracle and SQL Server use those columns to find the existing row. MySQL and MariaDB detect conflicts using their unique indexes.',
        'Fields opens by default, including for an empty JSON object. Choose JSON for a whole object, including {{ $json }} in Expression mode. Populated JSON stays in this mode. If switching requires a reset, choose Cancel to keep your work. Running the node writes once per incoming item.',
      ],
    },
    {
      title: 'Route items by Row Exists',
      steps: [
        'Check the node header for Behavior v2. On v1, choose Preview upgrade to v2 in a draft. If only legacy operations are available, ask an administrator to check deployment versions and protocol activation in Workers, then reopen the editor.',
        'Choose Row Exists (previously Record Exists), a schema or database and a table. Add a condition such as customer_id equals {{ $json.id }}. With no conditions, any row counts.',
        'Connect true and false separately. Each branch receives the unchanged matching or missing items in order. A failed check is an error. For concurrent writes, use a unique key and Upsert row.',
      ],
    },
    {
      title: 'Count or change matching rows in database nodes v2',
      steps: [
        'Use Count Rows to return count for each item. With no filters this counts the entire table. Use Row Exists for a cheaper yes/no check.',
        'Update Rows and Delete Rows affect every match. Choose the operation first, then add a condition. For Update Rows map only columns you want to change. NULL clears a column; omitted columns keep their value.',
        'Check rowsAffected on main. Zero can mean no match or, depending on the driver, an unchanged update. Use transactional tables for rollback.',
      ],
    },
    {
      title: 'Call a database routine',
      steps: [
        'Choose Execute Function or Call Procedure on version 2, or version 1 for Oracle and SQL Server. Enter the schema or database and routine name separately. Add arguments in signature order and select Text, Number / JSON, NULL or Expression. PostgreSQL and Oracle procedures also allow OUT and INOUT.',
        'Once uses the first item. For each input item calls in order. Both operations can write; retries can repeat writes. Use routines without transaction control or implicit commits.',
        'Read result for a function, or choose Return rows on PostgreSQL, Oracle and SQL Server. Procedures return out and resultSets, including an empty object and array when there is no data.',
      ],
    },
    {
      title: 'Filter rows in a database',
      id: 'database-filters',
      steps: [
        'Choose Select Rows, then browse or enter the schema or database and the table or view.',
        'Under Filters, choose Add condition, then open Select column to pick a column from the list. If the catalog is unavailable, choose Enter column name manually. Type a plain text value without surrounding quotes, or switch to Expression. Use In list with a JSON array, or Is null without a value.',
        'Use Add group to combine All (AND) and Any (OR). The database applies these filters before sorting and pagination. If you choose Run SQL, put the filter in your SQL statement’s WHERE clause instead.',
      ],
    },
    {
      title: 'Find objects in S3 Storage',
      id: 'list-s3-objects',
      steps: [
        'In S3 Storage, select the S3 credential for your bucket and choose List objects. Enter a Prefix such as exports/ or leave it blank to list from the root. Set Delimiter to / to group deeper keys.',
        'Inspect objects and commonPrefixes in Output. If nextContinuationToken is present, pass it to the next List objects call with the same bucket, prefix and delimiter.',
        'To create an explicit marker, choose Create folder marker and enter exports as the Object key. To verify the zero-byte exports/ object, list the same prefix with Delimiter blank.',
      ],
    },
    {
      title: 'Manage WordPress posts, pages and users',
      id: 'wordpress-posts',
      steps: [
        'Install the WordPress plugin. Enter the HTTPS site URL. For authenticated posts choose a WordPress application password or bearer token credential for the same site.',
        'Choose Get all posts, pages or users. Search and follow nextPage in One page mode. All pages starts at page 1 and stops with an error above 100 pages, 1,000 records or 2 MiB. Concurrent edits may move items. Public user lists may show only published authors.',
        'Writes require HTTPS and a credential. Find categories or tags and use their IDs in JSON arrays on Create post. Set a title or HTML content. Check the returned status and ID, then use Update post with Publish after review. Updates keep the current status unless you choose another. Blank fields are omitted. Reads return plain text.',
        'Create user requires a username and email. Use WordPress password reset for access. The generated password is not returned. New users default to subscriber. Update user by ID and leave Role unchanged unless you want to replace existing roles.',
        'Check the site after a timeout or invalid receipt. Repeating a workflow may duplicate earlier writes.',
        'When publishing a typed Sub-flow for an agent, map only lookup inputs such as Search or Post ID. Set the site and credential directly on the WordPress node.',
      ],
    },
    {
      title: 'Call an external agent',
      id: 'call-external-agent',
      steps: [
        'In Call External Agent, set a fixed Agent endpoint and select an HTTP Bearer credential for its exact origin.',
        'Define an object in Input JSON schema and Result JSON schema. Under Arguments (JSON), map the input fields. A value such as "{{ $json.limit }}" preserves the incoming number or other JSON type.',
        'Test the node and inspect result and correlationId in Output. If a call fails, use the correlation ID in the error to find the request on the agent service. The workflow does not retry interrupted calls automatically.',
      ],
    },
    {
      title: 'Exchange messages with RabbitMQ',
      id: 'rabbitmq',
      steps: [
        'Create a RabbitMQ (AMQP 0.9.1) credential and select Test connection. The exchanges and queues must already exist.',
        'To send, add RabbitMQ Publish and enter an exchange and routing key. To send directly to a queue, leave the exchange blank and enter the queue name as the routing key.',
        'Map a stable message ID, such as an order number. If a connection fails before the broker confirms, a retry can send the message twice, and the ID lets the receiver notice.',
        'To receive, add RabbitMQ Trigger and enter the queue. Each message starts one run. A redelivered message starts no second run if it has a message ID.',
        'Choose Fetch one message to map real fields. The message returns to the queue, is marked as redelivered and may change position.',
        'A message above 256 KiB stops the trigger and stays in the queue. Set Oversized messages to Reject to continue. The broker then discards such messages unless the queue has a dead-letter exchange.',
      ],
    },
    {
      title: 'Start runs from an event stream (SSE)',
      id: 'sse-trigger',
      steps: [
        'Add SSE Trigger and enter the stream URL. The service must offer Server-Sent Events. Select an HTTP credential if it needs a sign-in. WebSocket is not supported.',
        'To include only some events, enter their types separated by commas. Events without a type have the type message.',
        'Choose Capture one event to map real fields. It opens its own connection and waits up to 15 seconds.',
        'Publish and activate the flow. A worker keeps the connection open, and each event starts one run.',
        'Check Published trigger health. After an interruption, the trigger continues with the next event only if the service sends event IDs and keeps past events. Otherwise, events sent in the meantime are lost.',
      ],
    },
    {
      title: 'Call a gRPC method',
      id: 'grpc-request',
      steps: [
        'Add gRPC Request and enter the server URL, for example https://api.example.com:443. Select an HTTP Bearer, HTTP Basic or HTTP Header credential if the server needs one.',
        'Choose Load from server. If the server does not offer reflection, choose Upload .proto files and select the service file with its imports.',
        'Choose a method. Streaming methods are not available. The node saves the definition, so a later server change does not alter a published flow.',
        'Fill in Message (JSON). An empty field gets the default values. Put expressions in quotes, for example {"id": "{{ $json.id }}"}.',
        'Test the node. 64-bit integers appear as strings in the output. Turn on Raw data (full response) to see metadata and trailers.',
        'After a deadline or lost connection, check the server before running again. Turn on Retry on failure only for methods that are safe to repeat.',
      ],
    },
    {
      title: 'Call one MCP tool without a model',
      id: 'mcp-tool-call',
      steps: [
        'Add MCP Tool Call and select an MCP Server credential. Choose Find tools, then pick a tool. The node saves the tool’s definition, so a later server change does not alter a published flow.',
        'Fill in Arguments (JSON). Required properties are added for you. Put expressions in quotes, for example {"id": "{{ $json.id }}"}. Numbers stay numbers. Arguments that do not match the tool’s schema are not sent.',
        'Test the node. Structured results become items: an object is one item, an array one item per element. Tools that return only text give you content. Turn on Raw data (full result) to keep both.',
        'The read-only hint comes from the server and is not verified. A test calls the real tool.',
        'After a timeout or lost connection, check the server before running again. Turn on Retry on failure only for tools that are safe to repeat.',
        'To find nodes whose tool changed, open AI → MCP servers, check the server and choose Check bindings.',
      ],
    },
    {
      title: 'Map and test trigger input',
      id: 'trigger-input',
      steps: [
        'Open a trigger or the Input pane of a downstream node and find Trigger input. If several triggers reach the node, choose the route you want to test.',
        'Webhook v2 splits a JSON array into one item per element in the same run. For ten orders, Edit Fields processes ten items. Read each ID with {{ $json.body.id }} or check Use raw data and use {{ $json.id }}. The full request remains available in $run.input. Choose Original event on the Input tab to inspect it.',
        'Kafka Trigger v2 splits array payloads and keeps record details on each item. Upgrade existing triggers in a draft and test downstream actions before publishing. Use Split Out for an array inside an item. Aggregate collects the list, and steps configured to run once still run once.',
        'Click or drag a declared field into a parameter. Generate or paste an example to explore its values, or use the available action to capture a real event, read one from the source, or choose a retained execution.',
        'Inspect the sample and any new fields in the mapper. Use Clear to discard it or choose another example or capture to replace it. A sample is tied to this trigger and environment and expires after 15 minutes.',
        'Choose Load input to run the upstream steps with the selected sample. Those steps can have side effects, and execution stops before the selected node. Then choose Test this node to reuse the compatible upstream input.',
        'For a Webhook, Capture one request accepts an event for the mapper. Use Listen for test event in the Webhook panel when you want the request itself to run the draft.',
      ],
    },
    {
      title: 'Start a flow from Workflow Chat',
      id: 'conversation-trigger',
      steps: [
        'Add a Conversation Trigger, then connect it to one enabled Reply to Conversation node.',
        'In a downstream node, expand Input and find Trigger input. Insert message or conversationId into a parameter. To test with an example message, choose Generate example, then Load input.',
        'To give an AI Agent memory, choose Remember this conversation under its Session key. Set Reply to text, or use an expression for a string from a previous step. The reply node takes one item.',
        'Publish and activate the flow, then open Workflow Chat and choose the flow to send a message.',
      ],
    },
    {
      title: 'Start a flow on a GitHub issue',
      id: 'github-issues-trigger',
      steps: [
        'In GitHub Issues Trigger, enter a Path, the allowed owner/repo names separated by commas, and the issue actions to accept.',
        'Ask your operator to configure a signing secret for this tenant and path. Publish and activate the flow, then copy its Production URL.',
        'Create an Issues webhook in each allowed GitHub repository using that URL, application/json, and the same secret. Check Published trigger health for the last verified delivery, and open the execution to inspect its issue data.',
      ],
    },
    {
      title: 'Upload a workflow file to Google Drive',
      id: 'google-drive-upload',
      steps: [
        'Use a file-producing node such as HTTP Request with Binary reference selected as its response format. Connect it to Google Drive.',
        'Link a Google provider account to the Drive plugin and approve binary-upload. Set File name and optionally Media type and Parent folder ID. Leave Binary object ID at the default when the input contains binary.id.',
        'Run with a file no larger than 5 MB. Open Output to find the Drive file ID. If an upload was interrupted, look for the file in Drive before running it again.',
      ],
    },
    {
      title: 'List or change Google Calendar events',
      id: 'google-calendar',
      steps: [
        'In the Google Calendar plugin, select a linked Google provider account and enter a Calendar ID, or use primary for that account’s main calendar. Use a read-only credential if the flow only lists events.',
        'For List events, enter a time window with UTC offsets. Open Output to see the events and pass nextPageToken to Page token only if you need more results from the same window.',
        'For Create event, enter a title, start, and end. All-day events use dates with an exclusive end; timed events use timestamps with UTC offsets. For Update event, use the Google event ID and fill in only the fields you need to change.',
        'For an agent lookup, publish a typed Sub-flow that accepts only the time window. Set List events, the calendar, and the credential directly on the node.',
      ],
    },
    {
      title: 'Read or write NocoDB records',
      id: 'nocodb-records',
      steps: [
        'Choose a NocoDB plugin credential for the same API base URL. Enter a fixed Base ID and Table ID.',
        'For a list, optionally choose a filter field and comparison and map the filter value. For a create or update, list the writable columns and map a record object containing only those fields.',
        'If publishing workflow tools, publish reads and writes independently. Expose only their required input values and keep the operation and table in the saved flow.',
      ],
    },
    {
      title: 'Create or read a Todoist task',
      id: 'todoist-tasks',
      steps: [
        'Select the Todoist plugin credential and choose Create Task, Get Task, or List Project Tasks.',
        'To create, enter the content and optionally choose a project. Use a date such as 2026-12-13 or a timestamp with an offset such as 2026-12-13T12:00:00+02:00.',
        'Create returns the task ID. For safe retry, supply the same Command UUID and unchanged input within 14 days. To continue a project listing, pass its nextCursor with the same project and page size.',
      ],
    },
    {
      title: 'Replace a saved integration with a plugin',
      id: 'replace-saved-integration',
      steps: [
        'Install and enable the official Marketplace version in this tenant. Open the saved draft, select the removed node, then choose Preview plugin replacement.',
        'For Notion and Slack, confirm the original HTTP credential. For Telegram, select the plugin bot credential. Move Telegram message fields from query parameters into the JSON body.',
        'For GitHub, GitLab and Forgejo, confirm the existing API or HTTP credential and check the exact instance and project. The switch leaves inbound triggers in place. Forgejo file downloads also need binary-download.',
        'For Sheets and Gmail, select a linked Google account for the operation or confirm the original HTTP credential with the http-alternative grant. Check the spreadsheet or mailbox before testing a write.',
        'For Calendar or Drive, authorize a Google provider account and link it to the installed version. Calendar lists need read-only access and writes need edit access. Drive also needs binary-upload. Split batches over 16 uploads.',
        'Check the destination, account, fields and connections. Apply the reviewed change to the draft, test it and publish separately. Revisions containing removed nodes cannot run. Check the destination before retrying an interrupted write.',
      ],
    },
    {
      title: 'List liked YouTube videos',
      id: 'youtube-liked-videos',
      steps: [
        'Install the Google credential provider and the YouTube plugin. Authorize a read-only YouTube account and link it to the installed plugin version.',
        'Choose List Liked Videos and select the credential. Set the page size and maximum pages to control how many videos are read.',
        'Check Output for the videos and nextPageToken. When a token is present, pass it to Starting page token to continue.',
      ],
    },
    {
      title: 'Read an entity from Home Assistant',
      id: 'home-assistant-state',
      steps: [
        'In Home Assistant, create a long-lived access token in your profile under Security, then save it in a Home Assistant plugin credential for that HTTPS origin.',
        'Select Get Entity State. Enter the same Home Assistant origin (including its port if needed), select the credential, and enter or map an Entity ID such as sensor.temperature.',
        'Inspect Output for the state, attributes, and timestamps. You can branch on unknown or unavailable. A missing entity produces an error.',
      ],
    },
    {
      title: 'Send a Discord message without a bot',
      steps: [
        'In Discord, open the target channel’s settings and choose Integrations → Webhooks. Copy the incoming webhook URL.',
        'Install the Discord plugin, add Discord Webhook and create a plugin webhook credential with that URL. Saving sends nothing.',
        'Enter Message, for example “Deployment {{ $json.version }} succeeded”. Each item sends one nonblank message of up to 2,000 UTF-16 units. Most emoji count as two. Mentions do not notify anyone.',
        'Run the flow. Check messageId and channelId in the output. Sending stops at the first failure without retrying. Check the channel before replaying to avoid duplicate posts.',
      ],
    },
    {
      title: 'Review a purchase before placing the order',
      steps: [
        'Add Approval and enter the assigned member’s email and a review prompt. Choose Seven days for a request that can wait over a weekend. An earlier flow deadline still stops the run.',
        'For an existing v1 node, choose Preview upgrade to v2 and review the change before upgrading the draft. In Request description, enter “Check SKU {{ $json.sku }} for customer {{ $json.customerNumber }}.” Expand the expression to preview it with a sample.',
        'Connect approved to the order step, rejected to the requester and timeout to escalation. To send a quote back, choose Add decision, name it Request changes and enter request_changes as the output key. Connect it to the buyer.',
        'To require a reason, select One response per batch. Under Request changes add a required text field with key reason. Read it in the buyer step with {{ $json.decision.answers.reason }}. The original items are in $json.items.',
        'Check pending approvals when publishing. A waiting request keeps its original revision, instructions and connections. New requests use the published revision.',
      ],
    },
    {
      title: 'Send approval buttons to Discord',
      id: 'discord-approval-request',
      steps: [
        'Ask your administrator to configure the Discord application and link the assigned reviewer’s Discord account.',
        'Grant the Discord plugin the approval operation. Connect Discord Approval Request before Approval. Set the channel ID, a separate Discord Approval Bot credential, and the Approval node ID shown below that node’s name in its side panel.',
        'Write the review message and connect the gated action only to Approval’s approved port. For Approval v1 a reviewer can decide in Discord or Approvals. For v2 send a link to /approvals?run={{ $run.id }} on your Wormation host. The reviewer must sign in to decide.',
      ],
    },
    {
      title: 'Collect a Discord response',
      steps: [
        'Add the Discord plugin’s bot action. Choose a resource and operation, select the Discord Bot credential and paste IDs as text. For Get Many, pass nextBefore for messages or nextAfter for members until null.',
        'Use Channel → Create with Manage Channels. Connect Message → Send and Wait for Response, map the channel ID, and enter a responder ID. Ask your administrator to configure the signed interactions endpoint and application ID on workers.',
        'Choice returns true or false. Text opens a modal. Check status for timedOut and send only a true response to Member → Role Add. The bot needs Manage Roles and a higher role. A response is not a Wormation approval.',
        'Check permissions and Guild Members intent for member lists. Message Content restrictions can hide text. Check earlier writes before retrying a failed batch.',
      ],
    },
    {
      title: 'Schedule a Postiz post after review',
      id: 'postiz-scheduling',
      steps: [
        'Select a Postiz plugin credential with the full API base URL and the raw Postiz API key.',
        'Enter the selected channel’s Integration ID, Post text, and a future Scheduled at time with a UTC offset. Fill in Provider settings if your channel requires them.',
        'To require review, connect the approved port of Approval to Postiz. Use one input item. After approval, open Output for the scheduled post ID and UTC time.',
      ],
      paragraphs: ['If the scheduling result is unknown, check the Postiz calendar before running it again.'],
    },
    {
      title: 'Read repository details and files from Forgejo',
      id: 'forgejo-repository',
      steps: [
        'In GitHub, GitLab or Forgejo, select the matching API credential to fill in the base URL. Use + to create one or the pencil to edit it. Existing HTTP credentials still work with a matching base URL. In Forgejo enter the owner and repository.',
        'Choose Get repository, Get pull request with a number, or Read repository file. For a file, enter a relative path such as reports/latest.json and a branch, tag, or commit in Ref. Leave Ref empty to use the default branch.',
        'Open Output. Repository and pull request details are in body. File bytes are in the run-scoped binary reference, which you can pass to another step.',
      ],
    },
    {
      title: 'Work with files by name during a run',
      id: 'workspace-files',
      steps: [
        'Use a file-producing node such as HTTP Request with Binary reference or UTF-8 Text File. Connect it to Workspace Files and choose Write.',
        'Set Relative path to a name such as reports/daily.txt. The default Binary object ID reads binary.id. Write replaces an existing file at the same path.',
        'Use Glob with reports/**/*.txt to find files in nested folders. Connect another Workspace Files node set to Read to get the selected binary references. The default Relative path reads path from each result.',
      ],
      paragraphs: ['Files belong to the current run and remain available if it resumes on another worker. A retry from the start creates a new workspace.'],
    },
    {
      title: 'Publish workflow files to Git',
      id: 'workflow-git',
      steps: [
        'Use Workflow Git with Clone in an empty workspace. Set Repository URL, Branch, and an HTTP Basic credential for the repository origin. Use the same values on the other Workflow Git nodes.',
        'Use Pull before changing the checkout if the branch may have new revisions. Use Workspace Files to write your generated content into the checkout.',
        'Use Commit to stage the current files, then Push to publish them. Workflow Git takes one input item per operation; use Limit before it if your previous step produces several.',
      ],
      paragraphs: ['If the branch has advanced, rerun from Clone to start with the latest files. If Git already accepted the staged commit before the worker resumed, Push reports alreadyPublished.'],
    },
    {
      title: 'Read calendar events from an .ics file',
      id: 'parse-icalendar',
      steps: [
        'Add Parse iCalendar. Choose Text for an inline calendar or File for an attachment or download from this run.',
        'Set Text to the calendar field, or set Binary object ID to the file reference. If your input has text or binary.id, the matching default already reads it.',
        'Open Output to see one item per event. Use start.date for an all-day event or start.dateTime and start.timeZone for a timed event. rrule is the recurrence rule; the parser does not generate recurring instances.',
      ],
    },
    {
      title: 'Find and preview an expression',
      id: 'expression-help',
      steps: [
        'Switch a field to Expression and expand it for a live preview. Select the text to replace, then choose Help or press F1 on a function. Search for “15 minutes ago” and choose Insert. You can also press Enter in the search box.',
        'Use {{ $now.sub(15, "minutes") }} or {{ $now.minus(15, "minutes") }} for a past cutoff. To move forward, use add or plus. Existing negative amounts still work.',
        'Place the cursor in a placeholder or select text and choose Ask AI. Choose Write, Explain or Fix, then Ask. Review the suggestion preview before choosing Insert. Undo reverses the insertion. Explain only returns an explanation. A tenant admin can enable the Flow assistant in Settings.',
        'Change the selected amount or put the cursor in the unit and press Ctrl+Space. A calendar day keeps local time across daylight saving changes; 24 hours always counts elapsed hours. Each local operation uses the flow time zone unless you specify another.',
        'Check the preview type and sample. A single {{ $now.toUnix() }} returns a number. Adding a label makes it text. Use Go to error for highlighted syntax errors, or Ctrl+F (Command+F on Mac) to search the expanded editor.',
        'Apply expression saves the field. Cancel discards dialog edits. Help works without running a node; use Retry if the function catalog is unavailable.',
      ],
    },
    {
      title: 'Choose a date, time or format',
      id: 'date-format-codes',
      steps: [
        'Choose Expression, then Date & time. Now inserts {{ $now }}. It shows the current date and time with the flow’s offset, such as +01:00 in Berlin in winter or +02:00 in summer. Use {{ $now.toIso() }} for UTC. In an Internal Table, {{ $now }} adapts to the date or time column.',
        'For local text, keep the flow default or search for a place such as Europe/Berlin and insert Today, Local time or Local date and time. Expand the editor to see the current result.',
        'For text without an offset, type {{ $now.toDateString() }}, {{ $now.toTimeString() }} or {{ $now.toDateTimeString() }}. These use the flow time zone and omit fractional seconds. Press Ctrl+Space after the dot to see the choices.',
        'To convert an incoming timestamp, use {{ $json.created_at.toDateTimeString("Europe/Berlin") }}. For example, 2026-07-01T22:30:45Z becomes 2026-07-02T00:30:45 in Berlin. Use {{ $json.created_at.toIso() }} to keep a UTC offset.',
        'For a custom format, use {{ formatDate($now, "%d.%m.%Y %H:%M", "Europe/Berlin") }}. For example, 5 March 2026 at 13:08 UTC becomes 05.03.2026 14:08. To read that text, use {{ parseDate("05.03.2026 14:08", "%d.%m.%Y %H:%M", "Europe/Berlin") }}.',
        'In the quoted format, type % or press Ctrl+Space. Press F1 or open Help → Format codes to search by code or meaning. Choose a whole pattern to replace the format or a single code to change just that part. %m means month, %M means minute and %% prints a percent sign. YYYY-MM-DD prints literally. Use %Y-%m-%d.',
        'In Flow assistant → Write an expression, choose Format codes to check a suggestion. The assistant checks date formats before you copy or insert an expression. If it reports a problem, ask for a correction. For expressions that depend on input data, verify the preview with a sample.',
      ],
      figures: [{
        file: 'date-formats.png',
        width: 622,
        height: 359,
        alt: 'Format codes search showing a timestamp pattern and two ways to write microseconds.',
        caption: 'Search for “microseconds” to compare %.6f, which includes the decimal point, with %6f, which supplies the six digits alone.',
      }],
    },
    {
      title: 'Transform text, extract matches and calculate values',
      id: 'data-operations',
      steps: [
        'Add Transform Text, Regex or Math. Enter an Input field such as order.title. Output field defaults to result. Choose an unused name to preserve every original field.',
        'For a URL slug, choose Slugify. For a product code like SKU-123, use Regex → Extract first with SKU-([0-9]+) and capture 1 to return 123 as text. No match returns null. Extract all returns a list.',
        'In Math, choose Multiply and enter price as Input field and quantity as Second field. A Second field overrides the fixed Second value. Supply JSON numbers, not numeric strings.',
      ],
    },
    {
      title: 'Summarize items with Compute Metrics',
      id: 'compute-metrics',
      steps: [
        'Add Compute Metrics after the node that supplies your rows. Set Numeric field to a number field such as order.amount, or leave it blank to count items only.',
        'To summarize each group separately, enter a Group by field such as region. Leave it blank for a single summary across all items.',
        'In Output, count includes all rows; numericCount and the numeric metrics use only JSON numbers. Raise Maximum groups if your input needs more groups, or narrow it before this node.',
        'Enable Advanced statistics with a Numeric field for median, quartiles, mode, distinct count, population variance and standard deviation. Percentile defaults to 95. This mode accepts up to 100,000 numeric values across all groups.',
      ],
    },
    {
      title: 'Give an AI Agent tools and reusable skills',
      id: 'agent-skills',
      figures: [{
        file: 'skill-update.png', width: 387, height: 294,
        alt: 'Reviewing the order-support v2 description and the find_order tool binding.',
        caption: 'Check the changes and tool bindings before updating the pin in your flow draft.',
      }],
      steps: [
        'Select an AI Agent and a model that supports function calls. Choose Add tool. Select a saved sub-flow, configure an HTTP request with input fields, or choose MCP tool and an MCP Server credential.',
        'For MCP, select Find tools. Review the descriptions and input schemas, select tools and give each a unique local alias such as lookup_order. Select Allow selected tools. Use Edit tool to compare changes before accepting an updated definition.',
        'Use AI → Skills to manage shared procedures, compare drafts and see which flows use them. Enter a name, when the agent should use the skill, and instructions. Alternatively, import a single SKILL.md with name and description in YAML between --- markers. Add required tool aliases separately.',
        'Select Save draft, then Publish and confirm. In Add skill, find the skill, map each alias to an allowed tool and select Attach revision. Up to eight skills share one of the sixteen tool slots. Save the flow.',
        'Edit opens the same skill editor inside the node. Publishing a skill leaves existing pins alone. Use Review update to compare revisions, check the bindings and select Update pin. Save the flow draft and publish it when ready. Archiving a skill keeps existing pins working.',
        'Run the agent and open its steps to see which skills it loaded. If a remote result is unknown, check the external service before trying the operation again.',
      ],
    },
    {
      title: 'Preview an agent conversation',
      id: 'agent-preview',
      figures: [{
        file: 'agent-preview.png', width: 1882, height: 1038,
        alt: 'Agent preview with a loaded skill and a pending order lookup.',
        caption: 'Check the destination and arguments before allowing a real tool call.',
      }],
      steps: [
        'Select Preview on an AI Agent. Choose a loaded Input item to render Input text or write a Message. Model calls count toward the monthly budget. Only the agent runs; upstream nodes stay idle.',
        'Ask first pauses for up to 30 minutes. Run sends the request, Use sample reply lets you supply JSON instead, and Stop ends the run. Automatic tools run immediately. Allowing a sub-flow runs all its steps without further prompts.',
        'Open Steps for tool results, costs and the final answer. Send follow-ups or choose Start over. Your conversation memory expires after 24 hours and stays separate from ordinary run sessions.',
        'Choose Try draft on an attached skill to use its latest saved draft for the next message. Edit the setup and choose Run last message again. Setup changes stay on the canvas. Trying a draft leaves the published pin unchanged.',
      ],
    },
    {
      title: 'Get typed results from an AI Agent',
      id: 'structured-agent-results',
      steps: [
        'Use AI Extract to read fields from text in one call. Use AI Agent with Structured when you need tools or skills. Connect AI Extract after AI Agent to have a second model read fields from its answer.',
        'Under Result, choose Structured. Add fields or use Create from example with a JSON object. Check required fields, choices and list item types. Edit as JSON preserves schemas outside the field editor’s subset.',
        'Use the declared fields in the next node even before a run. For AI Agent use $json.result.found; for AI Extract use $json.found. Choose Text for the usual text and usage output.',
        'AI Agent v2 also sends the schema directly to supported models. Choose a model that supports the combination of tools and structured output. Both versions validate the final answer locally.',
        'New agents enable Repair an invalid final result when you choose Structured. This allows one additional model call under the same limits, with no tools. Existing agents keep their setting.',
      ],
    },
    {
      title: 'Screen text before sending it to a model',
      id: 'screen-text',
      steps: [
        'Add Screen Text before the model. In Screening rules, enter a JSON array with rule IDs and field paths. For example, [{"id":"case","field":"text","action":"redact","pattern":"case-[0-9]+"}] replaces ticket references with [REDACTED].',
        'Connect Pass and Redacted to the model, and set its input to the screened field, for example $json.item.text. Blocked outputs contain only the matching rule IDs.',
        'Test with a clean item, a match, and a blocked item. Earlier steps or execution history can still contain the original text. Screening rules cannot reliably detect all prompt injection.',
      ],
    },
    {
      title: 'Read an HTTP response',
      id: 'http-response',
      steps: [
        'Add HTTP Request, enter the URL and choose Execute. Open Output. In v2 a JSON object such as {"value":125} gives you one row. Read the measurement in the next step with {{ $json.value }}.',
        'Under Query parameters or Headers, add a row. Choose Plain or Expression separately for Name and Value. Drag a field from Input or focus a cell and press Enter on the input field. For example, X-Region-{{ $json.region }} with order-{{ $json.id }} sends X-Region-EU: order-42 for region EU and id 42.',
        'Use Preview with to select a sample and expand a cell expression to check it without sending a request. Cells run per item. Expression above the list returns the entire array from the first input item. Its strings stay literal. Choose Plain above the list to restore your saved rows.',
        'A top-level array of ten records gives you ten rows. An empty array gives you none. Follow next page links also returns individual records. Use Split Out for an array inside a field, such as results.',
        'Select Raw data (full response) to keep status, headers and body together in one row per request. Read the same measurement with {{ $json.body.value }}. Binary downloads always keep their metadata and file reference.',
        'Existing HTTP Request nodes keep the full response. Choose Preview upgrade to switch a draft to v2. Check field mappings and remove any redundant Split Out step before publishing.',
        'If you see “destination blocked by network policy”, ask an installation administrator to check HTTP Request access under Admin settings → Network access. Adding a plugin range will not unblock this node.',
      ],
    },
    {
      title: 'Pace requests or loop over items',
      id: 'loop-over-items',
      steps: [
        'In HTTP Request, choose Batching → Sequential to send one request at a time, or Parallel for independent calls. Set Items per batch to 5 and Pause between batches to 1000 ms. For 20 items this adds three one-second pauses. Set the pause to 0 for no delay.',
        'In Parallel, choose Max parallel requests (1–16). Each batch finishes before the next starts. Responses stay in input order. Use Sequential for pagination or binary transfers. Pauses can total up to 30 seconds; use a sub-flow with Wait for longer delays.',
        'Add Loop over items, then click + inside the frame or drop a node into it. Or Shift-click a connected chain, right-click and choose Wrap in loop. Save the parent flow directly. Unwrap loop keeps the steps.',
        'Select the loop header and drag a corner to resize it. The frame keeps enough room for its steps. Connect the square input on the left and the round Done output on the right.',
        'Inside a loop, Load input previews the first batch. Earlier steps run, but the selected step and later steps do not. Use Test this node to run just the selected step with that input.',
        'Set Items per batch to 1 for individual items. Select Sequential or Parallel. Parallel runs up to the configured number of batches together, waits for all of them and pauses before the next wave. Done returns the last step’s rows in batch order or a single summary.',
        'Drop another loop inside the first for nested iteration. Each inner loop receives the current outer batch. Open View iterations and select a batch to see its steps and data. A failed batch can stop further waves or be skipped.',
        'To make four requests instead of twenty, use batches of five and add Aggregate before HTTP Request inside the frame. Send the resulting array to an API that accepts multiple records.',
        'To reuse a loop body, right-click its frame and choose Extract steps as sub-flow. The new child copies the parent’s time zone setting. To copy a compatible saved chain back, right-click Execute Flow and choose Inline sub-flow steps. The steps then use the parent’s default.',
      ],
    },
    {
      title: 'Organize the canvas with node groups',
      id: 'node-groups',
      steps: [
        'Shift-click the nodes to organize, then right-click the selection and choose Group nodes. Or add Node group and drag nodes into it.',
        'Drag the header to move the group. Use Frame settings to rename it or change the frame color. Collapse the frame to hide its members, or drag individual nodes outside it.',
        'Choose Ungroup nodes to remove the frame. Grouping and collapsing never change the execution order or connections.',
      ],
    },
    {
      title: 'Choose a sub-flow from the incoming data',
      id: 'dynamic-execute-flow',
      steps: [
        'In Execute Flow, set Calls to Select a published sub-flow by alias. Add allowed targets with an alias such as billing and the ID of a published sub-flow in this tenant.',
        'Set Target alias to a name from the list, or switch to Expression and enter "{{ $json.route }}" to use the first incoming item. The node sends all items to the one selected sub-flow.',
        'Test the flow and check Child runs for the selected sub-flow. Include every allowed target when exporting the caller in a workflow bundle.',
      ],
    },
    {
      title: 'Test a draft and inspect output',
      id: 'test',
      steps: [
        'For your first test, connect Start to a Limit node and set Maximum items to 1.',
        'Choose More flow actions (…) → Run input… to enter a sample JSON item such as {"order":"A-104","status":"ready"}, then choose Execute. This runs the current canvas, including unsaved edits.',
        'When execution finishes, double-click Limit on the canvas and open Output. Use the Input pane or tab to see what reached the node.',
        'In Output, choose JSON for a syntax-highlighted view of the current page, including large items. Search this page finds matches even in values you have not scrolled to. Copy current page copies the matching items in full.',
      ],
      figures: [{
        file: 'flow-output.png',
        width: 420,
        height: 390,
        alt: 'Limit node Output tab showing one item in the table.',
        caption: 'Output shows the items the selected node returned in this run.',
      }],
    },
    {
      title: 'Find orders that need review with Log',
      paragraphs: [
        'Use Output for raw fields, Trace for timings and Debug → Logs to see which items need attention. Add Log after validation, set Level to Warning and load input. Under Log when, drag status from the input and choose equals review. For Message, select Expression and enter Order {{ $json.id }}: {{ $json.reason }}. Choose a preview item.',
        'All items pass through, even at Error level. Filter by level, expand the first ten matches and select Inspect item to open the original row. Plain text appears once. Leave the message empty for counts.',
        'Older Log versions show only counts. In the draft, choose Preview upgrade to v3 in Logs, then Upgrade draft. Set Message and execute again to see it here.',
        'Open Logs beside Trace in a past execution. Messages expire with the output and are visible to anyone with run data access. Avoid personal data and secrets.',
      ],
    },
    {
      title: 'Debug an execution',
      id: 'debug',
      paragraphs: [
        'Use Debug for execution status and trace details. If a node fails, Show node opens the failed step. In Executions, select a past run to inspect its retained data without rerunning the flow.',
        'Use a breakpoint for an interactive run or Test this node in the node panel when you only need to check one step. Use the assistant for drafts and debugging when it is configured for your tenant.',
      ],
    },
    {
      title: 'Save, publish, and activate',
      id: 'publish',
      paragraphs: [
        'Save draft is available when you have unsaved changes. If you undo your edits back to the saved draft, Save draft becomes unavailable again.',
        'Publish creates a production version from the saved draft. Turn on Active when published triggers should accept production events.',
        'Double-click a trigger node to edit its settings and see any available test controls. Automatic triggers use the published configuration until you publish again.',
      ],
    },
  ],
} satisfies GuideArticle
