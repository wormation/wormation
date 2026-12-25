import type { GuideArticle } from '../topics'

export default {
  intro: 'Use the header and account menu to change your working context and personal appearance.',
  sections: [
    { title: 'Move between areas', paragraphs: ['Select an area in the header. Lines separate areas for building flows, checking runs, working with data and configuring connections. Icons appear when there is enough room. In a narrow window, select Open navigation to see the same areas and your account pages.'] },
    { title: 'Check your account', paragraphs: ['Open My profile from the account menu to check your email, active tenant and role, or copy the MCP server URL for a coding agent.'] },
    { title: 'Compare workspaces', paragraphs: ['Choose All tenants in the tenant switcher to compare logos, roles and tags. Tenants marked SSO required need a new sign-in through your organization.'] },
    {
      title: 'Open the Quick menu',
      paragraphs: [
        'Select Quick menu in the header or press Ctrl+K (⌘+K on macOS). The menu starts with actions for the current page and shortcuts to other pages. Use the arrow keys to select an action, Enter to open it, and Escape to close the menu.',
        'Type to filter actions and find flows, folders, installed packages, package drafts, tables, or credentials in the active tenant. Paste a full run ID to find an execution. Use the resource-kind filter to narrow results. The menu shows only resources you have permission to open.',
      ],
    },
    { title: 'Switch tenants', paragraphs: ['If you belong to several tenants, choose Switch tenant in the Quick menu and select another tenant. You can also use the existing header or account-menu switcher. Wormation opens Flows in the new tenant. Save edits before switching.'] },
    {
      title: 'Change your theme or sign out',
      paragraphs: [
        'Choose Appearance in the account menu. Set Mode to Light, Dark or System. Selecting a light or dark scheme previews it in this tab without changing your chosen mode.',
        'Choose Corner radius to preview square or rounded corners. Choose Platform default for any setting you want to follow the installation. Reset to defaults selects System mode and follows the installation for both schemes and corners. It also sets Node list density to Comfortable.',
        'Set Node list density to Compact to see more nodes at once in the flow editor. The node palette and quick-add popup then use one line per node. Point to a node to read its description.',
        'Select Save changes to keep your choices in this browser. Cancel or close the dialog to discard the preview. Choose Log out from the account menu to end the current session.',
      ],
    },
  ],
} satisfies GuideArticle
