import type { GuideArticle } from '../topics'

export default {
  intro: 'Open Admin settings → Environments to look up non-secret variables and move workflow drafts between installations or tenants as bundles.',
  sections: [
    { title: 'Look up a variable', paragraphs: ['Choose an environment to see the values available to expressions such as $vars.base_url. The same name can have different values in each environment. Store secrets under Credentials.'] },
    { title: 'Create or protect an environment', steps: ['As a tenant admin or owner, select New environment. Select Protected to restrict changes to admins and owners. New environments otherwise allow editor writes. Upgrades and older backups preserve admin-only writes, including for default.', 'Select an existing environment to toggle Protected. This immediately stops editor changes and leaves values readable. Use Variables in the main menu for everyday edits. Changes affect future runs. Queued and running executions keep their original values.'] },
    { title: 'Manage tenant variables', paragraphs: ['Tenant administrators and owners can select Variables below the table to manage values shared across workflows. These can change during a run. Test and Live runs have separate values.'] },
    { title: 'Move drafts with a bundle', steps: ['Only tenant admins and owners can transfer bundles. For Export bundle, select flows or leave the list empty for all drafts. Include variables to export the chosen source environment’s non-secret values.', 'Export published flows downloads all published versions without variables, regardless of the draft selection.', 'For Import bundle, choose a target environment and a bundle JSON file. All imports create inactive drafts. Imported variables keep the target’s protection policy.'] },
  ],
} satisfies GuideArticle
