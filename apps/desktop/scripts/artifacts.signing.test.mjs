// Exercise the installed signer before either release job gets a signing key.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { signatureFor, verifyUpdater } from './artifacts.mjs';

test('the pinned Tauri signer binds all CLI archive names and the requested version', (t) => {
  const folder = mkdtempSync(join(tmpdir(), 'TruongCode CLI signing '));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  const cli = fileURLToPath(new URL('../node_modules/@tauri-apps/cli/tauri.js', import.meta.url));
  const env = { PATH: process.env.PATH, HOME: folder, CI: 'true' };
  if (process.platform === 'win32') {
    Object.assign(env, { SystemRoot: process.env.SystemRoot, USERPROFILE: folder, TEMP: folder });
  }
  function signer(...args) {
    // The key is scoped to this process invocation. Never print signer output.
    const result = spawnSync(process.execPath, [cli, 'signer', ...args], {
      env, cwd: folder, stdio: 'ignore', timeout: 60_000,
    });
    assert.equal(result.status, 0, `Tauri signer ${args[0]} failed`);
  }
  const secret = join(folder, 'test-key');
  signer('generate', '--ci', '--write-keys', secret);
  const publicFile = readdirSync(folder).find((name) => name.endsWith('.pub'));
  assert.ok(publicFile);
  const key = readFileSync(join(folder, publicFile), 'utf8').trim();
  env.TAURI_SIGNING_PRIVATE_KEY = readFileSync(secret, 'utf8').trim();
  env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD = '';
  const names = ['TruongCode-CLI-macOS-arm64.tar.gz', 'TruongCode-CLI-Windows-x64.zip', 'TruongCode-CLI-Windows-arm64.zip'];
  for (const name of names) {
    const file = join(folder, name);
    writeFileSync(file, 'synthetic CLI archive');
    signer('sign', '--app-version', '0.1.123', file);
    const signature = signatureFor(file);
    verifyUpdater(file, signature, key, '0.1.123', name);
    assert.throws(() => verifyUpdater(file, signature, key, '0.1.124', name), /Invalid updater/);
    for (const other of names.filter((candidate) => candidate !== name)) {
      assert.throws(() => verifyUpdater(file, signature, key, '0.1.123', other), /Invalid updater/);
    }
  }
});
