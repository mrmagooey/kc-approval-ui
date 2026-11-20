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
    { name: 'fake', testMatch: 'approvals.spec.js', use: { ...devices['Desktop Chrome'] } },
    // The real-cluster smoke (spec section 7). Only a stub here: it is skipped unless KCA_REAL=1, and
    // its tests are added with deploy/e2e-cluster.
    {
      name: 'real',
      testMatch: real ? 'real.spec.js' : /^$/,
      use: { ...devices['Desktop Chrome'] },
    },
  ],
});
