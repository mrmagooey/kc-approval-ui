const { defineConfig, devices } = require('@playwright/test');

const real = process.env.KCA_REAL === '1';

module.exports = defineConfig({
  testDir: './tests',
  globalSetup: require.resolve('./global-setup.js'),
  // Every test starts its own fake and UI on free ports, so tests are independent.
  fullyParallel: true,
  workers: 4,
  retries: 0,
  timeout: 45_000,
  expect: { timeout: 10_000 },
  reporter: [['list']],
  projects: [
    // The default: the UI binary against kca-fake.
    // With KCA_REAL=1 it matches nothing, so a real run never starts the fake stack.
    { name: 'fake', testMatch: real ? /^$/ : ['approvals.spec.js', 'activity.spec.js', 'tools.spec.js', 'tasks.spec.js', 'notices.spec.js', 'delegated.spec.js'], use: { ...devices['Desktop Chrome'] } },
    // The real-cluster smoke (spec section 7), driven by deploy/e2e-cluster/smoke.sh. Skipped unless KCA_REAL=1. It
    // starts nothing itself: the baseURL is the already running UI (KCA_REAL_BASE_URL), and the turn is slow.
    {
      name: 'real',
      testMatch: real ? 'real.spec.js' : /^$/,
      timeout: 240_000,
      use: { ...devices['Desktop Chrome'], baseURL: process.env.KCA_REAL_BASE_URL },
    },
  ],
});
