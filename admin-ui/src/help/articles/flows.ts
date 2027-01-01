import type { GuideArticle } from '../topics'

export default {
  intro: 'Find and organize workflows in the current tenant, or start building a new one.',
  sections: [
    {
      title: 'Create or import a flow',
      steps: [
        'Select New flow to open an editor with a Start node. Open an existing flow by selecting its name.',
        'Use Import JSON for one flow. Tenant admins and owners import bundles under Admin settings → Environments. Review imported drafts before publishing or activating them.',
        'If a bundle credential has no unique match by name and type, the draft opens with a warning on the affected node. Double-click the node and choose or create a credential, then save the draft.',
      ],
    },
    {
      title: 'Find and organize flows',
      paragraphs: [
        'In Folders, open a folder by selecting its name. You see its immediate subfolders and flows. Use the path above the table to go back up, or use browser Back and Forward. At the top level, Flows shows unfiled flows below the folders.',
        'New flow and New folder use the current folder. You can also find these actions in Quick menu (Ctrl+K or ⌘+K on macOS).',
        'Use the menu in a folder row or beside the current folder name to rename, move or delete the folder. Delete folder is disabled until the folder is empty. Archived flows still belong to their folder. To keep them, restore them from Archive and move them elsewhere.',
        'Select Include subfolders to see flows from nested folders alongside their paths. At the top level, this shows flows from every folder. Clear the checkbox to see only flows stored at the current level.',
        'Wormation remembers your Include subfolders choice for this tenant across Folders and Flat list, even after you clear filters. A link that specifies the setting takes precedence.',
        'Search by flow name, tag or folder path. Searches and filters include subfolders by default unless you turn that option off. Save view remembers the folder, filters and checkbox setting.',
        'Choose Flat list for a combined list with folder paths. Use Filter by folder to narrow it to a branch or to Unfiled.',
        'In both Folders and Flat list, the icon next to a flow name identifies the flow. Expand its sub-flow links to see the other flows it calls.',
        'Select a tag in the Tags column to filter the list. When a flow has more tags than shown, open its + count to see and select the rest.',
        'Drag a flow or folder by its grip onto a child folder or a parent in the path. Drop on Flows to move to the top level. To move several flows or choose a destination elsewhere, select the flows and choose Move to folder. Choose Archive to find flows taken out of normal use.',
      ],
    },
    {
      title: 'Choose a flow icon',
      steps: [
        'If you can edit flows, open a standalone flow’s row actions and choose Edit icon.',
        'Choose Icons or Emoji, then open All topics and type to find a topic. You can also search for a symbol directly. Choose Default flow icon to reset it.',
        'Choose Save. The icon appears in Flows and in the editor header immediately; you do not need to publish the flow.',
      ],
    },
    {
      title: 'Check your flows',
      paragraphs: [
        'Choose Overview next to Archive and open Webhooks to see every live webhook URL and whether it is protected.',
        'Open Schedules to compare upcoming starts on a timeline or calendar. Operators also see recorded runs and can select a failure to inspect the execution.',
        'Open Node updates to find outdated nodes in drafts and published flows. Use the Built-in upgrade assistant to review and save several drafts together. Publish each tested draft separately.',
        'Open Data Flow Map to see which systems your published flows use and follow the paths between steps.',
        'Operators and higher roles can open Health in the same overview to check published versions, triggers, dependencies, and recent production activity, including for inactive flows.',
        'Tenant admins and owners can export published versions under Admin settings → Environments.',
      ],
    },
  ],
} satisfies GuideArticle
