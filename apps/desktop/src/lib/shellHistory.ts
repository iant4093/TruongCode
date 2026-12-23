// Unlike chat prompts, shell text may be a credential or a literal to
// transmit. Only keep short, simple development and inspection commands
// in the open shell, after the host has confirmed success.
const inspections = new Set([
  'ls', 'dir', 'pwd', 'get-childitem', 'get-location', 'get-content', 'get-filehash',
  'cat', 'type', 'head', 'tail', 'wc', 'where', 'which', 'rg', 'grep', 'diff', 'du', 'df', 'tree',
  'uname', 'whoami', 'find', 'findstr', 'select-string',
]);
const builds = new Set(['make', 'cmake', 'ninja', 'pytest', 'vitest', 'jest', 'tsc', 'eslint', 'ruff']);
const tools = new Set(['npm', 'pnpm', 'yarn', 'bun', 'cargo', 'go', 'dotnet', 'gradle', 'mvn', 'uv', 'deno']);
const versions = new Set(['git', 'node', 'python', 'python3', 'rustc', 'java', 'ruby', 'docker']);
const sensitive = /secret|token|auth|bearer|cookie|credential|password|passwd|passphrase|private|api[-_]?key|access[-_]?key|session[-_]?id|login|account|vault|(?:^|[ ._/-])(?:env|envrc|ssh|key|keys|pass|passwords|pem|netrc|npmrc|pypirc|aws|kube|pfx|pgpass|rsa|ed25519|pki|gnupg|gpg|user)(?:$|[ ._/-])/i;
const opaque = /(?:^|[ ./])(?:sk[-_]|gh[pousr]_|github_pat_|xox[baprs]-|AIza|AKIA|ASIA)|[a-z0-9]{24}|[0-9a-f]{16}|[0-9]{10}/i;

export function recallableCommand(command: string): boolean {
  if (!command || command.length > 512 || command.startsWith(' ')) return false;
  // Accept plain quoted paths including spaces on both platforms. Strip
  // quotes only for validation, never for the actual command or its display.
  const plain = command.replaceAll('\\', '/').replace(/ (["'])([a-z0-9._/ +*-]+)\1(?= |$)/gi, ' $2');
  if (!/^[a-z0-9._/ +*-]+$/i.test(plain) || plain.includes('//') ||
      sensitive.test(plain) || opaque.test(plain)) return false;
  const [name, action = ''] = plain.toLowerCase().split(/ +/);
  if (name !== 'cargo' && /(?:^| )-(?:p|u|k|h|a) +[^-]/i.test(plain)) return false;
  if (inspections.has(name) || builds.has(name)) return true;
  if ((versions.has(name) || tools.has(name)) && ['--version', '-v', 'version', '--help'].includes(action)) {
    return true;
  }
  if (name === 'git') return /^(?:status|diff|log|branch|tag|rev-parse|ls-files|worktree|describe|show|blame)$/.test(action);
  return tools.has(name) && /^(?:test|build|check|run|fmt|clippy|lint|start|dev|doc|tree|list|ls|typecheck)$/.test(action);
}

export function rememberCommand(commands: readonly string[], command: string): readonly string[] {
  if (!recallableCommand(command) || commands[0] === command) return commands;
  return [command, ...commands.filter((previous) => previous !== command).slice(0, 19)];
}
