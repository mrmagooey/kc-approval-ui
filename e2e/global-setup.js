// Builds both binaries before any test. The UI is embedded with include_str!, so a UI edit needs a
// rebuild; cargo makes this a no-op when nothing changed.
const { spawnSync } = require('node:child_process');
const path = require('node:path');

module.exports = async () => {
  // The real-cluster smoke (KCA_REAL=1) builds and starts its own binaries (deploy/e2e-cluster/smoke.sh).
  if (process.env.KCA_REAL === '1') return;
  const root = path.resolve(__dirname, '..');
  const env = {
    ...process.env,
    PATH: `/opt/cargo/bin:${process.env.HOME}/.cargo/bin:${process.env.PATH}`,
  };
  const r = spawnSync('cargo', ['build', '-p', 'kc-approval-ui', '-p', 'kca-fake'], {
    cwd: root,
    env,
    stdio: 'inherit',
  });
  if (r.status !== 0) throw new Error('cargo build failed');
};
