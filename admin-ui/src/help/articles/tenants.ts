import { cliReference, type GuideArticle } from '../topics'

export default {
  intro: 'Find tenants on this installation and create a separate workspace for another team.',
  sections: [
    { title: 'Permanently delete a tenant', steps: ['Switch to another tenant. Select Delete tenant and check the UUID, counts and dependencies. The default tenant and installation sign-in tenants are protected.', 'Prepare deletion pauses writes. A fresh backup is required unless both credentials and flows are empty. With no backup, tables and settings are lost permanently.', 'Check the receipt or skip warning. Type the exact slug and click Permanently delete tenant within ten minutes, or cancel to resume writes. Return to Tenants to resume pending preparation.'] },
    { title: 'Back up a tenant', steps: ['Finish pending runs and pause external sources. Select Back up next to the tenant. Writes pause while the server saves and verifies the file.', 'Download the encrypted backup within seven days. Keep the matching recovery key and worker credential keys separately.'] },
    { title: 'Restore from file', steps: ['Select Restore from file and choose a backup from the same release. Review its source, counts and keys.', 'Choose an unused slug. Validate the destination and select Restore as new tenant. You become the initial owner.', 'Check outstanding worker keys, memberships, plugin grants and external connections. Type the new slug to enable execution. Test before republishing triggers.'] },
    { title: 'Find or create a tenant', steps: ['Filter by name, slug, description or tag.', 'Enter a name and a permanent slug. Optionally add a description, comma-separated tags and an icon. Select Create tenant. To upload a logo, open Tenant profile in the new workspace.'] },
    { title: 'Work in the right tenant', paragraphs: ['Tenant workflows, credentials, tables, and other resources are separate. Use the tenant switcher for tenants you belong to. Manage a tenant’s membership from Team after selecting it.'] },
    { title: 'Manage tenants from a terminal', paragraphs: ['Use wormationctl tenant list or tenant create with your local sign-in email. Listing all tenants and creating a tenant require installation administrator access.'], links: [cliReference] },
  ],
} satisfies GuideArticle
