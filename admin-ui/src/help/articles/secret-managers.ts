import type { GuideArticle } from '../topics'

export default {
  intro: 'Configure 1Password Connect, OpenBao or HashiCorp Vault once per tenant. Workers read the current value for each test and run.',
  sections: [{ title: 'Use 1Password Connect', steps: [
    'Use a synced Connect server and a Connect access token with read permission for the required vault. Enter the HTTPS origin. Ask the operator to approve private origins on every worker.',
    'Copy the vault and item IDs from the private item link (v and i) and the field id from 1Password CLI item JSON. Choose Check known field or save as Untested. No value is shown.',
    'In a credential or OAuth app, choose the manager, enter the IDs and a reusable label, then Check & use. Save the parent to approve the reference. After rotation wait for sync and recheck. For denied reads check grants or replace the token. Incoming webhook credentials can bind the same approved reference; requests fail closed with 503 until a worker refreshes the verifier.',
  ] }, { title: 'Connect OpenBao or Vault', steps: [
    'Select Add secret manager. Enter an HTTPS server URL and a scoped token or reusable AppRole login. Adjust the mounts under Advanced.',
    'Test connection checks authentication. If token lookup is denied, expand Check a known secret and enter a relative path and key before testing again.',
    'Save, then test the saved connection to record its status. For private servers, ask your operator to allow the exact origin on all workers.',
  ] }, { title: 'Use or remove a key', paragraphs: [
    'Select Secret manager in a credential or OAuth app. Choose an existing label or enter a path such as orders/api and key such as token. Check & use confirms access without revealing the value. Saving publishes the reference to tenant admins.',
    'Rebind consumers before removing a reference. Remove all references before deleting the manager. Neither action deletes vault data.',
  ] }],
} satisfies GuideArticle
