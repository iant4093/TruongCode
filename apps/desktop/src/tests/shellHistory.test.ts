import { expect, it } from 'vitest';
import { recallableCommand, rememberCommand } from '../lib/shellHistory';

it('keeps simple successful command text intact including case and quoted paths', () => {
  for (const command of [
    'pwd', 'git status --short', 'GiT diff --cached', 'npm run build', 'cargo test -p desktop',
    'Get-ChildItem ".\\source files"', 'DIR src\\nested', "rg 'my component' src", 'python --version',
    'ls -la', 'pnpm test', 'git log --oneline -5', 'go test ./...', 'Get-Location', 'make check',
  ]) {
    expect(recallableCommand(command), command).toBe(true);
    expect(rememberCommand([], command)).toEqual([command]);
  }
});

it('declines unrecognized commands, private-looking values and shell syntax', () => {
  for (const command of [
    '', ' ', ' pwd', '\tgit status', 'git status\n', 'pwd\r', 'ls \u202edata', 'ls \u0000secret',
    'X=value npm run build', 'npm run X=value', 'git -c token=abc status', 'pwd && whoami',
    'ls; cat file', 'ls | rg hello', 'rg $value', 'dir %TOKEN%', 'ls $(pwd)', 'ls > file',
    'echo test', 'curl api.local', 'python -c script', 'npm login', 'git credential fill',
    'rg my_password', 'git status -- ../.env', 'cat ~/.ssh/id_rsa', 'cat .env.local', 'type .ENVRC',
    'Get-Content ".\\my private\\file"', 'Get-Content .npmrc', 'rg Access-Key', 'rg "ToKeN value"',
    'cat .git-credentials', 'git log --author John', 'git show sk-test', 'cat ghp_placeholder',
    'cat id_ed25519', 'ls /path/AKIAEXAMPLE', 'rg a2345678b2345678c2345678', 'cat 1234567890',
    'ls //host/path', 'git diff https://example.test', 'ls "hidden', 'ls a"b"c', 'ls ' + 'a '.repeat(300),
  ]) {
    expect(recallableCommand(command), command).toBe(false);
    const prior = ['pwd'];
    expect(rememberCommand(prior, command)).toBe(prior);
  }
});

it('limits the list to twenty distinct entries with the most recent first', () => {
  let entries: readonly string[] = [];
  for (let i = 0; i < 26; i++) entries = rememberCommand(entries, 'ls src' + i);
  expect(entries).toHaveLength(20);
  expect(entries[0]).toBe('ls src25');
  expect(entries.at(-1)).toBe('ls src6');
  expect(rememberCommand(entries, entries[0])).toBe(entries);
  const again = rememberCommand(entries, entries[10]);
  expect(again[0]).toBe(entries[10]);
  expect(new Set(again).size).toBe(20);
  expect(again).toHaveLength(20);
});
