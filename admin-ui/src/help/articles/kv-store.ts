import type { GuideArticle } from '../topics'

export default {
  intro: 'Open KV to manage small JSON values shared by flows in the Key-Value Store. Keep secrets in Credentials. Values can appear in run history and outgoing requests.',
  sections: [
    { title: 'Share a setting', steps: ['Choose Test runs for manual runs and previews or Live runs for triggers. Each has separate values. Child flows inherit the mode.', 'Choose New key, enter orders.pageSize, choose Number and enter 50. Save, then choose Copy expression and paste it into a workflow field.', 'Use {{ kv(\'orders.pageSize\') ?? 25 }} for a fallback. Missing, expired and null values all use the fallback. Each node reads current values when it starts.'] },
    { title: 'Manage values', paragraphs: ['Search by prefix, open a key to edit it or confirm deletion. An edit keeps the original expiry unless you change it. Reload if another writer changed the key. Editors can write; viewers can inspect values.'] },
    { title: 'Work with items', paragraphs: ['Choose KV Store → Get for a computed key such as product:{{ $json.id }}. Check $json.kv.found to distinguish a stored null from a miss. Set replaces both value and expiry. Delete reports whether it removed a key. Process up to 100 items per batch, using distinct keys for writes.'] },
    { title: 'Check a key', paragraphs: ['Key Exists routes each unchanged item to true or false. Expired and missing keys go to false. A key with a null value still exists. Choose Output → Filter to keep only items with present keys or only items with missing keys.'] },
  ],
} satisfies GuideArticle
