import type { GuideArticle } from '../topics'

export default {
  intro: 'Use Library to find reusable flow packages and their installed releases. Editors can also prepare drafts and publish new releases.',
  sections: [
    {
      title: 'Browse Packages',
      id: 'packages',
      steps: [
        'Open Packages and use Search library. Packages are grouped by the first part of their name. Select a package to see its release history. The latest available release opens with a diagram of each entry point: input fields lead in on the left, output fields lead out on the right. Solid lines mark required fields and dashed lines optional ones.',
        'When you configure a Call Package Entry node, choose the package, exact release, and entry point. Publishing a newer release does not change callers pinned to an earlier one.',
        'Select Hide unused versions to keep the newest version, the latest available release and versions used by drafts, published flows, other packages or unfinished runs. Show all brings back older versions. This filter never deletes anything.',
        'To fix the latest available version, choose its Edit button, for example Edit v2. For an older version, choose Edit deployed version in its history menu. Both paths preserve pending edits in the shared draft.',
        'For a new version, confirm Create new draft to start from the current deployment, or Prepare new release to use the shared draft, including edits from other authors. Cancel keeps you in Library. The Edit shortcut opens the draft for a fix to the selected deployment.',
        'With no draft, choose Create draft from release in history to start from a specific version. Even a deprecated version can supply a draft. If all versions are deprecated, choose the source in history.',
        'Choose View details on another version to see its fields and deployments. Open Input JSON schema or Output JSON schema for the exact definition. Review restore lets you check an earlier deployment and restore it for future calls. Pending draft edits stay intact.',
        'Use Import package to preview a package file and select local credentials. Export release downloads the original release, excluding local updates.',
      ],
      figures: [{
        file: 'library-releases.png',
        width: 958,
        height: 415,
        alt: 'Release history with Hide unused versions selected, one hidden version and v2 open with a diagram of its entry point.',
        caption: 'Show all brings back older versions. The latest version is already open.',
      }],
    },
    {
      title: 'Find out what prevents release deletion',
      steps: [
        'In Packages, expand the package. As an editor, open the version’s actions menu and choose Show dependencies. Delete release opens the same review if anything still uses the version.',
        'Select a group to see the affected packages, drafts, saved revisions or runs. Open a flow or execution by name. For package runs, check the deployment, date, status and run ID. Called by opens the parent execution when it is still available.',
        'Caller runs belong to other workflows. Review their history separately. Changing a draft does not remove its saved revisions or old executions.',
        'To remove package history as a tenant administrator, choose Completed runs. Review every run on the page, including recent ones. Choose Clean up, check the version and count, then choose Delete permanently or Cancel. Repeat for each page of up to 20 runs.',
        'Choose Refresh to check for remaining references. Once they are gone, close the review, deprecate the release if needed and choose Delete release. Confirm separately.',
      ],
      paragraphs: ['Cleanup overrides retention for the listed runs. It permanently removes their inputs, outputs, logs and retry options. Active runs and caller runs remain. Statistics stay available until the release and its installed flows are deleted.'],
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
        height: 343,
        alt: 'Library with the Drafts tab selected beside Packages and an Order checks draft listed.',
        caption: 'Switch between installed Packages and editable Drafts. Open draft takes you to the package editor.',
      }],
    },
  ],
} satisfies GuideArticle
