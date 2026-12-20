// Browser run of kc-approval-ui TOGETHER with the kc-web chat UI against kubeclaw-core's own e2e cluster (see "Two-UI
// real-cluster browser tests" in docs/testing.md). The fixture (tests/two-ui-cluster.js) starts both UIs and the port-forwards
// itself; the cluster must already be up. Kept out of `npm test`: run it with `npm run twoui`.
const { defineConfig, devices } = require('@playwright/test');

module.exports = defineConfig({
  testDir: './tests',
  testMatch: ['two-ui.spec.js', 'api-approvals.spec.js', 'delegated-cluster.spec.js'],
  // Builds kc-approval-ui (the UI is embedded in the binary).
  globalSetup: require.resolve('./global-setup.js'),
  // One worker, one fixture, tests in order: they share one user, whose pending approvals must not mix.
  fullyParallel: false,
  workers: 1,
  retries: 0,
  timeout: 240_000,
  expect: { timeout: 90_000 },
  reporter: [['list']],
  use: { screenshot: 'only-on-failure', trace: 'off' },
  projects: [{ name: 'chromium-twoui', use: { ...devices['Desktop Chrome'] } }],
});
