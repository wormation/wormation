import type { GuideArticle } from '../topics'

export default {
  intro: 'In Flows, select Overview and open Node updates to see which flows contain nodes with a newer version. Outdated nodes keep working until you update them.',
  sections: [
    {
      id: 'states',
      title: 'What the list shows',
      paragraphs: [
        'Each flow is followed by its outdated nodes, with the current and the available version. Inactive flows and flows that were never published are included.',
        'Update available means that the draft contains the older version. Draft and published means that the published version contains an older version of this node, too.',
        'Publish to apply means that the draft no longer contains the older version, but the published version still does.',
      ],
    },
    {
      id: 'update',
      title: 'Update a node',
      steps: [
        'Search for a flow or node, or filter by Update available, Publish to apply, Built-in or Plugin.',
        'Select Review update. The flow opens with the node selected. You need permission to edit flows.',
        'For a built-in node, choose Preview upgrade. For a plugin node, choose Switch draft to with the newer version. Check the changes and apply them to the draft.',
        'Test the flow and publish it. After you select Refresh, the node is no longer listed.',
      ],
    },
    {
      id: 'built-in-upgrades',
      title: 'Upgrade built-in nodes across flows',
      steps: [
        'Close any editors for the drafts you want to change. Search by flow, node or type to narrow the list, then select Built-in upgrade assistant.',
        'Select individual nodes, a draft, or Select all shown. Each page covers up to 25 drafts. You can upgrade up to 100 nodes in each draft at a time.',
        'Choose Prepare migrations. Check the version and behavior changes, especially changes to output data. This step saves nothing. If a draft is skipped, open it to fix the issue or choose Change selection and review again.',
        'Choose Apply to selected drafts to save one revision per ready draft. Stop after this draft leaves earlier saves in place. Check again reloads the remaining updates.',
        'Open each saved draft, test downstream steps and publish when ready. To undo an upgrade, restore the previous draft in Versions.',
      ],
    },
    {
      id: 'blocked',
      title: 'If an update needs more work',
      paragraphs: [
        'A newer version may require different settings or credentials. A missing connected port can also block an upgrade.',
        'If someone edits a draft during review, check its current revision and prepare the migration again. Other ready drafts can still be saved.',
      ],
    },
    {
      id: 'not-listed',
      title: 'What is not listed',
      paragraphs: [
        'A plugin version is listed only after an administrator installs and enables it. Pre-release versions are not suggested.',
        'A new version of a built-in node is listed once all running workers support it. No built-in updates are listed while no worker is running.',
        'Archived flows, package drafts and removed built-in nodes are not listed.',
      ],
    },
  ],
} satisfies GuideArticle
