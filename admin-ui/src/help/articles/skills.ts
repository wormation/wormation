import type { GuideArticle } from '../topics'

export default {
  intro: 'Open AI → Skills to manage the procedures shared by agents in this tenant.',
  sections: [
    { title: 'Find a skill', paragraphs: [
      'Select a folder to open it. Search matches names, when to use the skill and folder paths. It covers all folders from the top level, or the open folder with its subfolders. Choose Flat list to see every skill with its folder.',
      'Each row shows the latest published revision, whether the draft has changed and how many flows use a revision. Select the skill name to compare revisions or see which nodes use them. Use the breadcrumb above the editor to return to the folder or your filtered list.',
    ] },
    { title: 'Organize skills in folders', steps: [
      'Choose New folder. It is created inside the folder you have open. New skill also places the skill there.',
      'Drag a skill or folder onto another folder, or onto a name in the path above the list. You can also open the three-dot menu and choose Move to folder for a skill or Edit folder for a folder.',
      'To delete a folder, first move everything out. Archived skills stay in their folder and also count. Select Archived to find them.',
    ], paragraphs: ['Moving a skill does not change its revisions or the agents that use it.'] },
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
