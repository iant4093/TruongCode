// Package the already-built binary. A hosted Mac can temporarily fail to
// allocate a disk image. Retrying this step leaves compilation, signing
// requirements, verification and publication in their original jobs.
import { spawnSync } from 'node:child_process';
import { setTimeout as sleep } from 'node:timers/promises';

function pack(args) {
  // Pass signing material only through the inherited CI environment.
  const result = spawnSync(process.execPath, args, {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    maxBuffer: 16 * 1024 * 1024,
  });
  if (result.stdout) process.stdout.write(result.stdout);
  if (result.stderr) process.stderr.write(result.stderr);
  if (result.error) throw result.error;
  return result;
}

export async function bundle(
  { VERSION, BUNDLES, SIGNED } = process.env,
  { platform = process.platform, run = pack, wait = sleep, warn = console.warn } = {},
) {
  if (!/^\d+\.\d+\.\d+$/.test(VERSION) || !['true', 'false'].includes(SIGNED) ||
      !['app,dmg', 'nsis'].includes(BUNDLES)) {
    throw new Error('Missing or invalid CI packaging options');
  }
  const config = JSON.stringify({ version: VERSION, bundle: { createUpdaterArtifacts: SIGNED === 'true' } });
  const args = ['node_modules/@tauri-apps/cli/tauri.js', 'bundle', '--ci', '--bundles', BUNDLES, '--config', config];
  const delays = [8000, 20000];
  for (let attempt = 0; ; attempt++) {
    const result = run(args);
    if (result.signal || result.status == null) throw new Error('Installer packaging was interrupted');
    if (result.status === 0 || platform !== 'darwin' || BUNDLES !== 'app,dmg' ||
        attempt >= delays.length ||
        ![result.stderr, result.stdout].some((text) => /hdiutil: create failed - Resource busy\b/.test(text))) {
      return result.status;
    }
    const delay = delays[attempt];
    warn(`macOS disk image is busy. Retrying packaging in ${delay / 1000} seconds.`);
    await wait(delay);
  }
}
