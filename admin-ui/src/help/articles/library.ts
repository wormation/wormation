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
        'To fix the latest available version, choose its Edit button, for example Edit v2. For an older version, choose Edit deployed version in its history menu. Both paths preserve pending edits in the shared draft.',
        'For a new version, confirm Create new draft to start from the current deployment, or Prepare new release to use the shared draft, including edits from other authors. Cancel keeps you in Library. The Edit shortcut opens the draft for a fix to the selected deployment.',
        'With no draft, choose Create draft from release in history to start from a specific version. Even a deprecated version can supply a draft. If all versions are deprecated, choose the source in history.',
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
        'In Drafts, choose Open draft to resume without a prompt or New package to start a first draft. If a release is available, its Edit button selects that version for review.',
        'Review and publish from the package draft page. The new release appears under Packages while the draft remains editable.',
        'To start over, open the draft and choose Discard draft. Confirm only if all editors in this tenant can lose the draft and its member flows. You can then choose a source in release history or reuse an unpublished name with New package.',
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
