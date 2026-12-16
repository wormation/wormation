import type { GuideArticle } from '../topics'

export default {
  intro: 'Installation administrators choose which private networks installed plugins can reach in each tenant. Plugins still need their usual destination and credential permissions.',
  sections: [
    { title: 'Allow an address or subnet', steps: [
      'Choose a tenant and select Add range. Enter a single address like 192.168.110.26 or an entire subnet like 192.168.110.0/24.',
      'Add an optional description. Select Save range. Enabled entries apply to all installed plugins, including future versions.',
      'Test the credential and run the node. Workers need working DNS and a trusted TLS certificate for the destination.',
    ] },
    { title: 'Withdraw access', paragraphs: ['Disable or delete a range to withdraw it for new invocations. Check for overlapping ranges that may still permit the address. Running invocations can finish.'] },
  ],
} satisfies GuideArticle
