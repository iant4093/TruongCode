// Shared by the local signed build and native CI packaging jobs.
import { createHash, createPublicKey, verify } from 'node:crypto';
import { copyFileSync, lstatSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

export const mac = 'darwin-aarch64';
export const windows = 'windows-x86_64';
export const windowsArm = 'windows-aarch64';
const desktop = {
  [mac]: 'TruongCode-macOS.app.tar.gz',
  [windows]: 'TruongCode-Windows-Setup.exe',
  [windowsArm]: 'TruongCode-Windows-arm64-Setup.exe',
};
const dmg = 'TruongCode-macOS.dmg';
const cli = {
  [mac]: 'TruongCode-CLI-macOS-arm64.tar.gz',
  [windows]: 'TruongCode-CLI-Windows-x64.zip',
  [windowsArm]: 'TruongCode-CLI-Windows-arm64.zip',
};

// The run number is the patch version. Compare numerically across rollovers
// so out-of-order jobs can still ship without moving the updater back.
export function shouldPromote(version, currentTag) {
  if (!/^v\d+\.\d+\.\d+$/.test(currentTag) || !/^\d+\.\d+\.\d+$/.test(version)) {
    throw new Error('Cannot compare release versions');
  }
  const current = currentTag.slice(1).split('.').map(Number);
  const next = version.split('.').map(Number);
  for (const [i, part] of next.entries()) {
    if (part !== current[i]) return part > current[i];
  }
  return false;
}

export function platformKey(target, os = process.platform, arch = process.arch) {
  if (target) {
    const match = /^(aarch64|x86_64)-(apple-darwin|pc-windows-(?:gnu|msvc|gnullvm))$/.exec(target);
    if (!match) throw new Error(`Unsupported updater target: ${target}`);
    return `${match[2] === 'apple-darwin' ? 'darwin' : 'windows'}-${match[1]}`;
  }
  if (!['darwin', 'win32'].includes(os) || !['arm64', 'x64'].includes(arch)) {
    throw new Error(`Unsupported updater host: ${os} ${arch}`);
  }
  return `${os === 'darwin' ? 'darwin' : 'windows'}-${arch === 'arm64' ? 'aarch64' : 'x86_64'}`;
}

function required(path) {
  const info = lstatSync(path);
  if (!info.isFile() || !info.size) throw new Error(`Missing or empty asset: ${path}`);
  return path;
}

function oneFile(dir, suffix) {
  const files = readdirSync(dir).filter((name) => name.endsWith(suffix));
  if (files.length !== 1) throw new Error(`Expected one *${suffix} in ${dir}, got ${files.length}`);
  return required(join(dir, files[0]));
}

export function updaterFile(bundle, platform, version) {
  if (platform.startsWith('darwin-')) {
    return required(join(bundle, 'macos', 'TruongCode.app.tar.gz'));
  }
  const arch = platform.endsWith('-aarch64') ? 'arm64' : 'x64';
  return oneFile(join(bundle, 'nsis'), `_${version}_${arch}-setup.exe`);
}

export function signatureFor(file) {
  const signature = readFileSync(required(`${file}.sig`), 'utf8').trim();
  if (!signature) throw new Error(`Empty updater signature for ${file}`);
  return signature;
}

export function stage(bundle, out, platform, version, signed) {
  if (!Object.hasOwn(desktop, platform)) throw new Error(`Unexpected runner: ${platform}`);
  mkdirSync(out, { recursive: true });
  if (platform === mac) {
    copyFileSync(oneFile(join(bundle, 'dmg'), `_${version}_aarch64.dmg`), join(out, dmg));
    if (!signed) return;
  }
  const file = updaterFile(bundle, platform, version);
  const target = join(out, desktop[platform]);
  copyFileSync(file, target);
  if (signed) writeFileSync(`${target}.sig`, signatureFor(file));
}

function assetUrl(repo, version, name) {
  return `https://github.com/${repo}/releases/download/v${version}/${name}`;
}

export function manifest(dir, repo, version, notes) {
  required(join(dir, dmg));
  function packages(names) {
    return Object.fromEntries(Object.entries(names).map(([platform, name]) => [platform, {
      signature: signatureFor(required(join(dir, name))),
      url: assetUrl(repo, version, name),
    }]));
  }
  return { version, notes, pub_date: new Date().toISOString(), platforms: packages(desktop), cli: packages(cli) };
}

// Only the declared native targets can be published. Check the exact values going
// into the public feed before discarding the temporary signature sidecars.
export function verifyRelease(dir, repo, data, key) {
  if (!/^\d+\.\d+\.\d+$/.test(data.version)) throw new Error('Invalid release version');
  required(join(dir, dmg));
  const allowed = new Set([dmg]);
  for (const [kind, names] of [['platforms', desktop], ['cli', cli]]) {
    const entries = data[kind];
    if (!entries || Object.keys(entries).length !== Object.keys(names).length) {
      throw new Error(`Unexpected ${kind} release targets`);
    }
    for (const [platform, name] of Object.entries(names)) {
      const entry = entries[platform];
      if (entry?.url !== assetUrl(repo, data.version, name) || typeof entry.signature !== 'string') {
        throw new Error(`Unexpected ${kind} release package for ${platform}`);
      }
      // Bind the signed original name as well as the public URL. Two
      // Windows builds of the same version must never trade installers.
      const original = kind === 'cli' ? name : platform === mac ? 'TruongCode.app.tar.gz'
        : `TruongCode_${data.version}_${platform === windowsArm ? 'arm64' : 'x64'}-setup.exe`;
      verifyUpdater(join(dir, name), entry.signature, key, data.version, original);
      allowed.add(name);
      allowed.add(`${name}.sig`);
    }
  }
  if (readdirSync(dir).some((name) => !allowed.has(name))) {
    throw new Error('Unexpected release asset');
  }
}

// Tauri wraps both Minisign text files in base64. Match the updater's
// prehashed Ed25519 format, including the separately signed trusted comment.
// Checking the version also catches a valid signature left by an older build.
export function verifyUpdater(file, signature, publicKey, version, expectedName) {
  const invalid = () => new Error(`Invalid updater signature or version for ${file}`);
  function bytes(text) {
    if (!text) throw invalid();
    const decoded = Buffer.from(text, 'base64');
    if (decoded.toString('base64') !== text) throw invalid();
    return decoded;
  }
  const [, rawKey] = bytes(publicKey.trim()).toString().split(/\r?\n/);
  const envelope = bytes(signature.trim()).toString().replace(/\r?\n$/, '').split(/\r?\n/);
  if (envelope.length !== 4) throw invalid();
  const [, rawSig, comment, rawGlobal] = envelope;
  const key = bytes(rawKey);
  const signed = bytes(rawSig);
  const global = bytes(rawGlobal);
  const prefix = 'trusted comment: ';
  if (
    key.length !== 42 || key.toString('ascii', 0, 2) !== 'Ed' ||
    signed.length !== 74 || signed.toString('ascii', 0, 2) !== 'ED' ||
    global.length !== 64 || !key.subarray(2, 10).equals(signed.subarray(2, 10)) ||
    !comment?.startsWith(prefix)
  ) throw invalid();
  const trusted = comment.slice(prefix.length);
  const fields = trusted.split('\t');
  const versions = fields.filter((field) => field.startsWith('version:'));
  if (versions.length !== 1 || versions[0] !== `version:${version}`) throw invalid();
  if (expectedName !== undefined) {
    const files = fields.filter((field) => field.startsWith('file:'));
    if (files.length !== 1 || files[0] !== `file:${expectedName}`) throw invalid();
  }

  const verifier = createPublicKey({
    format: 'jwk',
    key: { kty: 'OKP', crv: 'Ed25519', x: key.subarray(10).toString('base64url') },
  });
  const proof = signed.subarray(10);
  const digest = createHash('blake2b512').update(readFileSync(required(file))).digest();
  if (!verify(null, digest, verifier, proof) ||
      !verify(null, Buffer.concat([proof, Buffer.from(trusted)]), verifier, global)) {
    throw invalid();
  }
}

// Check the actual CLI and installed app, not the architecture of the
// NSIS bootstrapper. Windows on ARM can also run an x64 executable.
export function verifyWindowsArchitecture(file, arch) {
  const machine = arch === 'arm64' ? 0xaa64 : arch === 'x64' ? 0x8664 : null;
  const bytes = readFileSync(required(file));
  const pe = bytes.length >= 64 ? bytes.readUInt32LE(60) : 0;
  if (!machine || bytes.length < 64 || bytes.readUInt16LE(0) !== 0x5a4d || pe < 64 || pe + 26 > bytes.length ||
      bytes.readUInt32LE(pe) !== 0x4550 || bytes.readUInt16LE(pe + 4) !== machine ||
      bytes.readUInt16LE(pe + 20) < 2 || bytes.readUInt16LE(pe + 24) !== 0x20b) {
    throw new Error('Unexpected Windows executable architecture');
  }
}

// Tauri stamps the executable for NSIS and restores the original build
// output afterwards. Require that stamp and compare every other byte.
export function verifyWindowsInstall(built, installed) {
  const expected = readFileSync(required(built));
  const marker = Buffer.from('__TAURI_BUNDLE_TYPE_VAR_UNK');
  const offset = expected.indexOf(marker);
  if (offset < 0 || offset !== expected.lastIndexOf(marker)) {
    throw new Error('Expected a single Tauri bundle marker in the build');
  }
  expected.write('__TAURI_BUNDLE_TYPE_VAR_NSS', offset, 'ascii');
  if (!expected.equals(readFileSync(required(installed)))) {
    throw new Error('Installed executable differs from the NSIS build');
  }
}
