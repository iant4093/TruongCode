#!/usr/bin/env node
// scripts/release.mjs
// One-command local signed Tauri release build + latest.json manifest generator.
//
// Usage (from apps/desktop):
//   npm run app:build
//   npm run app:build -- --notes "What changed"
//   npm run app:build -- --bundles app,dmg --config '{"version":"0.1.99"}'
//   npm run app:build -- --target aarch64-apple-darwin
//
// Signing key: $TAURI_SIGNING_PRIVATE_KEY (or $TAURI_SIGNING_PRIVATE_KEY_PATH),
// or ~/.tauri/truongcode.key (`npx tauri signer generate -w ~/.tauri/truongcode.key`).
//
// The Tauri project lives in apps/desktop/src-tauri but the Cargo workspace root
// is the repository root, so bundles land in <repo-root>/target/release/bundle.

import { spawnSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const APP_SLUG = 'truongcode';
const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const workspaceRoot = resolve(root, '..', '..');
const args = process.argv.slice(2);

function extractFlag(argv, longName, shortName, removeFromArgv = false) {
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === longName || (shortName && a === shortName)) {
      const val = argv[i + 1] ?? '';
      if (removeFromArgv) argv.splice(i, 2);
      return val;
    }
    if (a.startsWith(`${longName}=`)) {
      const val = a.slice(longName.length + 1);
      if (removeFromArgv) argv.splice(i, 1);
      return val;
    }
  }
  return null;
}

const notes = extractFlag(args, '--notes', null, true) ?? '';
const conf = JSON.parse(readFileSync(join(root, 'src-tauri', 'tauri.conf.json'), 'utf8'));
const cfgRaw = extractFlag(args, '--config', '-c', false);
let override = {};
if (cfgRaw) {
  const cfgArg = cfgRaw.trim();
  if (cfgArg.startsWith('{')) {
    override = JSON.parse(cfgArg);
  } else {
    const cfgPath = resolve(process.cwd(), cfgArg);
    if (!existsSync(cfgPath)) {
      console.error(`[release] --config file not found: ${cfgPath}`);
      process.exit(1);
    }
    override = JSON.parse(readFileSync(cfgPath, 'utf8'));
    // Tauri CLI runs with cwd=apps/desktop, so hand it the resolved path.
    for (let i = 0; i < args.length; i += 1) {
      if ((args[i] === '--config' || args[i] === '-c') && i + 1 < args.length) {
        args[i + 1] = cfgPath;
      } else if (args[i].startsWith('--config=')) {
        args[i] = `--config=${cfgPath}`;
      }
    }
  }
}
const version = override.version ?? conf.version;
const endpoint = override.plugins?.updater?.endpoints?.[0] ?? conf.plugins?.updater?.endpoints?.[0] ?? '';
const targetTriple = extractFlag(args, '--target', '-t', false);

const env = { ...process.env };
if (!env.TAURI_SIGNING_PRIVATE_KEY && !env.TAURI_SIGNING_PRIVATE_KEY_PATH) {
  const keyFile = join(homedir(), '.tauri', `${APP_SLUG}.key`);
  if (!existsSync(keyFile)) {
    console.error(
      `[release] No signing key. Run: npx tauri signer generate -w ~/.tauri/${APP_SLUG}.key`,
    );
    process.exit(1);
  }
  env.TAURI_SIGNING_PRIVATE_KEY = readFileSync(keyFile, 'utf8');
}
env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ??= '';

const tauriCli = join(root, 'node_modules', '@tauri-apps', 'cli', 'tauri.js');
if (!existsSync(tauriCli)) {
  console.error('[release] Tauri CLI missing. Run `npm ci` in apps/desktop first.');
  process.exit(1);
}
const build = spawnSync(process.execPath, [tauriCli, 'build', ...args], {
  cwd: root,
  env,
  stdio: 'inherit',
});
if (build.error) {
  console.error(`[release] Failed to launch Tauri CLI: ${build.error.message}`);
  process.exit(1);
}
if (build.status !== 0) process.exit(build.status ?? 1);

const bundleCandidates = targetTriple
  ? [
      join(workspaceRoot, 'target', targetTriple, 'release', 'bundle'),
      join(root, 'target', targetTriple, 'release', 'bundle'),
      join(root, 'src-tauri', 'target', targetTriple, 'release', 'bundle'),
    ]
  : [
      join(workspaceRoot, 'target', 'release', 'bundle'),
      join(root, 'target', 'release', 'bundle'),
      join(root, 'src-tauri', 'target', 'release', 'bundle'),
    ];
const bundleDir = bundleCandidates.find((dir) => existsSync(dir)) ?? bundleCandidates[0];

const isMac = process.platform === 'darwin';
const platKey = isMac
  ? `darwin-${process.arch === 'arm64' ? 'aarch64' : 'x86_64'}`
  : `windows-${process.arch === 'arm64' ? 'aarch64' : 'x86_64'}`;
const artifactDir = join(bundleDir, isMac ? 'macos' : 'nsis');
const suffix = isMac ? '.app.tar.gz' : '-setup.exe';
const file = existsSync(artifactDir)
  ? readdirSync(artifactDir)
      .filter((f) => f.endsWith(suffix))
      .sort((a, b) => statSync(join(artifactDir, b)).mtimeMs - statSync(join(artifactDir, a)).mtimeMs)[0]
  : null;

if (!file) {
  console.error(
    `[release] No signed updater artifact (*${suffix}) found in ${artifactDir}. ` +
      'Make sure the bundle target produces updater artifacts (createUpdaterArtifacts: true).',
  );
  process.exit(1);
}
const signaturePath = join(artifactDir, `${file}.sig`);
if (!existsSync(signaturePath)) {
  console.error(
    `[release] Missing updater signature: ${signaturePath}. ` +
      'Set TAURI_SIGNING_PRIVATE_KEY or place the key at ~/.tauri/truongcode.key.',
  );
  process.exit(1);
}

const signature = readFileSync(signaturePath, 'utf8').trim();
if (!signature) {
  console.error(`[release] Empty updater signature: ${signaturePath}`);
  process.exit(1);
}
if (!endpoint) {
  console.error('[release] No updater endpoint configured in src-tauri/tauri.conf.json.');
  process.exit(1);
}

const baseUrl = endpoint.replace(/\/latest\.json$/, '').replace(/\/latest\/download$/, `/download/v${version}`);
const manifest = {
  version,
  notes,
  pub_date: new Date().toISOString(),
  platforms: { [platKey]: { signature, url: `${baseUrl}/${file}` } },
};
const manifestPath = join(bundleDir, 'latest.json');
writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);
console.log(`\n[release] Updater artifact: ${join(artifactDir, file)}`);
console.log(`[release] Signature:       ${signaturePath}`);
console.log(`[release] Wrote ${manifestPath} for v${version} (${platKey})`);
