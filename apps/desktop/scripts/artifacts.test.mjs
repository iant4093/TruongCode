import assert from 'node:assert/strict';
import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { releaseHighlights } from './highlights.mjs';
import { mac, windows, windowsArm, verifyWindowsArchitecture, manifest, platformKey, shouldPromote, stage, verifyRelease, verifyUpdater, verifyWindowsInstall } from './artifacts.mjs';

const macCli = 'TruongCode-CLI-macOS-arm64.tar.gz';
const windowsCli = 'TruongCode-CLI-Windows-x64.zip';
const armCli = 'TruongCode-CLI-Windows-arm64.zip';
const armInstaller = 'TruongCode-Windows-arm64-Setup.exe';

function fixture(t) {
  const bundle = mkdtempSync(join(tmpdir(), 'TruongCode release '));
  t.after(() => rmSync(bundle, { recursive: true, force: true }));
  const out = join(bundle, 'release-assets');
  function put(file, body = file) {
    const path = join(bundle, file);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, body);
  }
  put('dmg/TruongCode_0.1.2_aarch64.dmg');
  put('macos/TruongCode.app.tar.gz');
  put('macos/TruongCode.app.tar.gz.sig', 'mac-signature');
  put('nsis/TruongCode_0.1.2_x64-setup.exe');
  put('nsis/TruongCode_0.1.2_x64-setup.exe.sig', 'windows-signature\n');
  put('nsis/TruongCode_0.1.1_x64-setup.exe');
  put('nsis/TruongCode_0.1.2_arm64-setup.exe');
  put('nsis/TruongCode_0.1.2_arm64-setup.exe.sig', 'arm-signature');
  return { bundle, out, put };
}

test('explicit target determines updater platform even on a cross build', () => {
  assert.equal(platformKey('x86_64-pc-windows-gnu', 'darwin', 'arm64'), windows);
  assert.equal(platformKey('x86_64-pc-windows-msvc'), windows);
  assert.equal(platformKey('aarch64-pc-windows-msvc', 'win32', 'x64'), windowsArm);
  assert.equal(platformKey('aarch64-apple-darwin', 'win32', 'x64'), mac);
  assert.equal(platformKey(null, 'win32', 'arm64'), 'windows-aarch64');
  assert.throws(() => platformKey(null, 'linux', 'x64'), /Unsupported/);
  assert.throws(() => platformKey('x86_64-unknown-linux-gnu'), /Unsupported/);
});

test('unsigned builds stage only the current installers', (t) => {
  const { bundle, out } = fixture(t);
  stage(bundle, out, mac, '0.1.2', false);
  stage(bundle, out, windows, '0.1.2', false);
  stage(bundle, out, windowsArm, '0.1.2', false);
  assert.equal(readFileSync(join(out, armInstaller), 'utf8'), 'nsis/TruongCode_0.1.2_arm64-setup.exe');
  assert.ok(!existsSync(join(out, armInstaller + '.sig')));
  const exe = join(out, 'TruongCode-Windows-Setup.exe');
  assert.equal(readFileSync(exe, 'utf8'), 'nsis/TruongCode_0.1.2_x64-setup.exe');
  assert.ok(existsSync(join(out, 'TruongCode-macOS.dmg')));
  assert.ok(!existsSync(exe + '.sig'));
  assert.ok(!existsSync(join(out, 'TruongCode-macOS.app.tar.gz')));
});

test('wrong version, ambiguous payload and empty signature stop staging', (t) => {
  const { bundle, out, put } = fixture(t);
  assert.throws(() => stage(bundle, out, windows, '0.1.3', true), /got 0/);
  put('nsis/TruongCode_0.1.2_x64-setup.exe.sig', '  ');
  assert.throws(() => stage(bundle, out, windows, '0.1.2', true), /Empty updater signature/);
  put('nsis/other_0.1.2_x64-setup.exe');
  assert.throws(() => stage(bundle, out, windows, '0.1.2', true), /got 2/);
});

