import type { GuideArticle } from '../topics'

export default {
  intro: 'Open Variables to look up or change non-secret values for the active tenant. Use Credentials for secrets.',
  sections: [
    { title: 'Choose an environment', paragraphs: ['Search by environment name and select a result. The URL keeps your selection. In a flow, $vars.service_url reads service_url from its assigned environment, or default if none is assigned.'] },
    { title: 'Change a variable', steps: ['Editors, admins and owners can change values in registered, unprotected environments. Select Add variable or Edit, enter a JSON value such as "west" or 42 and save.', 'Use Remove to delete a key. Changes affect future runs, including published flows. Queued and running executions keep their original values.'] },
    { title: 'Read-only values', paragraphs: ['A lock marks a protected environment. Editors can read every value, but only tenant admins and owners can change keys there. A name referenced only by a flow or setting needs registration under Admin settings → Environments first.', 'Older environment bookmarks take editors here and admins to Environments. Existing environments, including default, start protected on upgrade.'] },
    { title: 'Delegate edits', paragraphs: ['Grant environment-variables:write for editor-level changes. Reading values requires flows:write. For MCP OAuth, approve set_environment_variable as well. A protected write requires admin scope and a current tenant admin or owner role.'] },
  ],
} satisfies GuideArticle
