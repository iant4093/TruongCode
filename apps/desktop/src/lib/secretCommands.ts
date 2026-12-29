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

// Match the native local-command boundary before the composer snapshots
// history, expands a shadowing template, or stores a pending draft.
const leading = /^[\s\p{Cc}\p{Cf}\u2065]+/u;
const prefix = /^[\s\p{Cc}\p{Cf}\u2065]*\/(secret|connect)(?=$|[\s=\p{Cc}\p{Cf}\u2065])/iu;

export function isSetupCommand(raw: string): boolean {
  return prefix.test(raw);
}

export function isSetupPrefix(raw: string): boolean {
  const input = raw.replace(leading, '').toLowerCase();
  return !!input && ('/secret'.startsWith(input) || '/connect'.startsWith(input));
}

// Keep side questions out of persistent composer history as well. This
// parser never interprets a question as a setup command or credentials.
const sidePrefix = /^[\s\p{Cc}\p{Cf}\u2065]*\/(?:btw|side)(?=$|[\s=\p{Cc}\p{Cf}\u2065])/iu;

export function sideCommand(raw: string): string | null {
  const match = sidePrefix.exec(raw);
  if (!match) return null;
  const rest = raw.slice(match[0].length);
  return rest.replace(/^[ \t\n]+/u, '');
}

// A goal is managed locally until an explicit, separate review. Never
// interpret the objective as a template argument, queue item or setup key.
const goalPrefix = /^[\s\p{Cc}\p{Cf}\u2065]*\/goal(?=$|[\s=\p{Cc}\p{Cf}\u2065])/iu;

export function goalCommand(raw: string): string | null {
  const match = goalPrefix.exec(raw);
  if (!match) return null;
  return raw.slice(match[0].length).replace(/^[ \t\n]+/u, '');
}

export function isPrivateCommand(raw: string): boolean {
  return isSetupCommand(raw) || sidePrefix.test(raw) || goalPrefix.test(raw);
}

export function isPrivatePrefix(raw: string): boolean {
  const input = raw.replace(leading, '').toLowerCase();
  return isSetupPrefix(raw) || (!!input && ('/btw'.startsWith(input) || '/side'.startsWith(input) || '/goal'.startsWith(input)));
}

export function setupCommand(raw: string): SetupCommand | null {
  const match = prefix.exec(raw);
  if (!match) return null;
  const action: SetupAction = match[1].toLowerCase() === 'connect' ? 'connect' : 'secret';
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
