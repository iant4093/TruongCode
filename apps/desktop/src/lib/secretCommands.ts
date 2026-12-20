// These two composer actions accept no credentials. Never pass their
// arguments to workspace commands, MCP, the queue or a draft/history store.
import { validateSecretName } from './secrets';

export type SetupAction = 'secret' | 'connect';
export interface SetupCommand {
  action: SetupAction;
  name: string;
  /** Only an exact bare command can select a shadowing custom template. */
  bare: boolean;
  /** Retain at most one valid variable name in the input, never a value. */
  input: string;
}

const prefix = /^\s*\/(secret|connect)(?=$|[\s=])/i;

export function isSetupCommand(raw: string): boolean {
  return prefix.test(raw);
}

export function isSetupPrefix(raw: string): boolean {
  const input = raw.trimStart().toLowerCase();
  return !!input && ('/secret'.startsWith(input) || '/connect'.startsWith(input));
}

export function setupCommand(raw: string): SetupCommand | null {
  const match = prefix.exec(raw);
  if (!match) return null;
  const action = match[1].toLowerCase() as SetupAction;
  const rest = raw.slice(match[0].length);
  const bare = !rest;
  // Accept an ASCII name only. A pasted second argument, assignment,
  // multiline value or provider key is dropped before the next paint.
  const token = action === 'secret' ? /^[ \t]+([a-z][a-z0-9_]{0,63})(?=$|[\s=])/i.exec(rest) : null;
  const typed = token?.[1] ?? '';
  const candidate = typed.toUpperCase();
  const name = validateSecretName(candidate) === null ? candidate : '';
  // A trailing space keeps Enter on the local action, including when an
  // identically named custom command would normally own the bare slash row.
  const complete = /^[ \t]*$/.test(rest) || (token && token[0].length === rest.length);
  const input = complete ? raw : '/' + action + ' ' + (name ? typed + ' ' : '');
  return { action, name, bare, input };
}
