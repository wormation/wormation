import type { GuideArticle } from '../topics'

export default {
  intro: 'Open AI → Skills to manage the procedures shared by agents in this tenant.',
  sections: [
    { title: 'Find a skill', paragraphs: [
      'Search by name or by when to use the skill. Each row shows the latest published revision, whether the draft has changed and how many flows use a revision. Open a row to compare revisions or see which nodes use them.',
    ] },
    { title: 'Retire or restore a skill', paragraphs: [
      'Archive a skill to hide it from new selections. Agents that already use a published revision can still run. Select Archived to find it again, then choose Restore to make it available.',
    ] },
  ],
} satisfies GuideArticle
