# Node smoke test flows

As a tenant admin or owner, import these flow bundles using **Admin settings → Environments → Flow bundles → Import bundle**.

## Cache

Import [81 · Cache a filtered calculation](81-cache-chain.json) with versioned
writes enabled. Run with `[{"sku":"Pen","qty":1},{"sku":"Pencil","qty":3}]`.
The frame runs Filter → Edit Fields and returns one Pencil order with
`total: 9`. Save and execute twice: expect a miss, then a hit. Choose
**Clear cache** in the frame menu and expect a miss. With a live webhook
trigger using raw items, publish and activate. Send the same batch twice.
Expect one miss, then one hit with the same output. Change either quantity
to get another miss. A batch containing only pens returns no items.

Import [80 · Cache public product details](80-cache.json) with versioned
writes enabled. Replace the example URL with your own public HTTPS endpoint
returning a JSON object and `Cache-Control: public, max-age=600`.
Use `[{"store":"us","locale":"en","sku":"A","qty":1},{"store":"us","locale":"en","sku":"A","qty":3}]`.
Save and run manually twice. Expect one request and one reuse, then two
hits. Both runs return two orders with their
original quantities and `product` attached. With a live webhook trigger
using raw items, publish and activate. Send the same orders twice: expect
one miss and one reuse, then two hits. Clear cache and repeat.

## KV Store

Import [79 · KV Store round trip](79-kv-store.json) in a disposable tenant.
Manual and triggered runs share keys. Run with no input. The original Auto
write creates `smoke.79` only if absent. Get uses **Full result** so Delete
can check `kv.revision` before removing the key. To try **Value only**, use
`myValue` as the Get result field so the Set revision remains in `kv`.
Check that `myValue` is the number `50`. An interrupted write expires
after 60 seconds. Repeat with Data type **Text** and plain `bar`; Get should
return the string `bar`. To check shared reads, stop after Set and preview
`{{ kv('smoke.79') }}` in another flow before expiry.

## Approval v2

Import [09 · Review a purchase request](fixtures/09-approval-v2.json) with versioned writes enabled.
Set the approver email to your own tenant account and run without input. Open **Approvals**.
Verify SKU `LAP-14-BLK` and customer `000742`, then choose **Request changes**. Enter a reason,
review the decision and confirm. Only **Return to buyer** should receive the response.
Check `decision.answers.reason` and `items[0].requestId` in its output. Repeat with **Approve**
and a cost center, **Reject** and a reason, or set a short custom timeout to test escalation.

## Decision models

Start `E2E_FIXTURE_PORT=18382 node admin-ui/e2e/fixture.mjs` at the repository root. Create an OpenAI-compatible
credential named `Decision fixture` with base URL `http://127.0.0.1:18382/v1` and
dummy key `fixture-only`. Run the worker on the same host with loopback access.
Import [63 · Filter spam](63-ai-yes-no.json) and [64 · Route a ticket](64-ai-decide.json).
Run both with no input. The first selects Review spam. The second selects Billing;
raise the minimum to 0.95 to reach the approval instead. Set the approver to your
account or wait for expiry. Stop the fixture and remove the test flows and credential.

## Code

With Code installed and versioned writes enabled, import [62 · Validate a bookmark ID](fixtures/62-code-bookmark.json).
Run with `[{"bookmark_id":1484}]`. Expect `id` to be `1484` and `url` to end in `/bookmarks/1484/`.
The flow only builds the URL. Try `1484.7` to see the validation error.

## Webhook array

Import [11 · Webhook v2 order list](fixtures/11-webhook-array-v2.json) on a versioned installation.
Select **Listen for test event** and POST `[{"id":7},{"id":9}]` as JSON to the one-use URL.
**Use raw data** is checked. Edit Fields maps two orders and Aggregate returns one response:
`{"items":[{"order":7,"index":0},{"order":9,"index":1}]}`.
To test with the checkbox off, change the order expression to `{{ $json.body.id }}` and listen again.

## Map Fields

After activating versioned nodes, import [49 · Normalize a contact](fixtures/49-map-fields-v2.json).
Run without input. Expect `{"contact":{"email":"ada@example.org"},"tags":["red","blue"],"customerId":"007"}`.
The original example below exercises unversioned behavior.

Run [50 · Data operations](50-data-operations.json) with no input. The two shops produce totals of 8 and 12. Expect one `east` group with median 10 and population standard deviation 2.

## Random values and ranges

Run [74 · Random values, ranges and hashes](74-random-values-and-ranges.json) with no input. Inspect **Random values, hashes and ranges** and run again: `id`, `eventId`, `code`, `roll` and `token` change, `digest` starts with `cb00753f`. **Pages** emits offsets 0, 100 and 200. **10% sample** sends 10 items to `true`; the split sends 70, 20 and 10 items to `0`, `1` and `fallback`.

