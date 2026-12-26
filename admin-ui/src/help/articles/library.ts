import type { GuideArticle } from '../topics'

export default {
  intro: 'Use Library to find reusable flow packages and their installed releases. Editors can also prepare drafts and publish new releases.',
  sections: [
    {
      title: 'Browse Packages',
      id: 'packages',
      steps: [
        'Open Packages and use Search library. Select the package to see its release history.',
        'When you configure a Call Package Entry node, choose the package, exact release, and entry point. Publishing a newer release does not change callers pinned to an earlier one.',
        'Select Hide unused versions to keep the newest version, the latest available release and versions used by drafts, published flows, other packages or unfinished runs. Show all brings back older versions. This filter never deletes anything.',
        'Choose Edit deployed version on a package row to target the latest available release. To edit an older release, choose the same action from its menu in release history. Both options preserve pending edits in the shared draft.',
        'Choose View details to see deployments. Review restore lets you check an earlier deployment and restore it for future calls. Pending draft edits stay intact.',
        'Use Import package to preview a package file and select local credentials. Export release downloads the original release, excluding local updates.',
      ],
      figures: [{
        file: 'library-releases.png',
        width: 1014,
        height: 140,
        alt: 'Release history with Hide unused versions selected, one hidden version and v2 still visible.',
        caption: 'Show all brings back older versions. Open View details to see deployments for a version.',
      }],
    },
    {
      title: 'Work with Drafts',
      id: 'drafts',
      steps: [
        'Open Drafts to see editable packages. Use Open draft to edit one, or use New package to start a new draft.',
        'If a non-deprecated release is available, Edit deployed version opens the shared draft with the latest available release selected for review.',
        'Review and publish from the package draft page. The new release appears under Packages while the draft remains editable.',
      ],
      figures: [{
        file: 'library-drafts.png',
        width: 640,
        height: 295,
        alt: 'Library with the Drafts tab selected beside Packages and an Order checks draft listed.',
        caption: 'Switch between installed Packages and editable Drafts. Open draft takes you to the package editor.',
      }],
    },
  ],
} satisfies GuideArticle
