import type { GuideArticle } from '../topics'

export default {
  intro: 'See the workers that report to this installation and whether they are available to process workflows.',
  sections: [
    { title: 'Pause workflow claims', paragraphs: ['Check the instance ID when workers share a name. Pause lets claimed work drain while other workers can pick up new runs. Wait for a fresh Paused report before maintenance. Replacing the process removes its individual pause.', 'Pause all applies across tenants, including new workers. Requests can still queue and callers may time out. Resume all clears every individual pause. Choose End global pause only to keep individual pauses. Upgrade every worker, including embedded workers, before using these controls.'] },
    { title: 'Check worker status', steps: ['Use Refresh, then compare the reported workers and their last heartbeat times.', 'If a worker is stale or missing and runs remain queued, check the worker process and its connection to the installation. Use System overview to check for broader problems.', 'For a Backend mismatch, compare the queue namespace and execution store with the server configuration. Drain the affected worker before restarting it with matching settings. Older workers may show Not reported.'] },
  ],
} satisfies GuideArticle
