// Presentation metadata for the permission modal.
//
// The Rust permission engine owns the request lifecycle and the final
// allow/allow_always/deny decision. This module only pins the three choices,
// their keyboard shortcuts and their human labels so the modal and the event
// reducer agree on them.

import type { PermissionAction, PermissionDecision, PermissionRequest } from '../contract';

/** The host separately verifies an active tool and an exact unmasked target. */
export function isProjectRuleTarget({ action, target }: PermissionRequest): boolean {
  return ['read', 'glob', 'grep', 'shell', 'edit', 'webfetch'].includes(action) &&
    typeof target === 'string' && target.length <= 65536 && /[^\s*•]/u.test(target) &&
    !/\[(?:hidden|redacted)\]|<(?:hidden|redacted)>/i.test(target) &&
    new TextEncoder().encode(target).length <= 65536;
}

/** The host sends quoted display text, including Rust escapes such as \u{202e}. */
export function isProjectRulePattern(value: unknown): value is string {
  return typeof value === 'string' && value.length > 2 && value.startsWith('"') &&
    value.endsWith('"') && !/[\p{C}\p{Zl}\p{Zp}]/u.test(value);
}

/** Only limits the offer. The engine alone can identify queued siblings. */
export function isBatchQuery(request: PermissionRequest): boolean {
  if (request.action !== 'read' && request.action !== 'glob' && request.action !== 'grep') return false;
  const utf8 = new TextEncoder();
  return [request.target, request.description ?? ''].every(text =>
    typeof text === 'string' && text.length <= 4096 && utf8.encode(text).length <= 4096 &&
    !/[\p{C}\p{Zl}\p{Zp}]/u.test(text) && !/\[(?:hidden|redacted)\]|<(?:hidden|redacted)>/i.test(text));
}

export type PermissionTone = 'primary' | 'secondary' | 'danger';

export interface PermissionChoice {
  decision: PermissionDecision;
  label: string;
  /** Single-key shortcut shown in the modal keycap. */
  hint: string;
  tone: PermissionTone;
  description: string;
}

/** The only three answers the modal can send to `reply_permission`. */
export const PERMISSION_CHOICES: readonly PermissionChoice[] = [
  {
    decision: 'allow',
    label: 'Allow once',
    hint: 'Y',
    tone: 'primary',
    description: 'Run once, then ask again.',
  },
  {
    decision: 'allow_always',
    label: 'Always allow',
    hint: 'A',
    tone: 'secondary',
    description: 'Always allow for this target. Applies to this action across chats in the requesting project.',
  },
  {
    decision: 'deny',
    label: 'Deny',
    hint: 'N',
    tone: 'danger',
    description: 'Block and tell the agent.',
  },
] as const;

const DENY_CHOICE = PERMISSION_CHOICES[2] as PermissionChoice;

/**
 * T60: single-key shortcut for the modal's extra "Accept all in this chat"
 * action. It is not a wire decision (it answers `allow` and flips the chat's
 * access mode), so it lives beside — not inside — `PERMISSION_CHOICES`.
 */
export const ACCEPT_ALL_IN_CHAT_HINT = 'C';

/** True when a keypress should trigger "Accept all in this chat" (`c`). */
export function isAcceptAllInChatKey(key: string): boolean {
  return key.length === 1 && key.toLowerCase() === 'c';
}

/**
 * Map a keyboard key to a permission choice: `y` → allow, `a` → allow_always,
 * `n` or `Escape` → deny. Returns `null` for any other key.
 */
export function choiceForKey(key: string): PermissionChoice | null {
  switch (key.length === 1 ? key.toLowerCase() : key) {
    case 'y':
      return PERMISSION_CHOICES[0] as PermissionChoice;
    case 'a':
      return PERMISSION_CHOICES[1] as PermissionChoice;
    case 'n':
    case 'Escape':
    case 'Esc':
      return DENY_CHOICE;
    default:
      return null;
  }
}

/** Past-tense label used in the ledger notice once a request is resolved. */
export function permissionDecisionLabel(decision: PermissionDecision): string {
  switch (decision) {
    case 'allow':
      return 'Allowed once';
    case 'allow_always':
      return 'Always allowed';
    case 'deny':
      return 'Denied';
  }
}

/** Only exact native classifier targets identify a paid request. */
export function classificationRoute(
  action: PermissionAction, target: string,
): { provider: string; model: string } | null {
  if (action !== 'subagent') return null;
  switch (target) {
    case 'classify:openai/gpt-6-luna':
      return { provider: 'OpenAI', model: 'GPT-6 Luna' };
    case 'classify:google/gemini-decision-1':
      return { provider: 'Google', model: 'Gemini Decision 1' };
    case 'classify:google/gemini-decision-2':
      return { provider: 'Google', model: 'Gemini Decision 2' };
    default:
      return null;
  }
}

/** Human action label (`Edit`, `Shell`, `Web fetch`, …). */
export function permissionActionLabel(action: PermissionAction): string {
  switch (action) {
    case 'read':
      return 'Read';
    case 'edit':
      return 'Edit';
    case 'glob':
      return 'Glob';
    case 'grep':
      return 'Grep';
    case 'shell':
      return 'Shell';
    case 'webfetch':
      return 'Web fetch';
    case 'subagent':
      return 'Subagent';
    case 'mcp':
      return 'MCP';
    case 'browser':
      return 'Browser';
  }
}

/** Tone for a chosen answer (used for modal button styling). */
export function permissionDecisionTone(decision: PermissionDecision): PermissionTone {
  const match = PERMISSION_CHOICES.find((choice) => choice.decision === decision);
  return match?.tone ?? 'secondary';
}
