import { generateKeyPairSync, randomBytes } from 'node:crypto'

import { defineConfig, devices } from '@playwright/test'

// The agent checks are long and need no fixture. Own ports let other specs run meanwhile.
const agents = Boolean(process.env.E2E_MCP_AGENTS)
const notifications = process.env.E2E_NOTIFICATIONS === '1'
const passkeys = process.env.E2E_PASSKEYS === '1'
const api = `http://127.0.0.1:${agents ? 18390 : 18380}`
const app = `http://${passkeys ? 'localhost' : '127.0.0.1'}:${agents ? 18391 : 18381}`
const fixture = `http://127.0.0.1:${process.env.E2E_PLUGIN_LINK ? 18392 : 18382}`
const keys = generateKeyPairSync('x25519')
const credentialPrivateKey = keys.privateKey
  .export({ type: 'pkcs8', format: 'der' })
  .subarray(-32)
  .toString('hex')
const credentialPublicKey = keys.publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('hex')
// The rotation drill starts and stops its two isolated workers itself.
const externalWorker = process.env.E2E_CONNECT_DRILL || process.env.E2E_PLUGIN_NETWORK || process.env.E2E_LOOP_DRILL || process.env.E2E_PLUGIN_LINK
if (externalWorker) process.env.E2E_DRILL_KEY ??= credentialPrivateKey