test('manifest requires all three signed packages, DMG and CLI archives', (t) => {
  const { bundle, out, put } = fixture(t);
  const release = () => manifest(out, 'iant4093/TruongCode', '0.1.2', 'notes');
  stage(bundle, out, mac, '0.1.2', true);
  stage(bundle, out, windows, '0.1.2', true);
  assert.throws(release, /Windows-arm64-Setup/);
  stage(bundle, out, windowsArm, '0.1.2', true);
  assert.throws(release, /TruongCode-CLI/);
  put('release-assets/TruongCode-CLI-macOS-arm64.tar.gz');
  put('release-assets/TruongCode-CLI-Windows-x64.zip');
  assert.throws(release, /arm64\.tar\.gz\.sig/);
  put('release-assets/' + macCli + '.sig', 'mac-cli-signature\n');
  assert.throws(release, /Windows-x64\.zip\.sig/);
  put('release-assets/' + windowsCli + '.sig', 'windows-cli-signature\n');
  assert.throws(release, /Windows-arm64\.zip/);
  put('release-assets/' + armCli);
  assert.throws(release, /Windows-arm64\.zip\.sig/);
  put('release-assets/' + armCli + '.sig', 'arm-cli-signature\n');
  const data = release();
  assert.deepEqual(data.platforms[windowsArm], {
    url: 'https://github.com/iant4093/TruongCode/releases/download/v0.1.2/' + armInstaller,
    signature: 'arm-signature',
  });
  assert.deepEqual(data.platforms[windows], {
    url: 'https://github.com/iant4093/TruongCode/releases/download/v0.1.2/TruongCode-Windows-Setup.exe',
    signature: 'windows-signature',
  });
  assert.equal(data.platforms[mac].signature, 'mac-signature');
  assert.deepEqual(data.cli, {
    [mac]: {
      url: 'https://github.com/iant4093/TruongCode/releases/download/v0.1.2/' + macCli,
      signature: 'mac-cli-signature',
    },
    [windows]: {
      url: 'https://github.com/iant4093/TruongCode/releases/download/v0.1.2/' + windowsCli,
      signature: 'windows-cli-signature',
    },
    [windowsArm]: {
      url: 'https://github.com/iant4093/TruongCode/releases/download/v0.1.2/' + armCli,
      signature: 'arm-cli-signature',
    },
  });
  assert.equal(data.notes, 'notes');
  put('release-assets/TruongCode-macOS.dmg', '');
  assert.throws(release, /empty asset/);
  put('release-assets/TruongCode-macOS.dmg');
  rmSync(join(out, 'TruongCode-Windows-Setup.exe.sig'));
  assert.throws(release, /Setup.exe.sig/);
});

