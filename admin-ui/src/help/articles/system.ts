import type { GuideArticle } from '../topics'

export default {
  intro: 'Check the health of the installation and see configuration or database issues that may need attention.',
  sections: [
    { title: 'Review updates', paragraphs: ['Compare the running version with the latest release. Check now refreshes the shared update status. Select View changelog to review security fixes and other changes before upgrading. A warning with a previous result date means the last check failed.'] },
    { title: 'Review health and configuration', steps: ['Start with the configuration checks. Read the details of an unhealthy check for the affected component and any suggested next step.', 'Use Refresh after changing a setting or when you need an up-to-date view. Check Workers if executions remain queued, and Deployment environment if a server setting looks wrong.'] },
    { title: 'Check queue delivery', paragraphs: ['Queue & execution shows the task queue, event bus and execution store. Ready runs can start now. Pending dispatches have not been acknowledged by the broker and can include scheduled work. If the count keeps growing, check connectivity and open Workers to compare backend settings.'] },
    { title: 'Interpret the figures', paragraphs: ['System overview is an installation-wide snapshot. Database statistics can reset, so consider the displayed reset time when comparing counters.', 'Loaded plugins counts the compiled plugins of all tenants on the server that answered. The limit rises to fit the plugins that are loaded together, up to 128. Compiled code is part of the server process, but the operating system may keep only some of it in physical memory, so do not add it to Memory usage.'] },
  ],
} satisfies GuideArticle
