import type { GuideArticle } from '../topics'

export default {
  intro: 'Installation administrators choose which private networks installed plugins can reach in each tenant. Plugins still need their usual destination and credential permissions.',
  sections: [
    { title: 'Check private access for HTTP Request nodes', paragraphs: [
      'A warning means at least one online worker allows HTTP Request nodes to reach internal services. This applies to every tenant that worker serves. The installed plugin allowlist cannot grant or restrict access for HTTP Request nodes.',
      'Set WORMATION_HTTP_ALLOW_PRIVATE_NETWORKS=false on every worker to block private addresses. Restart the affected workers or recreate their containers, then select Reload. If the status is unconfirmed, check that workers are online and running a version that reports this setting.',
    ] },
    { title: 'Allow an address or subnet', steps: [
      'Choose a tenant and select Add range. Enter a single address like 192.168.110.26 or an entire subnet like 192.168.110.0/24.',
      'Add an optional description. Select Save range. Enabled entries apply to all installed plugins, including future versions.',
      'Test the credential and run the node. Workers need working DNS and a trusted TLS certificate for the destination. The ranges also apply when a connection signs in at its own Service URL.',
    ] },
    { title: 'Withdraw access', paragraphs: ['Disable or delete a range to withdraw it for new invocations. Check for overlapping ranges that may still permit the address. Running invocations can finish.'] },
  ],
} satisfies GuideArticle
