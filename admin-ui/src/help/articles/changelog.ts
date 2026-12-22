import type { GuideArticle } from '../topics'

export default {
  intro: 'Installation administrators can review the release notes included with the running server.',
  sections: [
    { title: 'Review available updates', paragraphs: ['The header counts published Wormation server releases. Stable builds skip prereleases and the count excludes yanked releases. A Security badge highlights a Security section, advisory ID or vulnerability term. If notes are unavailable, check again before upgrading. Compare appears when both release tags are confirmed.', 'The server checks hourly by default. A visible tab reads the shared result every five minutes. Check now reuses results for 30 seconds and never installs software. If a check fails, the last successful results for the same sources stay visible.', 'For air-gapped servers set WORMATION_UPDATE_CHECK_ENABLED=false or mirror both the changelog (WORMATION_UPDATE_CHECK_URL) and the GitHub release list (WORMATION_UPDATE_RELEASES_URL).'] },
    { title: 'Check the installed release', steps: ['Open Admin settings → Installation → Changelog. Compare the version and short build revision with your deployment.', 'Find the Installed badge. Only that release and earlier versions are included. Yanked means the publisher withdrew a release.'] },
    { title: 'Find changes', paragraphs: ['Select a category or search by version, heading or change text. Select All and clear the search to restore the full history. If the installed version has no entry, earlier notes may still be available.'] },
  ],
} satisfies GuideArticle