## Link In and Link Out

Run [76 · Link In and Link Out](76-link-in-and-link-out.json) with no input. Expect **Rejected orders** to hold A-2 and then A-3, and **Notify purchasing** only A-2. Select **Out of stock** to see its two dashed connections. Set every `inStock` and `addressOk` to `true` in **Three orders** and run again: both checks send nothing to their Link Out, so all four link nodes and the steps after them are skipped.

Run [77 · Split a listing keyed by ID](77-split-object-entries.json) with no input. **One item per model** should emit two items: `levanto/sage-v1.4` with name `Sage 1.4`, then `liquid/d1` with name `Liquid d1`. Each has its key in `key`.

## Variables and stacks

Import [53 · Persistent cursor and temporary stack](53-variable-and-stack.json) as a new flow. Run twice without input. The first Pop finds JSON null at depth zero; the second recovers `1`. The last node reports `variable.value` of `1` then `2`. Open Flow settings → Variables → Test runs to inspect or delete `cursor`. The stack is private to each run.

## Markdown to HTML

Run [54 · Markdown to HTML](54-markdown-to-html.json) without input. Inspect `render.html` for a News heading, emphasized “today” and the link to `https://example.org/`. To test a different source, connect Start directly to the renderer, enter `{{ $json.body }}` and run with `{"body":"Hello **world**"}`.

## HTML email

Import [65 · Send an HTML email](65-html-email.json) on a versioned installation with exactly one
SMTP credential named `Node Smoke Tests · smtp fixture`. Use a local sink that never forwards mail and whose
TLS certificate the worker trusts. Run without input. Expect `code: 250` and a `messageId`. The received
message has a plain-text and an HTML version with a News heading, plus `news.txt` containing `Hello from Wormation`.

## MCP Tool Call

Start `E2E_FIXTURE_PORT=18382 node admin-ui/e2e/fixture.mjs` at the repository root. Create an MCP Server credential
named `Node Smoke Tests · MCP fixture` with the URL `http://127.0.0.1:18382/mcp` and no token. Import
[66 · MCP Tool Call](66-mcp-tool-call.json) and run it with no input. Expect one item with
`content[0].text` of `Ready to collect`. No model provider is needed.

## gRPC Request

Start `node admin-ui/e2e/grpc-fixture.mjs` at the repository root. Import [67 · gRPC Request](67-grpc-request.json)
and run it with no input. Expect `{"id": "7", "status": "ready"}`. To load the definition yourself, open the node and
choose **Load from server**, or upload [orders.proto](../../admin-ui/e2e/orders.proto).

## RabbitMQ publish and trigger

Start a disposable broker and create the queue:

```bash
docker run -d --name wormation-rabbitmq-fixture -p 127.0.0.1:18479:5672 rabbitmq:4
docker exec wormation-rabbitmq-fixture rabbitmqctl await_startup
echo '{"queues":[{"name":"wormation-node-fixture","vhost":"/","durable":true,"auto_delete":false,"arguments":{}}]}' \
  | docker exec -i wormation-rabbitmq-fixture rabbitmqctl import_definitions
```

Create a *RabbitMQ (AMQP 0.9.1)* credential named `Node Smoke Tests · RabbitMQ fixture` with host `127.0.0.1`,
port `18479`, username and password `guest`, and **Disable TLS**. Import [68 · RabbitMQ publish and trigger](68-rabbitmq.json)
and run it with no input. Expect the routing key and a message ID. Publish and activate the flow, and expect a second
run from the queue within ten seconds. Remove the broker with `docker rm -f wormation-rabbitmq-fixture`.

## FTP file exchange

Start a disposable server that serves an empty folder:

```bash
python3 -m venv /tmp/wormation-ftp && /tmp/wormation-ftp/bin/pip install pyftpdlib
mkdir -p /tmp/wormation-ftp/files
/tmp/wormation-ftp/bin/python -m pyftpdlib -i 127.0.0.1 -p 18480 -w -d /tmp/wormation-ftp/files -u fixture -P fixture-password
```

Create an *FTP / FTPS* credential named `Node Smoke Tests · FTP fixture` with host `127.0.0.1`, port `18480`, username
`fixture`, password `fixture-password` and Security **None**. Import [69 · FTP file exchange](69-ftp.json) and run it with
no input. Expect the row `{"sku": "PEN", "qty": "2"}` and an empty folder afterwards. Stop the server and remove
`/tmp/wormation-ftp`.

## LDAP search

Start a disposable OpenLDAP server from this directory:

```bash
docker run --rm --name wormation-ldap -p 127.0.0.1:18481:389 -v "$PWD/fixtures/70-ldap.sh:/start.sh:ro" debian:trixie-slim sh /start.sh
```

