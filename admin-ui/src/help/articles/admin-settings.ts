import type { GuideArticle } from '../topics'

export default {
  intro: 'Open Admin settings from the account menu to manage settings for the active tenant or for the whole installation.',
  sections: [
    { title: 'Manage shared values', paragraphs: ['Tenant administrators and owners can open Environments → Variables. Test runs and Live runs store separate values. Tenant variables can change immediately and are shared across workflows. Select a row to inspect, edit or delete it. Use credentials for secrets.'] },
    { title: 'Check for updates', paragraphs: ['Installation administrators see the number of published server updates in the header and beside Changelog. The server checks hourly by default. Visible tabs refresh the count every five minutes. Open System overview or Changelog and select Check now for a manual check. Follow Security badges to the affected entries. Plugin updates are separate. For air-gapped installations, set WORMATION_UPDATE_CHECK_ENABLED=false on each server or mirror both the changelog and the release list.'] },
    { title: 'Identify your tenant', paragraphs: ['Use Tenant profile to set the default time zone for new flows and edit the active tenant’s name, description, tags, icon and logo. The slug stays fixed.'] },
    { title: 'Find the right section', paragraphs: ['On a narrow display select Admin settings to show the section list. Under Current tenant, open Environments to create and protect environments, edit values or move flow bundles.'] },
    { title: 'Understand what you can see', paragraphs: ['Editors can use Variables in the main menu. Tenant administrators and owners see all tenant settings. Installation administrators see installation-wide sections such as Authentication, System overview, Changelog, Workers, and Tenants. The menu shows only the sections you can open. Check the active tenant before changing tenant settings.'] },
  ],
} satisfies GuideArticle