test('release verification binds all three CLI targets even when their payloads are identical', (t) => {
  const { bundle, out, put } = fixture(t);
  const repo = 'iant4093/TruongCode';
  const version = '0.1.2';
  const { privateKey, publicKey } = generateKeyPairSync('ed25519');
  const encode = (...blocks) => Buffer.concat(blocks).toString('base64');
  const wrap = (text) => Buffer.from('untrusted comment: fixture\n' + text + '\n').toString('base64');
  const key = wrap(encode(Buffer.from('Ed12345678'), Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url')));
  function signature(name, trusted) {
    const payload = readFileSync(join(out, name));
    const proof = sign(null, createHash('blake2b512').update(payload).digest(), privateKey);
    const stamp = sign(null, Buffer.concat([proof, Buffer.from(trusted)]), privateKey);
    return wrap([encode(Buffer.from('ED12345678'), proof), 'trusted comment: ' + trusted, encode(stamp)].join('\n'));
  }
  stage(bundle, out, mac, version, true);
  stage(bundle, out, windows, version, true);
  stage(bundle, out, windowsArm, version, true);
  for (const name of [macCli, windowsCli, armCli]) put('release-assets/' + name, 'same bytes');
  for (const [name, original] of [
    [macCli, macCli], [windowsCli, windowsCli], [armCli, armCli],
    [armInstaller, 'TruongCode_0.1.2_arm64-setup.exe'],
    ['TruongCode-macOS.app.tar.gz', 'TruongCode.app.tar.gz'],
    ['TruongCode-Windows-Setup.exe', 'TruongCode_0.1.2_x64-setup.exe'],
  ]) {
    put('release-assets/' + name + '.sig', signature(name, 'timestamp:123\tfile:' + original + '\tversion:' + version));
  }
  const data = manifest(out, repo, version, 'notes');
  const check = (feed = data) => verifyRelease(out, repo, feed, key);
  check();
  for (const [target, name, other] of [
    [mac, macCli, windows], [windows, windowsCli, mac],
    [windowsArm, armCli, windows], [windows, windowsCli, windowsArm],
  ]) {
    const change = (fields) => ({
      ...data, cli: { ...data.cli, [target]: { ...data.cli[target], ...fields } },
    });
    assert.throws(() => check(change({ url: data.cli[other].url })), /Unexpected cli release package/);
    assert.throws(() => check(change({ signature: data.cli[other].signature })), /Invalid updater/);
    // Each bad comment has a valid global signature from the same key.
    for (const fields of [
      'file:' + name + '\tversion:0.1.1',
      'file:' + name + '\tversion:0.1.2\tversion:0.1.2',
      'file:' + name.toLowerCase() + '\tversion:0.1.2',
      'file:subdir/' + name + '\tversion:0.1.2',
      'file:' + name + '\tfile:extra\tversion:0.1.2',
      'file:' + name,
      'version:0.1.2',
    ]) {
      assert.throws(() => check(change({ signature: signature(name, 'timestamp:123\t' + fields) })), /Invalid updater/);
    }
  }
  assert.throws(() => check({ ...data, cli: undefined }), /Unexpected cli release targets/);
  assert.throws(() => check({ ...data, cli: { [mac]: data.cli[mac], 'windows-aarch64': data.cli[windows] } }),
    /Unexpected cli release targets/);
  assert.throws(() => check({ ...data, cli: { ...data.cli, [windowsArm]: data.cli[windows] } }),
    /Unexpected cli release package/);
  const wrong = signature(armInstaller, 'timestamp:123\tfile:TruongCode_0.1.2_x64-setup.exe\tversion:' + version);
  assert.throws(() => check({ ...data, platforms: {
    ...data.platforms, [windowsArm]: { ...data.platforms[windowsArm], signature: wrong },
  } }), /Invalid updater/);
  assert.throws(() => check({ ...data, cli: { ...data.cli, linux: data.cli[mac] } }), /Unexpected cli release targets/);
  put('release-assets/stray.zip');
  assert.throws(check, /Unexpected release asset/);
  rmSync(join(out, 'stray.zip'));
  put('release-assets/' + windowsCli, 'different bytes');
  assert.throws(check, /Invalid updater/);
});

test('updater verification binds payload, key, signed comment and release version', (t) => {
  const { bundle, put } = fixture(t);
  const name = 'nsis/TruongCode_0.1.2_x64-setup.exe';
  const file = join(bundle, name);
  const { privateKey, publicKey } = generateKeyPairSync('ed25519');
  const raw = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url');
  const encode = (...blocks) => Buffer.concat(blocks).toString('base64');
  const wrap = (content) => Buffer.from('untrusted comment: test\n' + content + '\n').toString('base64');
  const key = wrap(encode(Buffer.from('Ed12345678'), raw));
  const proof = sign(null, createHash('blake2b512').update(readFileSync(file)).digest(), privateKey);
  const comment = 'timestamp:123\tfile:installer.exe\tversion:0.1.2';
  const stamp = sign(null, Buffer.concat([proof, Buffer.from(comment)]), privateKey);
  const signature = (text) => wrap([
    encode(Buffer.from('ED12345678'), proof),
    'trusted comment: ' + text,
    encode(stamp),
  ].join('\n'));
  verifyUpdater(file, signature(comment), key, '0.1.2');
  assert.throws(() => verifyUpdater(file, signature(comment), key, '0.1.3'), /Invalid updater/);
  assert.throws(() => verifyUpdater(file, signature('changed ' + comment), key, '0.1.2'), /Invalid updater/);
  const other = wrap(encode(Buffer.from('Ed12345678'), Buffer.alloc(32)));
  assert.throws(() => verifyUpdater(file, signature(comment), other, '0.1.2'), /Invalid updater/);
  put(name, 'different payload');
  assert.throws(() => verifyUpdater(file, signature(comment), key, '0.1.2'), /Invalid updater/);
});

test('installer check requires the NSIS marker and protects every other byte', (t) => {
  const { bundle, put } = fixture(t);
  const check = () => verifyWindowsInstall(join(bundle, 'build.exe'), join(bundle, 'installed.exe'));
  put('build.exe', 'MZ__TAURI_BUNDLE_TYPE_VAR_UNKpayload');
  put('installed.exe', 'MZ__TAURI_BUNDLE_TYPE_VAR_NSSpayload');
  check();
  put('installed.exe', 'MZ__TAURI_BUNDLE_TYPE_VAR_NSSpayloAd');
  assert.throws(check, /differs/);
  put('installed.exe', 'MZ__TAURI_BUNDLE_TYPE_VAR_UNKpayload');
  assert.throws(check, /differs/);
  put('build.exe', 'MZ__TAURI_BUNDLE_TYPE_VAR_UNK__TAURI_BUNDLE_TYPE_VAR_UNK');
  assert.throws(check, /single Tauri/);
});

test('delayed releases cannot roll back the updater feed', () => {
  assert.equal(shouldPromote('0.1.120', 'v0.1.97'), true);
  assert.equal(shouldPromote('0.1.99', 'v0.1.120'), false);
  assert.equal(shouldPromote('0.1.120', 'v0.1.120'), false);
  assert.equal(shouldPromote('0.2.1', 'v0.1.120'), true);
  assert.equal(shouldPromote('0.2.121', 'v1.0.0'), false);
  assert.throws(() => shouldPromote('0.1.120', 'unknown'), /Cannot compare/);
  assert.throws(() => shouldPromote('0.1', 'v0.1.97'), /Cannot compare/);
});

test('packaging retries a busy macOS disk image with identical signed options', async () => {
  const { bundle } = await import('./bundle.mjs');
  const attempts = [];
  const waits = [];
  const config = { VERSION: '0.1.144', BUNDLES: 'app,dmg', SIGNED: 'true', TAURI_SIGNING_PRIVATE_KEY: 'test marker' };
  const code = await bundle(config, {
    platform: 'darwin',
    run(args) {
      attempts.push([...args]);
      return attempts.length === 1
        ? { status: 1, stderr: 'failed to run bundle_dmg.sh: hdiutil: create failed - Resource busy' }
        : { status: 0 };
    },
    wait: (ms) => waits.push(ms),
    warn() {},
  });
  assert.equal(code, 0);
  assert.deepEqual(waits, [8000]);
  assert.deepEqual(attempts, Array(2).fill([
    'node_modules/@tauri-apps/cli/tauri.js', 'bundle', '--ci', '--bundles', 'app,dmg',
    '--config', JSON.stringify({ version: '0.1.144', bundle: { createUpdaterArtifacts: true } }),
  ]));
});

test('packaging preserves the last failure and never retries other failures or other platforms', async () => {
  const { bundle } = await import('./bundle.mjs');
  const busy = 'hdiutil: create failed - Resource busy';
  for (const [platform, bundles, stdout, expected] of [
    ['darwin', 'app,dmg', busy, 3],
    ['darwin', 'app,dmg', 'hdiutil: create failed - Permission denied', 1],
    ['darwin', 'app,dmg', 'signing key failed', 1],
    ['darwin', 'app,dmg', 'other resource busy', 1],
    ['win32', 'nsis', busy, 1],
    ['win32', 'app,dmg', busy, 1],
  ]) {
    let calls = 0;
    const waits = [];
    const code = await bundle({ VERSION: '0.1.999', SIGNED: 'false', BUNDLES: bundles }, {
      platform,
      run(args) {
        assert.equal(JSON.parse(args.at(-1)).bundle.createUpdaterArtifacts, false);
        return { status: 31 + ++calls, stdout };
      },
      wait: (ms) => waits.push(ms),
      warn() {},
    });
    assert.equal(calls, expected);
    assert.equal(code, 31 + expected);
    assert.deepEqual(waits, expected > 1 ? [8000, 20000] : []);
  }
  const input = { VERSION: '0.1.8', SIGNED: 'true', BUNDLES: 'app,dmg' };
  await assert.rejects(bundle({ ...input, SIGNED: undefined }), /invalid CI packaging/);
  await assert.rejects(bundle(input, {
    platform: 'darwin',
    run: () => ({ signal: 'SIGTERM', status: null, stderr: busy }),
    wait: () => assert.fail('cannot retry cancellation'),
  }), /interrupted/);
});

test('Windows CLI and installed executable must match the actual runner architecture', (t) => {
  const { bundle, put } = fixture(t);
  const file = join(bundle, 'app.exe');
  const check = (arch) => verifyWindowsArchitecture(file, arch);
  for (const [machine, expected, wrong] of [[0xaa64, 'arm64', 'x64'], [0x8664, 'x64', 'arm64']]) {
    const bytes = Buffer.alloc(224);
    bytes.write('MZ');
    bytes.writeUInt32LE(96, 60);
    bytes.write('PE\0\0', 96);
    bytes.writeUInt16LE(machine, 100);
    bytes.writeUInt16LE(32, 116);
    bytes.writeUInt16LE(0x20b, 120);
    put('app.exe', bytes);
    check(expected);
    assert.throws(() => check(wrong), /architecture/);
    assert.throws(() => check('ia32'), /architecture/);
    for (const offset of [0, 60, 96, 100, 116, 120]) {
      const altered = Buffer.from(bytes);
      altered.writeUInt16LE(0, offset);
      put('app.exe', altered);
      assert.throws(() => check(expected), /architecture/);
    }
    for (const length of [1, 63, 121]) {
      put('app.exe', bytes.subarray(0, length));
      assert.throws(() => check(expected), /architecture/);
    }
  }
});

test('CLI highlights are an ordered, bounded JSON line of inert commit subjects', () => {
  assert.deepEqual(releaseHighlights(''), ['Maintenance release']);
  const subjects = [
    'Merge pull request #2', 'WIP: unfinished', 'bump version 0.1.234', '  merge menus ',
    'Improve   tabs', 'Improve tabs', 'Fix "selection" and paths on C:\\', 'Wipe temporary clips',
    'line\nresult=bad', 'look\u001b[2J', 'name\u202eexe', 'another\u2028line',
    'fix $(echo BAD) && echo "literal"', '#50 & fix \x60quote\x60', '修正 🪴', '',
  ];
  assert.deepEqual(releaseHighlights(subjects.join('\0')), [
    'Improve tabs', 'Fix "selection" and paths on C:\\', 'Wipe temporary clips',
    'fix $(echo BAD) && echo "literal"', '#50 & fix \x60quote\x60', '修正 🪴',
  ]);
  const long = releaseHighlights(Array.from({length: 80}, (_, i) => i + ' 🪴'.repeat(250)).join('\0'));
  assert.ok(long.length > 1 && long.length <= 60);
  assert.ok(long.every((s) => [...s].length <= 200 && s.endsWith('…') && !s.includes('�')));
  assert.ok(Buffer.byteLength(JSON.stringify(long)) <= 8192);
  assert.equal(releaseHighlights(Array.from({length: 80}, (_, i) => 'Fix ' + i).join('\0')).length, 60);
});