Create an *LDAP* credential named `Node Smoke Tests · LDAP fixture` with host `127.0.0.1`, port `18481`, Security
**None**, bind DN `cn=reader,dc=example,dc=test`, password `fixture-password` and base DN `dc=example,dc=test`. Import
[70 · LDAP person and groups](70-ldap.json) and run it with no input. Expect Zoë Müller and then the group `approvers`.
Press Ctrl+C to remove the server.

## SOAP Request

Start `node admin-ui/e2e/soap-fixture.mjs` at the repository root. Create an *HTTP Basic* credential named
`Node Smoke Tests · SOAP fixture` with origin `http://127.0.0.1:18482`, username `fixture` and password
`fixture-password`. Import [71 · SOAP Request](71-soap-request.json) and run it with no input. Expect order `7` with the
status `ready` and then `confirmed`.

## SSE trigger

Start `node admin-ui/e2e/sse-fixture.mjs` at the repository root. Import [72 · SSE trigger](72-sse-trigger.json), publish
and activate it. Expect one run per second with increasing order numbers. The fixture ends each connection after five
events, and the numbers must continue without a gap. Deactivate the flow afterwards.

For [75 · Oracle Database](75-oracle.json), enable `WORMATION_ENABLE_ORACLE_PREVIEW=true`
on the local worker. Use a trusted direct listener and select an Oracle Database
credential named `Node Smoke Tests · Oracle fixture`. Run without input and
expect one row with `TOTAL` equal to 42. The query only reads `DUAL`.

