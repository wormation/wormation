import type { GuideArticle } from '../topics'

export default {
  intro: 'Edit a shared package draft. Saving or testing the draft leaves existing callers unchanged.',
  sections: [
    { title: 'Build and test the package', steps: ['Select the icon beside the title to choose another icon or emoji, or return to the default package icon. Save the draft to show it in Library. Publish a new release to include it in exports. After returning to the default icon, a released icon stays in Library until you publish or update.', 'Add or open a member flow and save its draft in the flow editor. Organize members in folders if the package has several flows.', 'Configure public entry points so callers know which inputs to send and which result fields they will get back.', 'Test a saved member directly from the package draft. Private members can be tested even if you have not exposed them as entry points.'] },
    {
      title: 'Update a deployed version',
      steps: [
        'Choose Save package draft, then Release options and Review release. Check the version and changes under Update.',
        'If the shared draft started from a different or unknown deployment, choose Compare this draft to review it against your selected version.',
        'Review the environment and credentials. Use Change to override a saved connection, then Review binding changes. Draft tests have their own settings.',
        'Confirm Update to apply the change to future calls in this tenant. Calls already dispatched finish on the previous deployment. If an entry point changed, publish a new release instead.',
      ],
      figures: [{
        file: 'package-update.png',
        width: 1054,
        height: 281,
        alt: 'Update v2 review showing the edited Round totals flow, the default environment and two saved credentials.',
        caption: 'Check the destination and connections before confirming Update v2.',
      }],
    },
    {
      title: 'Publish a new release',
      steps: [
        'Confirm Create new draft or Prepare new release in Packages. Preparing new release keeps your review focused on publication, even after editing or testing a member. Other editors keep their own targets.',
        'Save your changes and choose Review release. Check the next version and the suggested credentials under New release. Keep your saved connections or choose Change.',
        'Choose Publish with the version shown in the review. Existing callers stay pinned to their selected release.',
      ],
    },
    {
      title: 'Discard a shared draft',
      steps: [
        'To resume later, save and return to Library. To abandon the draft, choose Discard draft and check the package name and counts.',
        'Keep draft or Escape preserves your edits. Confirming permanently deletes the saved draft and its member flows for everyone in this tenant and drops your unsaved changes. Copied source flows, releases, deployments and running tests remain available.',
        'If the draft changed, save a copy of any local edits you need before reloading. Check the latest draft before confirming again.',
        'In release history, choose Create draft from release to start again. For an unpublished package, use New package in Drafts.',
      ],
    },
  ],
} satisfies GuideArticle
