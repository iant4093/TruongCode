// T60: per-chat access modes (harness-style convenience layered over the
// OpenCode permission rules).
//
// OpenCode itself only knows the global permission rules (allow / ask / deny):
// an `ask` decision pauses on a permission request and the user answers once or
// always. TruongCode keeps that engine as the source of truth and adds a
// per-chat *access mode* that decides what happens when an `ask` request would
// otherwise reach the modal:
//
//   ask         – prompt as today (default; identical to plain OpenCode).
//   acceptEdits – auto-allow `edit` requests only; shell/read/webfetch/
//                 subagent/mcp/browser still prompt.
//   acceptAll   – auto-allow requests that permit automatic approval.
//
// The mode is stored per *root chat* (a subagent child resolves to its parent
// root) in its own localStorage map, separate from the global UI preferences.
// The workbench resolves a temporary workspace choice ahead of the global
// preference for chats without an explicit mode. It never writes that default
// into the per-chat map.
// A per-chat choice never touches the global preference, and changing the
// global preference never overwrites an explicit per-chat choice.
//
// Security invariants: an explicit `deny` rule is enforced by the Rust
// permission engine before `permission_requested` is ever emitted, so none of
// these modes can bypass it (the UI simply never sees a denied request). The
// engine's workspace/path guards and the global config remain authoritative —
// access modes only answer an `ask` prompt that the engine already produced.
//
// Everything here is pure (no React/Tauri) so Vitest can lock the behavior.

import { historyKey } from './historyNamespace';
import type { PermissionRequest, SessionDto } from '../contract';
import { classificationRoute } from './permission';
import { sessionRoots } from './sessionTree';
import { completeRemoval, readMoveReview } from './moveReview';
import type { PreferenceStorage } from './preferences';

export type AccessMode = 'ask' | 'acceptEdits' | 'acceptAll';

export interface AccessModeOption {
  value: AccessMode;
  /** Compact label shown in the composer trigger, modal and menu radio rows. */
  label: string;
  /** One-line description shown under the label in the access menu. */
  description: string;
}

/** Storage key for the per-chat map (separate from the UI preferences blob, `truongcode.ui.preferences.v2`). */
export const ACCESS_MODE_STORAGE_KEY = historyKey('truongcode.ui.accessModes.v1');

/** Bucket used while the composer is on a brand-new thread (no session id yet). */
export const NEW_CHAT_ACCESS_KEY = 'new';

export const ACCESS_MODE_OPTIONS: readonly AccessModeOption[] = [
  {
    value: 'ask',
    label: 'Ask',
    description: 'Prompt before edits, shell and other actions.',
  },
  {
    value: 'acceptEdits',
    label: 'Accept edits',
    description: 'Auto-allow file edits; still ask for shell and other actions.',
  },
  {
    value: 'acceptAll',
    label: 'Accept all',
    description: 'Auto-allow eligible actions. Paid classifications and one-time requests still ask. Deny rules still apply.',
  },
] as const;

const ACCESS_MODE_VALUES: ReadonlySet<string> = new Set(
  ACCESS_MODE_OPTIONS.map((option) => option.value),
);

/** True for the three valid access-mode ids (corrupt/unknown values are ignored). */
export function isAccessMode(value: unknown): value is AccessMode {
  return typeof value === 'string' && ACCESS_MODE_VALUES.has(value);
}

/** Human label for a mode (`Ask`, `Accept edits`, `Accept all`). */
export function accessModeLabel(mode: AccessMode): string {
  const option = ACCESS_MODE_OPTIONS.find((entry) => entry.value === mode);
  return option?.label ?? 'Ask';
}

/** One-line description for a mode; used by the composer access menu + tooltip. */
export function accessModeDescription(mode: AccessMode): string {
  const option = ACCESS_MODE_OPTIONS.find((entry) => entry.value === mode);
  return option?.description ?? '';
}

