import type { GuideArticle } from '../topics'

export default {
  intro: 'Open AI → Skills to manage the procedures shared by agents in this tenant.',
  sections: [
    { title: 'Find a skill', paragraphs: [
      'Search by name or by when to use the skill. Each row shows the latest published revision, whether the draft has changed and how many flows use a revision. Select the skill name to compare revisions or see which nodes use them. Select Skills above the editor to return to your filtered list.',
    ] },
    { title: 'Retire or restore a skill', paragraphs: [
      'Open the three-dot menu beside a skill and choose Archive to hide it from new selections. Agents that already use a published revision can still run. Select Archived to find it again, then choose Restore from the same menu.',
    ] },
    { title: 'Move a flow or package to another tenant', steps: [
      'Export the flow or package. Its file includes the instructions and tool purposes of each pinned revision. Include sub-flows used as tools in the same flow bundle.',
      'Review the skills on import. Identical revisions are reused. For a name conflict, choose a local revision with matching tool aliases or give the incoming skill a new name.',
      'Confirm to publish the new skills and import the flows together. Check the destination credentials and Preview policies before running.',
    ] },
  ],
} satisfies GuideArticle
