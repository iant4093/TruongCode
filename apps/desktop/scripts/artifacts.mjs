// Shared by the local signed build and both native CI packaging jobs.
import { createHash, createPublicKey, verify } from 'node:crypto';
import { copyFileSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

export const mac = 'darwin-aarch64';
export const windows = 'windows-x86_64';
const desktop = {
  [mac]: 'TruongCode-macOS.app.tar.gz',
  [windows]: 'TruongCode-Windows-Setup.exe',
};
const dmg = 'TruongCode-macOS.dmg';
const cli = ['TruongCode-CLI-macOS-arm64.tar.gz', 'TruongCode-CLI-Windows-x64.zip'];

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
  const info = statSync(path);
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

export function manifest(dir, repo, version, notes) {
  for (const asset of [dmg, ...cli]) required(join(dir, asset));
  const platforms = {};
  for (const [platform, name] of Object.entries(desktop)) {
    platforms[platform] = {
      signature: signatureFor(required(join(dir, name))),
      url: `https://github.com/${repo}/releases/download/v${version}/${name}`,
    };
  }
  return { version, notes, pub_date: new Date().toISOString(), platforms };
}

// Tauri wraps both Minisign text files in base64. Match the updater's
// prehashed Ed25519 format, including the separately signed trusted comment.
// Checking the version also catches a valid signature left by an older build.
export function verifyUpdater(file, signature, publicKey, version) {
  const invalid = () => new Error(`Invalid updater signature or version for ${file}`);
  function bytes(text) {
    if (!text) throw invalid();
    const decoded = Buffer.from(text, 'base64');
    if (decoded.toString('base64') !== text) throw invalid();
    return decoded;
  }
  const [, rawKey] = bytes(publicKey.trim()).toString().split(/\r?\n/);
  const [, rawSig, comment, rawGlobal] = bytes(signature.trim()).toString().split(/\r?\n/);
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
  const versions = trusted.split('\t').filter((field) => field.startsWith('version:'));
  if (versions.length !== 1 || versions[0] !== `version:${version}`) throw invalid();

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