export default defineConfig({
  testDir: './e2e',
  outputDir: '../target/browser-smoke',
  reporter: 'list',
  // The smoke stack shares one database. Tenant creation changes its partitions.
  workers: 1,
  use: {
    ...devices['Desktop Chrome'],
    // The headless shell always denies Notifications permission.
    ...(notifications ? { channel: 'chromium' } : {}),
    baseURL: app,
    viewport: { width: 1920, height: 1080 },
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
  webServer: [
    {
      // Run outside the repository so the binary cannot pick up the developer's .env.
      cwd: process.env.E2E_RUNTIME,
      command: [
        'exec env -i "PATH=$PATH" "HOME=$HOME" "DATABASE_URL=$E2E_DATABASE_URL"',
        ...(process.env.E2E_ORACLE_PORT ? ['WORMATION_ENABLE_ORACLE_PREVIEW=true'] : []),
        ...(process.env.E2E_NETWORK ? [
          'SSL_CERT_FILE="$E2E_RUNTIME/network.crt"',
          `WORMATION_NETWORK_POLICY='${JSON.stringify({ resolver: '127.0.0.1:18474', targets: [
            { host: 'example.test', operation: 'dns' },
            { host: 'example.test', operation: 'rdap', rdap: 'https://127.0.0.1:18475' },
            { host: 'localhost', operation: 'tls', port: 18475, addresses: ['::1', '127.0.0.1'] },
            { host: '127.0.0.1', operation: 'tcp', port: 18475 },
            { host: '127.0.0.1', operation: 'ping' },
          ] })}'`,
        ] : []),
        `WORMATION_LISTEN=${new URL(api).host}`,
        `WORMATION_UPDATE_CHECK_URL=${fixture}/CHANGELOG.md`,
        `WORMATION_UPDATE_RELEASES_URL=${fixture}/releases`,
        `WORMATION_TEST_CURATED_URL=${fixture}/curated/`,
        `WORMATION_PUBLIC_BASE_URL=${process.env.E2E_MCP_OAUTH || notifications || passkeys ? app : api}`,
        ...(passkeys ? ['WORMATION_PASSKEYS_ENABLED=true'] : []),
        ...(notifications ? [
          'WORMATION_NOTIFICATION_SMTP_HOST=127.0.0.1',
          'WORMATION_NOTIFICATION_SMTP_PORT=18596',
          'WORMATION_NOTIFICATION_SMTP_CAPTURE=true',
          'WORMATION_NOTIFICATION_SMTP_FROM=wormation@example.test',
          `WORMATION_NOTIFICATION_VAPID_PRIVATE_KEY=${generateKeyPairSync('ec', { namedCurve: 'prime256v1' }).privateKey.export({ format: 'jwk' }).d}`,
          `WORMATION_NOTIFICATION_SUBSCRIPTION_KEY=${randomBytes(32).toString('base64url')}`,
          'WORMATION_NOTIFICATION_VAPID_CONTACT=mailto:admin@example.test',
        ] : []),
        ...(process.env.E2E_FIRST_ADMIN ? ['WORMATION_ALLOW_FIRST_ADMIN_SETUP=true'] : [
          'WORMATION_BOOTSTRAP_ADMIN_EMAIL=smoke@example.test',
          'WORMATION_BOOTSTRAP_ADMIN_PASSWORD=browser-smoke-password',
        ]),
        `WORMATION_CREDENTIALS_PUBLIC_KEY=${credentialPublicKey}`,
        `WORMATION_CREDENTIALS_PRIVATE_KEY=${credentialPrivateKey}`,
        'WORMATION_EDITOR_TRACE_DETAIL=true',
        'WORMATION_CODE_COMPONENT="$E2E_CODE_COMPONENT"',
        'WORMATION_PLUGIN_DIR="$E2E_PLUGIN_DIR"',
        ...(process.env.E2E_OIDC_DEPLOYMENT
          ? [
              'WORMATION_OIDC_ISSUER=http://127.0.0.1:18382/oidc',
              'WORMATION_OIDC_CLIENT_ID=deployed',
              'WORMATION_OIDC_CLIENT_SECRET=deployment-only',
            ]
          : []),
        'WORMATION_OIDC_PRIVATE_ORIGINS=http://127.0.0.1:18382',
        'WORMATION_OIDC_KEY_FILE="$E2E_RUNTIME/oidc.key"',
        'WORMATION_SECRET_MANAGER_PRIVATE_ORIGINS=https://127.0.0.1:19451',
        externalWorker ? 'RUST_LOG=info "$E2E_SERVER" serve' : 'RUST_LOG=info "$E2E_SERVER" all',
      ].join(' '),
      url: `${api}/readyz`,
      stdout: 'pipe',
    },
    ...(process.env.E2E_OIDC_REPLICA || process.env.E2E_MARKETPLACE_REPLICA || passkeys
      ? [
          {
            cwd: process.env.E2E_RUNTIME,
            command: [
              'exec env -i "PATH=$PATH" "HOME=$HOME" "DATABASE_URL=$E2E_DATABASE_URL"',
              'WORMATION_LISTEN=127.0.0.1:18383',
              `WORMATION_UPDATE_CHECK_URL=${fixture}/CHANGELOG.md`,
              `WORMATION_UPDATE_RELEASES_URL=${fixture}/releases`,
              `WORMATION_PUBLIC_BASE_URL=${passkeys ? app : api}`,
              ...(passkeys ? ['WORMATION_PASSKEYS_ENABLED=true'] : []),
              ...(process.env.E2E_OIDC_DEPLOYMENT
                ? [
                    'WORMATION_OIDC_ISSUER=http://127.0.0.1:18382/oidc',
                    'WORMATION_OIDC_CLIENT_ID=deployed',
                    'WORMATION_OIDC_CLIENT_SECRET=deployment-only',
                  ]
                : []),
              'WORMATION_OIDC_PRIVATE_ORIGINS=http://127.0.0.1:18382',
              'WORMATION_OIDC_KEY_FILE="$E2E_RUNTIME/oidc.key"',
              ...(process.env.E2E_MARKETPLACE_REPLICA ? [
                `WORMATION_CREDENTIALS_PUBLIC_KEY=${credentialPublicKey}`,
                `WORMATION_CREDENTIALS_PRIVATE_KEY=${credentialPrivateKey}`,
                '"$E2E_SERVER" all',
              ] : ['"$E2E_SERVER" serve']),
            ].join(' '),
            url: 'http://127.0.0.1:18383/readyz',
          },
        ]
      : []),
    {
      command: `pnpm exec vite preview --outDir "$E2E_RUNTIME/ui" --host 127.0.0.1 --port ${new URL(app).port} --strictPort --bypass-lock`,
      env: { WORMATION_API: api },
      url: app,
    },
    ...(agents || notifications ? [] : [{
      command: 'node e2e/fixture.mjs',
      env: { E2E_FIXTURE_PORT: new URL(fixture).port },
      url: `${fixture}/items`,
    }]),
  ],
})