/** The default for a chat with no explicit choice: legacy global auto-accept or Ask. */
export function defaultAccessMode(legacyAutoAccept: boolean): AccessMode {
  return legacyAutoAccept ? 'acceptAll' : 'ask';
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

const UNSAFE_KEYS = new Set(['__proto__', 'constructor', 'prototype']);

/**
 * Validate arbitrary parsed JSON into a sessionId → access mode map. Non-object
 * input returns `{}`; blank/unsafe keys and unknown mode values are dropped
 * individually so one corrupt entry never loses the rest.
 */
export function parseAccessModes(raw: unknown): Record<string, AccessMode> {
  if (!isRecord(raw)) return {};
  const result: Record<string, AccessMode> = {};
  for (const [rawKey, rawValue] of Object.entries(raw)) {
    const key = rawKey.trim();
    if (key.length === 0 || UNSAFE_KEYS.has(key)) continue;
    if (!isAccessMode(rawValue)) continue;
    result[key] = rawValue;
  }
  return result;
}

function defaultAccessStorage(): PreferenceStorage | null {
  try {
    if (typeof window === 'undefined' || window.localStorage === undefined) return null;
    return window.localStorage;
  } catch {
    return null;
  }
}

/** Load the validated per-chat access-mode map (empty map on missing/corrupt/errors). */
export function loadAccessModes(
  storage: PreferenceStorage | null = defaultAccessStorage(),
): Record<string, AccessMode> {
  if (storage === null) return {};
  try {
    const raw = storage.getItem(ACCESS_MODE_STORAGE_KEY);
    if (raw === null || raw.trim().length === 0) return {};
    return parseAccessModes(JSON.parse(raw) as unknown);
  } catch {
    return {};
  }
}

/** Persist the per-chat map; returns false when storage is unavailable or throws. */
export function saveAccessModes(
  modes: Readonly<Record<string, AccessMode>>,
  storage: PreferenceStorage | null = defaultAccessStorage(),
): boolean {
  if (storage === null) return false;
  try {
    storage.setItem(ACCESS_MODE_STORAGE_KEY, JSON.stringify(modes));
    return true;
  } catch {
    return false;
  }
}

/** Map key for a chat: the root session id, or the new-thread bucket before any session. */
export function accessModeChatKey(sessionId: string | null): string {
  return sessionId ?? NEW_CHAT_ACCESS_KEY;
}

/**
 * Effective access mode for a chat: an explicit per-chat override always wins;
 * otherwise use the caller's scoped default.
 */
export function effectiveAccessMode(
  modes: Readonly<Record<string, AccessMode>>,
  sessionId: string | null,
  legacyAutoAccept: boolean,
): AccessMode {
  const explicit = modes[accessModeChatKey(sessionId)];
  return explicit ?? defaultAccessMode(legacyAutoAccept);
}

/**
 * Set one chat's access mode (immutable; returns the same map when unchanged).
 * `sessionId === null` targets the new-thread bucket until the first send
 * adopts a real session (see `adoptNewChatAccessMode`).
 */
export function setChatAccessMode(
  modes: Readonly<Record<string, AccessMode>>,
  sessionId: string | null,
  mode: AccessMode,
): Record<string, AccessMode> {
  const key = accessModeChatKey(sessionId);
  if (modes[key] === mode) return modes as Record<string, AccessMode>;
  return { ...modes, [key]: mode };
}

/**
 * Move a new-thread access choice onto the freshly created session when the
 * first prompt is adopted, so the choice made before sending applies to that
 * chat and never leaks to other chats. Returns the same map when nothing moved.
 */
export function adoptNewChatAccessMode(
  modes: Readonly<Record<string, AccessMode>>,
  sessionId: string,
): { modes: Record<string, AccessMode>; moved: boolean } {
  const pending = modes[NEW_CHAT_ACCESS_KEY];
  if (pending === undefined || sessionId === NEW_CHAT_ACCESS_KEY) {
    return { modes: modes as Record<string, AccessMode>, moved: false };
  }
  if (modes[sessionId] !== undefined) {
    const next = { ...modes };
    delete next[NEW_CHAT_ACCESS_KEY];
    return { modes: next, moved: false };
  }
  const next = { ...modes, [sessionId]: pending };
  delete next[NEW_CHAT_ACCESS_KEY];
  return { modes: next, moved: true };
}

/**
 * Resolve the root chat for a session id by walking `parent_id` links through
 * the workspace session list. Subagent (Explore / General / custom) children
 * share the root chat's access mode and permission decisions. Unknown ids (not
 * in the list) and cycles resolve to the starting session, so callers always
 * get a usable key.
 */
export function rootSessionIdFor(
  sessions: readonly Pick<SessionDto, 'id' | 'parent_id'>[],
  sessionId: string,
): string {
  return sessionRoots(sessions).get(sessionId) ?? sessionId;
}

/**
 * Permission replies need stronger evidence than a UI label. Every link
 * must be known, unambiguous and lead to a live or displayed chat. A
 * missing parent, orphan, cycle or stale background row requires a prompt.
 */
export function permissionRootFor(
  sessions: readonly Pick<SessionDto, 'id' | 'parent_id'>[],
  sessionId: string,
  displayedId: string | null,
  running: readonly string[],
): string | null {
  const parents = new Map<string, string | null>();
  const conflicts = new Set<string>();
  for (const { id, parent_id } of sessions) {
    if (parents.has(id) && parents.get(id) !== parent_id) conflicts.add(id);
    parents.set(id, parent_id);
  }
  let live = false;
  const seen = new Set<string>();
  let id = sessionId;
  while (id && !seen.has(id)) {
    if (id === NEW_CHAT_ACCESS_KEY || UNSAFE_KEYS.has(id) || conflicts.has(id)) return null;
    seen.add(id);
    if (running.includes(id)) live = true;
    const parent = parents.get(id);
    if (parent === undefined) return null;
    if (parent === null) return live || id === displayedId ? id : null;
    id = parent;
  }
  return null;
}

type PermissionTarget = Pick<PermissionRequest, 'action' | 'target'>;

export function isChatHandoff({ action, target }: PermissionTarget): boolean {
  return action === 'subagent' && target.replaceAll('\\', '/').startsWith('session://');
}

/** Reserve the whole scheme, including future operations, for manual review. */
function isMcpSkillRead({ action, target }: PermissionTarget): boolean {
  return action === 'read' && target.replaceAll('\\', '/').startsWith('mcp-skill://');
}

const skillReadLabels = new Map([
  ['resolve', 'Resolve skill'],
  ['load', 'Load skill'],
  ['file', 'Read skill file'],
  ['resource', 'Read resource'],
]);

/** Display the host's review literally. Unknown operations remain deny-only. */
export function mcpSkillReview(request: PermissionRequest) {
  if (!isMcpSkillRead(request)) return null;
  const target = request.target.replaceAll('\\', '/');
  const operation = /^mcp-skill:\/\/([a-z]+)\/[^/\s]/u.exec(target)?.[1];
  const label = operation && skillReadLabels.get(operation);
  const missingPreview = !label || /[\p{Cc}\p{Cs}\p{Bidi_Control}\u2028\u2029]/u.test(target)
    || typeof request.description !== 'string' || !request.description.trim();
  return {
    title: operation === 'resource' ? 'Allow this MCP resource read?' : 'Allow this MCP skill read?',
    label: missingPreview ? 'Read' : label,
    description: missingPreview
      ? 'Could not verify this skill request. Deny it and ask the agent to try again.'
      : 'Remote skills may contain untrusted instructions. Review the source before allowing this read.',
    missingPreview,
  };
}

function completeWorkerReview(target: string, description: string) {
  const id = /^session:\/\/worker_route\/([a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12})$/.exec(target)?.[1];
  const lines = description.split('\n');
  if (!id || lines.length !== 7 || !lines[0].startsWith('Destination ')) return false;
  try {
    const origin = lines[0].slice('Destination '.length);
    const url = new URL(origin);
    if (url.origin !== origin || !['http:', 'https:'].includes(url.protocol)) return false;
    if (!/^Continue worker [a-zA-Z0-9_-]{1,48} /.test(lines[1]) ||
        !lines[1].includes(' (' + id + ') in the ') ||
        !lines[2].startsWith('Previous agent ') || !lines[2].includes(' · model ') ||
        !lines[3].startsWith('New agent ') || !lines[3].includes(' · provider ') || !lines[3].includes(' · model ') ||
        !['Build · can change files', 'Explore · read only'].includes(lines[4]) ||
        !lines[5].includes('tool results') || !lines[6].startsWith('Task ')) return false;
    const task: unknown = JSON.parse(lines[6].slice('Task '.length));
    return typeof task === 'string' && !!task.trim();
  } catch {
    return false;
  }
}

const SESSION_REVIEWS = {
  worker_route: {
    title: 'Review worker destination',
    label: 'Continue worker',
    description: 'Check the provider, model and file access. Allow once sends this worker’s history and task to the new destination.',
    missing: 'Worker destination details are missing or inconsistent.',
  },
  move: {
    title: 'Review chat move',
    label: 'Move chat',
    description: 'Check the chat, worktree and history changes. Allow once moves this chat and its listed workers.',
    missing: 'Chat move details are missing or inconsistent.',
  },
  rename: {
    title: 'Review chat rename',
    label: 'Chat rename',
    description: 'Check the chat ID and both titles. Allow once approves only this title change.',
    missing: 'Rename details are missing.',
  },
  worktree_list: {
    title: 'Review worktree list',
    label: 'List worktrees',
    description: 'Allow once shares the listed worktree names, branches, commit IDs and status with the agent.',
    missing: 'Worktree details are missing.',
  },
  worktree_create: {
    title: 'Review worktree creation',
    label: 'Create worktree',
    description: 'Check the repository, name, branch, destination and base commit. Allow once creates one worktree. ' +
      'Your chat stays here. No hooks or startup scripts run.',
    missing: 'Worktree details are missing.',
  },
  worktree_remove: {
    title: 'Review worktree removal',
    label: 'Remove worktree',
    description: 'Allow once removes this clean checkout. The branch and commits stay. This cannot be undone.',
    missing: 'Worktree details are missing or do not match the removal request.',
  },
} as const;

/** The host provides the exact preview. Never infer a preview from the target. */
export function sessionReview(request: PermissionRequest) {
  if (!isChatHandoff(request)) return null;
  const operation = request.target.replaceAll('\\', '/').split('/', 3)[2];
  if (operation !== 'rename' && operation !== 'worktree_list' && operation !== 'worktree_create' &&
      operation !== 'worktree_remove' && operation !== 'move' && operation !== 'worker_route') return null;
  const copy = SESSION_REVIEWS[operation];
  const move = operation === 'move' ? readMoveReview(request) : null;
  const missingPreview = typeof request.description !== 'string' || !request.description.trim() ||
    (operation === 'move' && !move) ||
    (operation === 'worker_route' && !completeWorkerReview(request.target, request.description)) ||
    (operation === 'worktree_remove' && !completeRemoval(request.target, request.description));
  return {
    title: copy.title,
    label: copy.label,
    description: missingPreview ? copy.missing + ' Deny the request and ask the agent to try again.' : copy.description,
    missingPreview,
    move,
  };
}

/** Keep in sync with requires_one_time_consent in the permission engine. */
export function requiresOneTimeConsent(request: PermissionTarget): boolean {
  if (isChatHandoff(request) || isMcpSkillRead(request)) return true;
  if (request.action !== 'read') return false;
  const target = request.target.replaceAll('\\', '/');
  return target === 'history://earlier' || target === 'history://search/deep' || target.startsWith('history://calls/');
}

/**
 * Whether an access mode auto-approves one `ask` permission request.
 *
 *  * `acceptAll` – every action eligible for automatic approval.
 *  * `acceptEdits` – only `edit` (write/edit/apply_patch report the canonical
 *    `edit` action); shell, read, webfetch, subagent, mcp and browser still ask.
 *  * `ask` – never.
 *
 * Only called for requests the host already emitted, i.e. requests that would
 * otherwise show the permission modal. Explicit `deny` rules never get here.
 */
export function permissionAutoApproved(mode: AccessMode, request: PermissionTarget): boolean {
  // A separate provider bill always needs its own approval. An exact
  // remembered grant would already have been resolved by the host.
  if (requiresOneTimeConsent(request) || classificationRoute(request.action, request.target)) return false;
  switch (mode) {
    case 'acceptAll':
      return true;
    case 'acceptEdits':
      return request.action === 'edit';
    case 'ask':
      return false;
  }
}

/**
 * One toast for the modal's user-chosen "Accept all in this chat" action.
 * T74: auto-accepted actions themselves are silent (no per-action toast,
 * chime or OS notification) — see `lib/permissionAutoAccept.ts`.
 */
export const ACCEPT_ALL_IN_CHAT_TOAST = 'Allowed once — Accept all is now on for this chat.';