For local development, review the [Oracle Free Use Terms](https://www.oracle.com/downloads/licenses/oracle-free-use-terms.html).
If you accept them, run `ACCEPT_ORACLE_FREE=Y just test-oracle` to start a
disposable Oracle Free database and test TCP and verified TCPS. Add
`E2E_ORACLE=1` to exercise the editor and MCP with Playwright Chromium.
The image is proprietary and excluded from CI and default development.

For [73 · Microsoft SQL Server](73-sql-server.json), use any SQL Server you may access. SQL Server is proprietary
software. If you accept [Microsoft's licence terms](https://go.microsoft.com/fwlink/?linkid=857698), you can run it locally:

```sh
docker run -d --name wormation-mssql-fixture --platform linux/amd64 -p 127.0.0.1:18484:1433 \
  -e ACCEPT_EULA=Y -e MSSQL_PID=Developer -e MSSQL_SA_PASSWORD=Wormation-test1 \
  mcr.microsoft.com/mssql/server:2022-latest
```

Create a **Microsoft SQL Server** credential named `Node Smoke Tests · SQL Server fixture` with host `127.0.0.1`,
port `18484`, user `sa`, the password above and database `master`. Choose **Encrypt without verification**, because the
fixture has a self-signed certificate. Import and run the flow with no input. **Known schema** receives `dbo` and
**Missing schema** receives the empty name. Remove the container afterwards. `ACCEPT_EULA=Y just test-mssql` runs the
full tests against its own container.

## Network health

Run `E2E_VERSIONED=1 E2E_NETWORK=1 just test-e2e network.spec.ts` on a host with unprivileged ICMP. [57 · Network health](57-network-health.json) uses the isolated worker policy, local DNS on 18474 and a short-lived TLS and RDAP fixture on 18475. The certificate should reach Review renewal. Only a refused connection (`open: false`) reaches Confirmed closed; a timeout (`open: null`) does not.

## Database routing

[20 · Read-only fixtures](20-databases-redis-and-s3-read-only-fixtures.json) requires node behavior versions. PostgreSQL Row Exists checks two names against `pg_catalog.pg_namespace`. Known schema receives `pg_catalog` and Missing schema receives the empty name.

Run [51 · Nested loops and node groups](51-inline-loops-and-groups.json) with no input. The visual group prepares five orders. The outer loop runs two batches concurrently, then one final batch. The inner loop returns one order at a time. Expect five ordered rows in `done.items`.

With versioned writes and Loop v2 workers, import [59 · Process Internal Table pages](59-loop-pagination.json). Select a local table with 250 rows in `read` and run with `{}`. Expect three children (100, 100, 50) and one summary with `itemsProcessed: 250`. [60 · Poll a simulated job](60-loop-polling.json) needs no credentials. It increments `poll` once per iteration and returns `poll: 3` after two delays.

With Internal Table v3, import [62 · Row Exists](62-internal-table-row-exists.json).
Follow the note to test a mixed batch against duplicate active customers.

With Internal Table v4, import [78 · Import new orders in a loop](78-row-exists-filter-in-loop.json).
The loop skips orders that are already in the table. The second run returns no items.

### 61 · Calculate shipping and save orders

1. Run the [SQL fixture](fixtures/61-postgres-order-pagination.sql) once in an empty PostgreSQL demo database.
2. With versioned writes and Loop v2 workers, import [the order pagination flow](61-postgres-order-pagination.json). Map **Orders reader** to a PostgreSQL credential with `SELECT` on `public.orders`. Map **Processed orders writer** to a credential with `SELECT`, `INSERT` and `UPDATE` on `public.processed_orders` in the same database.
3. Run with `{}`. Each page calculates €5 shipping for orders below €100 and upserts the totals by order ID. Inspect the three iterations for 100, 100 and 50 rows.
4. The final query reports the entire destination table. Expect 250 orders, 119 with free shipping, €655 in shipping and €29,138.75 overall. Run again to verify that the row count stays at 250.

Run [49 · Map Fields](49-map-fields.json) with no input. Expect one item with `customerId` `"007"`, `email` `"a@b.test"` and `full_name` `"Ada L."`. The `legacy_note` field is omitted.

For the [database migration example](fixtures/49-mysql-to-postgres.json), bind `Source MySQL` and `Target PostgreSQL` to test databases. Create `shop.customers` with text fields `customer_id`, `email`, `given_name`, `family_name` and `public.contacts` with `"customerId" text PRIMARY KEY`, `email text`, `full_name text`, `created_at timestamptz DEFAULT now()`. Run twice with the same source data. Expect one contact per customer ID, with its original creation time.

## SSH editor fixture

For [52 · SSH](52-ssh.json), create **SSH (Password)** named `Node Smoke Tests · SSH fixture` for a disposable SSH/SFTP account. Verify and approve its fingerprint. Put `smoke.txt` in the account's writable home and ensure `smoke-copy.txt` is absent. Import and run once. Expect `pwd` to exit 0 and both files to match. Remove the copy before repeating.

## SSH Command loopback fixture

Set up the following before importing [`26-ssh-command-loopback.json`](26-ssh-command-loopback.json):

1. Use a loopback SSH test server reachable from the worker. In **Credentials**, create exactly one **SFTP** credential named `Node Smoke Tests · ssh-command fixture`. Enter the fixture host, port, username, password, and its actual SHA-256 host key fingerprint (`SHA256:…`). The bundle resolves the credential by type and exact name at import.
2. Add this entry to the operator's SSH approvals file. Replace the placeholders with your tenant ID, the new credential's ID, and the fixture's connection details. If needed, look up the IDs with `AuthService.GetCurrentUser` and `CredentialService.ListCredentials`.

   ```json
   [
     {
       "operation": "node-smoke-test-ssh",
       "tenantId": "<tenant UUID>",
       "credentialId": "<SFTP credential UUID>",
       "host": "127.0.0.1",
       "port": 18477,
       "username": "<fixture username>",
       "fingerprint": "<fixture SHA256 fingerprint>",
       "command": "printf 'ssh smoke stdout\\n'; printf 'ssh smoke stderr\\n' >&2; exit 7",
       "timeoutSeconds": 10
     }
   ]
   ```

3. Set `WORMATION_SSH_COMMANDS_FILE` to the approvals file's path and restart the server and worker so both load it. For local `just dev`, set it in the repository's `.env`. For containers, set it in both service environments to the path of the mounted file inside the containers.
4. Import the bundle and execute it with no input. The SSH node should succeed and emit `exitCode: 7`, `stdout: "ssh smoke stdout\n"`, and `stderr: "ssh smoke stderr\n"`.

If import reports `configure exactly one "sftp" credential`, check the credential's type and name in the current tenant. If it reports that SSH Command requires operator approvals, check that the server loaded a non-empty `WORMATION_SSH_COMMANDS_FILE` at startup.

## Vector Store fixture

1. Use a test PostgreSQL server with pgvector installed. In the Wormation database, run `CREATE EXTENSION IF NOT EXISTS vector;`. Set `WORMATION_ENABLE_VECTOR_STORE=true` on both the server and worker, then restart them.
2. Import [`47-vector-store.json`](47-vector-store.json) and run it with no input. It upserts one synthetic vector with ID `compass` in the tenant's `node-smoke-test-vectors` collection, then searches using the same vector. It needs no model provider or credentials.
3. Check that the **Find the exact match** node returns one item with one match: `id: "compass"`, `distance: 0`, `rank: 1`, and `metadata: {"title":"Compass"}`. Running it again should return the same result.

## Call Package Entry fixture

1. In a test tenant, open **Library → Import package** and select [`48-echo.wormation-package.json`](fixtures/48-echo.wormation-package.json). Preview and install the `node-smoke-tests/echo` release `1.0.0` in the `default` environment. It needs no credentials or environment variables.
2. In the same tenant, import [`48-call-package-entry.json`](48-call-package-entry.json) as a flow bundle. The Call Package Entry node pins the exact release, so install the supplied package before importing the flow.
3. Run the imported flow with no input. The call node should return `{"message":"Hello from the caller!","packageEcho":true}` on `main`, and **Child Runs** should show one successful run of **Echo message**.
