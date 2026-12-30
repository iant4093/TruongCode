// Pure composer completion logic: `/` slash-command detection and filtering,
// `@` mention detection (skills, custom primary agents, sessions, workspace
// files), fuzzy ranking and draft insertion.
//
// No React, DOM or Tauri here so every rule is unit-testable and shared by
// `Composer.tsx` (popup rendering) and `App.tsx` (command execution).

import { commandArgumentMask, type AttachmentChoice, type CommandArgumentSource } from './attachmentMentions';
import type { PendingAttachment } from './attachments';
import type { CatalogMention } from './catalogMentions';
import type {
  AgentOption,
  ComposerCommand,
  ComposerMcpPrompt,
  ComposerMenu,
  ComposerSkill,
  HomeSession,
} from '../contract';
import {
  MAX_SESSION_ITEMS,
  filterMentionSessions,
  isMentionableSessionId,
  sessionQueryId,
} from './sessionMentions';

export { MAX_SESSION_ITEMS };

/**
 * Maximum number of workspace-file rows (`@` mentions) rendered in the
 * composer popup; larger sets scroll inside the popup.
 */
export const MAX_COMPOSER_ITEMS = 10;

/**
 * Maximum number of slash-command rows rendered in the composer popup. The
 * built-in desktop commands, including both speed aliases, fit before
 * truncation. Custom commands and MCP prompts remain searchable. The popup
 * itself is height-capped and scrolls when the composer sits low in a short
 * viewport (e.g. 940×640 empty state). Typing filters the full command list.
 */
export const MAX_SLASH_ITEMS = 25;

/**
 * Maximum number of skill rows offered in the `@` mention popup. Skills are
 * listed before files (OpenCode orders references and skills ahead of file
 * suggestions); the popup is height-capped and scrolls on short viewports.
 */
export const MAX_SKILL_ITEMS = 6;

/**
 * Maximum number of custom primary-agent rows in the `@` popup **Agents**
 * group (T65). Only custom primaries are offered — Build is the default and is
 * selected from the composer agent picker, not by mentioning.
 */
export const MAX_AGENT_ITEMS = 6;

/**
 * Non-selectable empty-state text for the `@` popup when nothing matches and
 * the workspace has mentionable skills, sessions and files.
 */
export const MENTION_EMPTY_LABEL = 'No matching files, skills, or sessions';
/** Empty-state text when skills and sessions exist but neither matches. */
export const MENTION_EMPTY_LABEL_SKILLS = 'No matching files or skills';
/** Empty-state text when sessions exist but no skill or session matches. */
export const MENTION_EMPTY_LABEL_SESSIONS = 'No matching files or sessions';
/** Empty-state text when the workspace has no mentionable skills at all. */
export const MENTION_EMPTY_LABEL_FILES_ONLY = 'No matching files';

/** Group headings rendered above the `@` popup rows, in display order. */
export const MENTION_GROUP_LABELS = {
  attachment: 'Attachments',
  skill: 'Skills',
  agent: 'Agents',
  session: 'Sessions',
  file: 'Files',
  project: 'Projects',
  model: 'Models',
} as const;

/** Placeholder for the workbench composer, matching opencode's prompt. */
export const COMPOSER_PLACEHOLDER = 'Ask anything…';
/** Placeholder while a turn is running: Enter queues instead of sending (T23). */
export const COMPOSER_QUEUE_PLACEHOLDER = 'Queue a follow-up…';
/** Placeholder while a turn is running with Follow-up behavior = Steer (T55, default). */
export const COMPOSER_STEER_PLACEHOLDER = 'Steer the agent…';

/** Prompt prefilled by `/review` (fills the draft only; never sent). */
export const REVIEW_PROMPT =
  'Review the current uncommitted diff for bugs, regressions, and missed edge cases. Be specific about file and line.';

/** Prompt prefilled by `/init` (fills the draft only; never sent). */
export const INIT_PROMPT =
  'Analyze this repository and create or update an AGENTS.md file describing its architecture, conventions, build and test commands, and the rules an AI coding agent should follow. Keep it concise and accurate to the codebase.';

/** An active composer popup trigger: a slash command query or an `@` mention. */
export type ComposerTrigger =
  | { kind: 'slash'; query: string; start: number; end: number }
  | { kind: 'mention'; query: string; start: number; end: number };

/** A `@` mention token span in the draft. */
export interface MentionSpan {
  query: string;
  start: number;
  end: number;
}

/**
 * Query for the slash-command menu: the draft must start with `/` and the
 * command token must not contain whitespace yet. `/pl` → `pl`, `/` → `''`;
 * `/plan foo` or `hello /plan` → `null` (menu closed).
 */
export function slashQuery(draft: string): string | null {
  const match = /^\/(\S*)$/.exec(draft);
  return match ? (match[1] ?? '') : null;
}

/**
 * Detect an active `@` mention token at the caret: `@` at the start of the
 * draft or right after whitespace, followed by non-whitespace characters up
 * to the caret (`(?:^|\s)@([^\s]*)$`). Returns the token span so selection can
 * replace exactly `@query` and keep any text after the caret.
 */
export function mentionQuery(draft: string, caret: number): MentionSpan | null {
  const position = Math.max(
    0,
    Math.min(draft.length, Number.isFinite(caret) ? Math.trunc(caret) : draft.length),
  );
  const before = draft.slice(0, position);
  const match = /(?:^|\s)@([^\s]*)$/.exec(before);
  if (!match) return null;
  const query = match[1] ?? '';
  return { query, start: position - query.length - 1, end: position };
}

/**
 * Active popup trigger for the current draft + caret. Slash commands win when
 * the draft starts with `/`; otherwise an `@` token at the caret opens file
 * suggestions. Only one popup is ever open.
 */
export function detectComposerTrigger(draft: string, caret: number): ComposerTrigger | null {
  const slash = slashQuery(draft);
  if (slash !== null) {
    return { kind: 'slash', query: slash, start: 0, end: draft.length };
  }
  const mention = mentionQuery(draft, caret);
  return mention ? { kind: 'mention', ...mention } : null;
}

/**
 * Case-insensitive subsequence match. Returns the matched UTF-16 indices in
 * `candidate` (in order), or `null` when `query` is not a subsequence. An
 * empty query always matches.
 */
export function subsequenceMatch(query: string, candidate: string): number[] | null {
  if (query.length === 0) return [];
  const needle = query.toLowerCase();
  const haystack = candidate.toLowerCase();
  const indices: number[] = [];
  let from = 0;
  for (const char of needle) {
    const found = haystack.indexOf(char, from);
    if (found < 0) return null;
    indices.push(found);
    from = found + 1;
  }
  return indices;
}

function commandScore(command: ComposerCommand, needle: string): number | null {
  const name = command.name.toLowerCase();
  const description = command.description.toLowerCase();
  let score: number | null = null;
  if (name === needle || (command.builtin && name === 'btw' && needle === 'side')) {
    score = 1000;
  } else if (name.startsWith(needle)) {
    score = 800 - (name.length - needle.length);
  } else {
    const at = name.indexOf(needle);
    if (at >= 0) {
      score = 600 - at * 10 - (name.length - needle.length);
    } else {
      const indices = subsequenceMatch(needle, name);
      if (indices) {
        let gaps = 0;
        for (let index = 1; index < indices.length; index += 1) {
          gaps += indices[index] - indices[index - 1] - 1;
        }
        score = 400 - gaps * 5 - indices[0] * 2 - (name.length - needle.length);
      }
    }
  }
  if (description.includes(needle)) {
    const at = description.indexOf(needle);
    const descriptionScore = 200 - at * 2;
    score = score === null ? descriptionScore : Math.max(score, descriptionScore);
  }
  return score;
}

/**
 * Filter slash commands by the typed query, matching the command name first
 * (exact → prefix → substring → subsequence) and the description (substring)
 * as a fallback. Empty queries keep palette order; results are capped at
 * `limit` (default [`MAX_SLASH_ITEMS`]).
 */
export function filterCommands(
  commands: readonly ComposerCommand[],
  query: string,
  limit: number = MAX_SLASH_ITEMS,
): ComposerCommand[] {
  if (limit <= 0) return [];
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) return commands.slice(0, limit);
  const ranked: Array<{ command: ComposerCommand; score: number; index: number }> = [];
  commands.forEach((command, index) => {
    const score = commandScore(command, needle);
    if (score !== null) {
      ranked.push({ command, score, index });
    }
  });
  ranked.sort((left, right) => right.score - left.score || left.index - right.index);
  return ranked.slice(0, limit).map((entry) => entry.command);
}

function fileScore(path: string, needle: string): number | null {
  const haystack = path.toLowerCase();
  const at = haystack.indexOf(needle);
  if (at >= 0) {
    // Substring hits always outrank scattered subsequence hits; an earlier hit
    // and a path closer to the query length win.
    return 5000 - Math.min(at, 40) * 10 - Math.min(haystack.length - needle.length, 100);
  }
  const indices = subsequenceMatch(needle, haystack);
  if (!indices) return null;
  let score = 300;
  for (let position = 0; position < indices.length; position += 1) {
    const index = indices[position];
    const previous = indices[position - 1];
    const boundary =
      index === 0 || ['/', '\\', '_', '-', '.', ' ', ':'].includes(haystack[index - 1] ?? '');
    if (boundary) score += 15;
    if (previous !== undefined) {
      if (index === previous + 1) {
        score += 20;
      } else {
        score -= Math.min(index - previous - 1, 20);
      }
    }
  }
  score -= Math.min(haystack.length - needle.length, 40);
  return score;
}

/**
 * Filter and rank workspace files for an `@` query: case-insensitive substring
 * matches first (earlier and shorter paths rank higher), then subsequence
 * fuzzy matches scored on boundaries/consecutive runs. Open tabs can rank
 * first within a match class, after literal matches. Empty queries keep the
 * supplied order; results are capped at `limit` (default
 * [`MAX_COMPOSER_ITEMS`]).
 */
export function filterWorkspaceFiles(
  files: readonly string[],
  query: string,
  limit: number = MAX_COMPOSER_ITEMS,
  openPaths: readonly string[] = [],
): string[] {
  if (limit <= 0) return [];
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) return files.slice(0, limit);
  const tabs = openPaths.length ? new Map(openPaths.map((path, index) => [path, index])) : null;
  const ranked: Array<{ path: string; score: number; match: number; tab: number }> = [];
  files.forEach(path => {
    const score = fileScore(path, needle);
    if (score !== null) {
      const lower = tabs ? path.toLowerCase() : '';
      const match = !tabs || path === query ? 0 : lower === needle ? 1
        : lower.endsWith('/' + needle) ? 2 : lower.includes(needle) ? 3 : 4;
      ranked.push({ path, score, match, tab: tabs?.get(path) ?? openPaths.length });
    }
  });
  ranked.sort(
    (left, right) =>
      left.match - right.match ||
      left.tab - right.tab ||
      right.score - left.score ||
      left.path.length - right.path.length ||
      left.path.localeCompare(right.path),
  );
  return ranked.slice(0, limit).map((entry) => entry.path);
}

/**
 * Whether a loaded skill id can be inserted as an `@<id>` mention token.
 *
 * The mention trigger is whitespace-delimited (`(?:^|\s)@([^\s]*)$`), so an
 * id containing whitespace could not be selected as one token, and a leading
 * `@` would render as `@@id`. Such skills stay available to the model through
 * the system-prompt listing and the `skill` tool; they are simply not offered
 * in the mention popup.
 */
export function isMentionableSkillId(id: string): boolean {
  return id.length > 0 && !/\s/.test(id) && !id.startsWith('@');
}

interface SkillFieldWeights {
  exact: number;
  prefix: number;
  substring: number;
  subsequence: number;
}

/** Score one lowercase skill field against `needle` (exact > prefix > substring > subsequence). */
function skillFieldScore(haystack: string, needle: string, weights: SkillFieldWeights): number | null {
  if (haystack.length === 0) return null;
  if (haystack === needle) return weights.exact;
  if (haystack.startsWith(needle)) {
    return weights.prefix - Math.min(haystack.length - needle.length, 40);
  }
  const at = haystack.indexOf(needle);
  if (at >= 0) {
    return weights.substring - Math.min(at, 40) * 4 - Math.min(haystack.length - needle.length, 40);
  }
  const indices = subsequenceMatch(needle, haystack);
  if (!indices) return null;
  let gaps = 0;
  for (let index = 1; index < indices.length; index += 1) {
    gaps += indices[index] - indices[index - 1] - 1;
  }
  return (
    weights.subsequence -
    gaps * 4 -
    Math.min(indices[0] ?? 0, 20) * 2 -
    Math.min(haystack.length - needle.length, 40)
  );
}

export interface RemoteSkill {
  scope: 'mcp';
  id: string;
  server: string;
  revision: string;
}
type MentionSkill = ComposerSkill | RemoteSkill;

function skillScore(skill: MentionSkill, needle: string): number | null {
  const id = skill.id.toLowerCase();
  const name = skill.scope === 'mcp' ? id.slice(id.indexOf(':') + 1) : (skill.name ?? '').toLowerCase();
  const description = skill.scope === 'mcp' ? '' : (skill.description ?? '').toLowerCase();
  // Id/name matches always outrank description matches; the description is a
  // case-insensitive substring fallback ("what does this skill do?").
  const primary = [
    skillFieldScore(id, needle, { exact: 1200, prefix: 1000, substring: 800, subsequence: 550 }),
    skillFieldScore(name, needle, { exact: 1150, prefix: 950, substring: 760, subsequence: 520 }),
  ].filter((score): score is number => score !== null);
  if (primary.length > 0) return Math.max(...primary);
  const at = description.indexOf(needle);
  if (at < 0) return null;
  return 400 - Math.min(at * 2, 80) - Math.min(description.length - needle.length, 40);
}

/**
 * Filter and rank loaded skills for an `@` query: id/name matches (exact →
 * prefix → substring → subsequence, case-insensitive) always outrank a
 * description substring fallback, so users can also find a skill by what it
 * does. An empty query keeps the host's sorted id order; results are capped
 * at `limit` (default [`MAX_SKILL_ITEMS`]). Ties keep host order.
 */
export function filterSkills<T extends MentionSkill>(
  skills: readonly T[],
  query: string,
  limit: number = MAX_SKILL_ITEMS,
): T[] {
  if (limit <= 0) return [];
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) return skills.slice(0, limit);
  const ranked: Array<{ skill: T; score: number; index: number }> = [];
  skills.forEach((skill, index) => {
    const score = skillScore(skill, needle);
    if (score !== null) ranked.push({ skill, score, index });
  });
  ranked.sort((left, right) => right.score - left.score || left.index - right.index);
  return ranked.slice(0, limit).map((entry) => entry.skill);
}

/** Actionable rows precede informational text in the `@` menu. */
export type MentionItem =
  | { kind: 'attachment'; choice: AttachmentChoice }
  | { kind: 'skill'; skill: MentionSkill }
  | { kind: 'agent'; agent: AgentOption }
  | { kind: 'session'; session: HomeSession }
  | { kind: 'file'; path: string }
  | CatalogMention;

/**
 * One rendered `@` popup section. `start` is the flat keyboard-index of the
 * group's first row in the popup list (groups are contiguous, in the order
 * returned by [`buildMentionItems`]).
 */
export interface MentionGroup {
  kind: MentionItem['kind'];
  label: string;
  start: number;
  items: MentionItem[];
}

/**
 * Filter and rank custom primary agents for an `@` query: name matches (exact →
 * prefix → substring → subsequence) outrank a description substring fallback
 * ("coach" or "review"), case-insensitive. Empty queries keep host order and
 * cap at `limit` (default [`MAX_AGENT_ITEMS`]); ties keep host order.
 */
export function filterAgents(
  agents: readonly AgentOption[],
  query: string,
  limit: number = MAX_AGENT_ITEMS,
): AgentOption[] {
  if (limit <= 0) return [];
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) return agents.slice(0, limit);
  const ranked: Array<{ agent: AgentOption; score: number; index: number }> = [];
  agents.forEach((agent, index) => {
    const name = agent.name.toLowerCase();
    const description = (agent.description ?? '').toLowerCase();
    let score: number | null = null;
    if (name === needle) score = 1200;
    else if (name.startsWith(needle)) score = 1000 - Math.min(name.length - needle.length, 40);
    else if (name.includes(needle)) {
      score = 800 - Math.min(name.indexOf(needle), 40) * 4 - Math.min(name.length - needle.length, 40);
    } else {
      const indices = subsequenceMatch(needle, name);
      if (indices) {
        let gaps = 0;
        for (let at = 1; at < indices.length; at += 1) {
          gaps += indices[at] - indices[at - 1] - 1;
        }
        score = 550 - gaps * 4 - Math.min(indices[0] ?? 0, 20) * 2;
      } else {
        const descriptionAt = description.indexOf(needle);
        if (descriptionAt >= 0) {
          score = 400 - Math.min(descriptionAt * 2, 80) - Math.min(description.length - needle.length, 40);
        }
      }
    }
    if (score !== null) ranked.push({ agent, score, index });
  });
  ranked.sort((left, right) => right.score - left.score || left.index - right.index);
  return ranked.slice(0, limit).map((entry) => entry.agent);
}

/**
 * Build the flat, keyboard-navigable `@` popup list: matching **Skills** first
 * (mentionable ids only, T33), then custom primary **Agents** (T65), then
 * matching **Sessions** (top-level only, newest first, T44), then matching
 * **Files** exactly as before. Empty queries keep host order and cap each
 * group; any other query ranks each group independently. Only custom primary
 * agents are offered (Build is implicit), and selecting an agent sets the
 * chat's agent instead of inserting a token. The active thread and
 * archived/hidden/pending-delete rows are filtered by the caller
 * (`selectMentionSessions` in `App.tsx`).
 */
export function buildMentionItems(
  files: readonly string[],
  skills: readonly MentionSkill[],
  sessions: readonly HomeSession[],
  query: string,
  limits: { skills?: number; sessions?: number; files?: number; agents?: number } = {},
  agents: readonly AgentOption[] = [],
  fileQuery = query,
  openPaths: readonly string[] = [],
): MentionItem[] {
  const skillLimit = limits.skills ?? MAX_SKILL_ITEMS;
  const agentLimit = limits.agents ?? MAX_AGENT_ITEMS;
  const sessionLimit = limits.sessions ?? MAX_SESSION_ITEMS;
  const fileLimit = limits.files ?? MAX_COMPOSER_ITEMS;
  if (sessionQueryId(query)) {
    return filterMentionSessions(sessions, query, sessionLimit).map(session => ({ kind: 'session', session }));
  }
  const mentionable = skills.filter((skill) => isMentionableSkillId(skill.id));
  const skillItems: MentionItem[] = filterSkills(mentionable, query, skillLimit).map((skill) => ({
    kind: 'skill' as const,
    skill,
  }));
  const agentItems: MentionItem[] = filterAgents(agents, query, agentLimit).map((agent) => ({
    kind: 'agent' as const,
    agent,
  }));
  const mentionableSessions = sessions.filter(
    (session) => session.parent_id === null && isMentionableSessionId(session.id),
  );
  const sessionItems: MentionItem[] = filterMentionSessions(
    mentionableSessions,
    query,
    sessionLimit,
  ).map((session) => ({ kind: 'session' as const, session }));
  const fileItems: MentionItem[] = filterWorkspaceFiles(files, fileQuery, fileLimit, openPaths).map((path) => ({
    kind: 'file' as const,
    path,
  }));
  return [...skillItems, ...agentItems, ...sessionItems, ...fileItems];
}

/**
 * Split actions followed by informational text into the visible sections
 * with their flat keyboard indices. Empty groups are omitted.
 */
export function groupMentionItems(items: readonly MentionItem[]): MentionGroup[] {
  const groups: MentionGroup[] = [];
  let start = 0;
  const attachments = items.filter((item) => item.kind === 'attachment');
  if (attachments.length) {
    groups.push({ kind: 'attachment', label: MENTION_GROUP_LABELS.attachment, start, items: attachments });
    start += attachments.length;
  }
  const skills = items.filter((item): item is Extract<MentionItem, { kind: 'skill' }> => item.kind === 'skill');
  if (skills.length > 0) {
    groups.push({ kind: 'skill', label: MENTION_GROUP_LABELS.skill, start, items: skills });
    start += skills.length;
  }
  const agents = items.filter((item): item is Extract<MentionItem, { kind: 'agent' }> => item.kind === 'agent');
  if (agents.length > 0) {
    groups.push({ kind: 'agent', label: MENTION_GROUP_LABELS.agent, start, items: agents });
    start += agents.length;
  }
  const sessions = items.filter(
    (item): item is Extract<MentionItem, { kind: 'session' }> => item.kind === 'session',
  );
  if (sessions.length > 0) {
    groups.push({ kind: 'session', label: MENTION_GROUP_LABELS.session, start, items: sessions });
    start += sessions.length;
  }
  const files = items.filter((item): item is Extract<MentionItem, { kind: 'file' }> => item.kind === 'file');
  if (files.length > 0) {
    groups.push({ kind: 'file', label: MENTION_GROUP_LABELS.file, start, items: files });
    start += files.length;
  }
  for (const kind of ['project', 'model'] as const) {
    const rows = items.filter(item => item.kind === kind);
    if (rows.length > 0) {
      groups.push({ kind, label: MENTION_GROUP_LABELS[kind], start, items: rows });
      start += rows.length;
    }
  }
  return groups;
}

/**
 * Empty-state text for an `@` query with no matches: names only the sections
 * the workspace can actually offer (mentionable skills / custom primary agents
 * / sessions), so a skill-less, agent-less, session-less workspace keeps the
 * original "No matching files" wording.
 */
export function mentionEmptyLabel(
  skills: readonly MentionSkill[],
  sessions: readonly HomeSession[] = [],
  agents: readonly AgentOption[] = [],
  hasAttachments = false,
): string {
  const hasSkills = skills.some((skill) => isMentionableSkillId(skill.id));
  const hasAgents = agents.length > 0;
  const hasSessions = sessions.some(
    (session) => session.parent_id === null && isMentionableSessionId(session.id),
  );
  if (!hasSkills && !hasAgents && !hasSessions && !hasAttachments) return MENTION_EMPTY_LABEL_FILES_ONLY;
  const parts = ['files'];
  if (hasAttachments) parts.push('attachments');
  if (hasSkills) parts.push('skills');
  if (hasAgents) parts.push('agents');
  if (hasSessions) parts.push('sessions');
  if (parts.length === 2) return `No matching ${parts[0]} or ${parts[1]}`;
  return `No matching ${parts.slice(0, -1).join(', ')}, or ${parts[parts.length - 1]}`;
}

/**
 * Step the highlighted `@` popup row by `delta` (+1 ArrowDown / -1 ArrowUp),
 * wrapping at both ends. The flat list spans the Skills, Sessions and Files
 * groups in order, so keyboard navigation crosses group boundaries naturally.
 */
export function stepMentionIndex(active: number, delta: number, count: number): number {
  if (count <= 0) return 0;
  const current = Math.min(Math.max(active, 0), count - 1);
  return (current + delta + count) % count;
}

/**
 * Replace the active `@query` token with `@path ` and return the new draft plus
 * the caret position right after the inserted trailing space. Any text after
 * the caret is preserved.
 *
 * Skill mentions reuse this with the skill id as the token: selecting
 * `release-notes` inserts `@release-notes ` — the OpenCode-style mention text
 * that the runtime system-prompt guidance tells the model to load with the
 * `skill` tool. Session mentions pass `session:<uuid>`, inserting
 * `@session:<uuid> ` (plain prompt text; the runtime never expands the other
 * session's transcript). Catalog rows insert their reviewed text verbatim
 * without the trigger, so it cannot become a workspace mention.
 */
export function applyMention(
  draft: string,
  mention: Pick<MentionSpan, 'start' | 'end'>,
  target: string | CatalogMention,
): { value: string; caret: number } {
  const start = Math.max(0, Math.min(draft.length, mention.start));
  const end = Math.max(start, Math.min(draft.length, mention.end));
  const insertion = typeof target === 'string' ? `@${target} ` : target.text + ' ';
  return {
    value: `${draft.slice(0, start)}${insertion}${draft.slice(end)}`,
    caret: start + insertion.length,
  };
}

/**
 * Remove the active `@query` mention token without inserting anything (T65:
 * selecting an `@agent` row sets the chat's agent instead of leaving a stray
 * `@coach` token in the prompt). Collapses the doubled space at the junction
 * and returns the caret where the token started.
 */
export function removeMention(
  draft: string,
  mention: Pick<MentionSpan, 'start' | 'end'>,
): { value: string; caret: number } {
  const start = Math.max(0, Math.min(draft.length, mention.start));
  const end = Math.max(start, Math.min(draft.length, mention.end));
  let value = `${draft.slice(0, start)}${draft.slice(end)}`;
  let caret = start;
  // If removing the token leaves two spaces (or a leading space) at the
  // junction, drop one so the prompt stays clean.
  if (
    value[start] === ' ' &&
    (start === 0 || value[start - 1] === ' ' || value[start - 1] === '\n')
  ) {
    value = `${value.slice(0, start)}${value.slice(start + 1)}`;
  } else if (start === value.length && start > 0 && value[start - 1] === ' ') {
    // Token sat at the end of a word (`explain @co`): drop the separating
    // space too so the draft ends cleanly.
    value = value.slice(0, start - 1);
    caret = start - 1;
  }
  return { value, caret };
}

/**
 * Replace the active slash token with `replacement` (the empty string when a
 * command consumes the query, or a command template that should be edited
 * before sending). Returns the new draft and the caret at its end.
 */
export function applySlash(replacement = ''): { value: string; caret: number } {
  return { value: replacement, caret: replacement.length };
}

/**
 * Prompt prefilled by a template-less desktop command, or `null` when the
 * command performs an action directly.
 */
export function commandPrefill(name: string): string | null {
  switch (name.trim().toLowerCase()) {
    case 'cd':
      return '/cd ';
    case 'review':
      return REVIEW_PROMPT;
    case 'init':
      return INIT_PROMPT;
    default:
      return null;
  }
}

/** The argument is a literal directory, never a shell command. Empty means
 * show usage. A non-command returns undefined and --reset maps to IPC null. */
export function directoryArgument(text: string): string | null | undefined {
  const draft = text.trim();
  if (!/^\/cd(?:\s|$)/i.test(draft)) return undefined;
  const argument = draft.slice(3).trim();
  return argument === '--reset' ? null : argument;
}

/** Only suggest ancestors of already indexed workspace-relative files. */
export function indexedDirectories(files: readonly string[]): string[] {
  const directories = new Set<string>();
  for (const file of files) {
    if (/^[a-z]:|[\\\p{Cc}]/iu.test(file)) continue;
    const parts = file.split('/');
    if (parts.some((part) => !part || part === '.' || part === '..')) continue;
    parts.pop();
    let path = '';
    for (const part of parts) {
      path = path ? `${path}/${part}` : part;
      directories.add(path);
    }
  }
  return [...directories];
}

/** Fallback definitions for commands the desktop executes directly. */
const DESKTOP_COMMANDS: Record<string, ComposerCommand> = {
  todos: {
    name: 'todos',
    description: 'Show the working plan and task progress for this chat',
    hint: null,
    template: null,
    builtin: true,
  },
  goal: {
    name: 'goal',
    description: 'Manage a goal for this chat',
    hint: '[objective | status | pause | resume | clear]',
    template: null,
    builtin: true,
  },
  btw: {
    name: 'btw',
    description: 'Ask a side question without adding it to this chat (also /side)',
    hint: '[question]',
    template: null,
    builtin: true,
  },
  compact: {
    name: 'compact',
    description: 'Compact the conversation context',
    hint: null,
    template: null,
    builtin: true,
  },
  undo: {
    name: 'undo',
    description: 'Restore the latest file snapshot',
    hint: null,
    template: null,
    builtin: true,
  },
  redo: {
    name: 'redo',
    description: 'Redo the most recently undone snapshot',
    hint: null,
    template: null,
    builtin: true,
  },
  new: {
    name: 'new',
    description: 'Start a fresh session',
    hint: null,
    template: null,
    builtin: true,
  },
  review: {
    name: 'review',
    description: 'Review the current changes for bugs and regressions',
    hint: null,
    template: null,
    builtin: true,
  },
  init: {
    name: 'init',
    description: 'Create or update AGENTS.md for this repo',
    hint: null,
    template: null,
    builtin: true,
  },
  settings: {
    name: 'settings',
    description: 'Open Settings',
    hint: null,
    template: null,
    builtin: true,
  },
  secret: {
    name: 'secret',
    description: 'Add a shell secret in a masked dialog',
    hint: '[NAME]',
    template: null,
    builtin: true,
  },
  connect: {
    name: 'connect',
    description: 'Open provider and API key setup',
    hint: null,
    template: null,
    builtin: true,
  },
  model: {
    name: 'model',
    description: 'Switch the active model',
    hint: null,
    template: null,
    builtin: true,
  },
  agent: {
    name: 'agent',
    description: 'Cycle the primary agent or select one by name',
    hint: '[name]',
    template: null,
    builtin: true,
  },
  rename: {
    name: 'rename',
    description: 'Rename the current session',
    hint: '[title]',
    template: null,
    builtin: true,
  },
  export: {
    name: 'export',
    description: 'Copy the current session as JSON to the clipboard',
    hint: null,
    template: null,
    builtin: true,
  },
  import: {
    name: 'import',
    description: 'Import a session JSON file as a new thread',
    hint: null,
    template: null,
    builtin: true,
  },
  open: {
    name: 'open',
    description: 'Open the command palette',
    hint: null,
    template: null,
    builtin: true,
  },
  fork: {
    name: 'fork',
    description: 'Fork the current session (copy its history)',
    hint: null,
    template: null,
    builtin: true,
  },
  cd: {
    name: 'cd',
    description: 'Change this chat’s directory inside the workspace',
    hint: '<path> or --reset',
    template: null,
    builtin: true,
  },
  // T69: OpenCode-style slash extras backed by existing real shell actions.
  terminal: {
    name: 'terminal',
    description: 'Show or hide the terminal panel',
    hint: null,
    template: null,
    builtin: true,
  },
  mcp: {
    name: 'mcp',
    description: 'Open MCP servers in Settings',
    hint: null,
    template: null,
    builtin: true,
  },
  reload: {
    name: 'reload',
    description: 'Reload settings, agents and skills from disk',
    hint: null,
    template: null,
    builtin: true,
  },
};

export function hasCommandControl(text: string): boolean {
  return /[\p{Cc}\p{Bidi_Control}\p{Zl}\p{Zp}\u200b\ufeff]/u.test(text);
}

/**
 * A typed or pasted action can bypass the popup (Send button, Esc, queue,
 * steer, key remapping). Identify only exact local names. The caller resolves
 * workspace overrides before using the argument or showing a usage error.
 * /secret, /connect, /cd, /goal and /btw (/side) have their own parsers and privacy checks.
 */
export function desktopAction(text: string): { name: string; words: string; error?: string } | null {
  const token = /^\s*\/([a-z0-9_-]+)(?=$|[\s=\p{Cc}\p{Cf}])/iu.exec(text);
  if (!token) return null;
  const name = token[1].toLowerCase();
  if (name === 'secret' || name === 'connect' || name === 'cd' || name === 'btw' || name === 'side' || name === 'goal') return null;
  if (!(Object.hasOwn(DESKTOP_COMMANDS, name) || name === 'speed' || name === 'fast')) return null;
  // Check the untrimmed input. Tabs, line breaks and directional controls
  // must never disappear silently from an inline title or agent id.
  if (hasCommandControl(text)) {
    return { name, words: '', error: 'Use one line without control characters.' };
  }
  const rest = text.slice(token[0].length);
  const words = rest.trim();
  if ((name === 'undo' || name === 'redo') && /^ +turn *$/i.test(rest)) return { name, words: 'turn' };
  if (words && (!/^\s/u.test(rest) || (name !== 'agent' && name !== 'rename'))) {
    return { name, words: '', error: 'Check the arguments for /' + name + '.' };
  }
  return { name, words };
}

/** Only an explicit argument opts into the reviewed conversation history.
 * Bare commands remain the independent file snapshot actions. */
export function turnCommand(input: string): 'undo' | 'redo' | null {
  if (!/^\s*\/(?:un|re)do /i.test(input)) return null;
  const action = desktopAction(input);
  return action?.words === 'turn' && (action.name === 'undo' || action.name === 'redo') ? action.name : null;
}

/** A separate completion keeps a file-only command and its reviewed
 * argument visibly distinct. Never offer it for a shadowing template. */
export function filterCommandPopup(
  commands: readonly ComposerCommand[], query: string, limit = MAX_SLASH_ITEMS,
): ComposerCommand[] {
  if (!query) return filterCommands(commands, query, limit);
  const options = [...commands];
  for (const name of ['undo', 'redo']) {
    const expanded = name + ' turn';
    if (commands.some(row => row.builtin && row.name === name) &&
        !commands.some(row => row.name.toLowerCase() === expanded)) {
      options.push({
        name: expanded, builtin: true, hint: null, template: null,
        description: name === 'undo' ? 'Review last turn' : 'Review saved changes',
      });
    }
  }
  return filterCommands(options, query, limit);
}

/** Display order of the desktop command menu. */
const DESKTOP_ORDER = [
  'compact',
  'undo',
  'redo',
  'new',
  'review',
  'init',
  'settings',
  'secret',
  'connect',
  'model',
  'agent',
  'rename',
  'export',
  'import',
  'open',
  'fork',
  'cd',
  'terminal',
  'mcp',
  'todos',
  'goal',
  'reload',
  'btw',
] as const;

/**
 * Backend built-ins that are aliases or are represented elsewhere in the
 * desktop shell. T60: the TUI's `/plan` and `/build` built-ins are hidden from
 * the desktop composer too — the desktop has no Build/Plan mode switch, it is
 * always the straight agentic flow (OpenCode 2.5.1 has no agent picker without
 * custom agents).
 */
const HOST_BUILTIN_ALIASES: Record<string, string> = { clear: 'new' };
const HIDDEN_HOST_BUILTINS = new Set(['sessions', 'plan', 'build']);

// A quote groups words only when the entire argument is quoted. Keep
// apostrophes in contractions, identifiers and paths. Image tokens are
// atomic even when their label contains more than one space.
const POSITIONAL_ARGUMENT =
  /\[Image\s+\d+\]|(?<!\S)"[^"]*"(?!\S)|(?<!\S)'[^']*'(?!\S)|\S+/gi;

function positionalArguments(input: string, usage: 'template' | 'prompt', source?: CommandArgumentSource) {
  const syntax = commandArgumentMask(input, source);
  const args: string[] = [];
  let invalidQuotes = false;
  for (const token of syntax.matchAll(POSITIONAL_ARGUMENT)) {
    const pattern = token[0];
    const argument = input.slice(token.index, token.index + pattern.length);
    const first = pattern[0];
    if (first === '"' || first === "'") {
      // The editable parser recovers unfinished quotes, but MCP must reject
      // them. Inspect the very same tokens used to produce the values.
      if ((token.index > 0 && !/\s/.test(syntax[token.index - 1])) ||
          pattern.indexOf(first, 1) !== pattern.length - 1) invalidQuotes = true;
      if (pattern.length >= 2 && pattern.endsWith(first)) {
        args.push(argument.slice(1, -1));
        continue;
      }
      if (usage === 'prompt' && !pattern.includes(first, 1)) {
        if (argument.length > 1) args.push(argument.slice(1));
        continue;
      }
    }
    args.push(argument);
  }
  return { args, invalidQuotes };
}

export function parseCommandArguments(
  input: string, usage: 'template' | 'prompt', source?: CommandArgumentSource,
): string[] {
  return positionalArguments(input, usage, source).args;
}

export function parseMcpPromptArguments(input: string): string[] {
  return parseCommandArguments(input, 'prompt');
}

/** Usage line for an MCP prompt, e.g. `/demo:review <topic> [style]`. */
export function mcpPromptUsage(prompt: ComposerMcpPrompt): string {
  return prompt.hint ? `/${prompt.command} ${prompt.hint}` : `/${prompt.command}`;
}

/** Active MCP prompt command in a composer draft. */
export interface McpPromptDraftMatch {
  /** Cached prompt definition the command resolves to. */
  prompt: ComposerMcpPrompt;
  /** Positional argument values parsed from the draft (quotes stripped). */
  args: string[];
  /** Raw argument text after the command token (for diagnostics). */
  rawArgs: string;
  /** An incomplete quote outside a linked path is never deliverable. */
  invalidQuotes: boolean;
}

/**
 * Match a draft that starts with `/command args…` against the connected MCP
 * prompt commands. Only an exact command token matches; ordinary prompts,
 * built-in commands and custom `.opencode/commands` templates return null.
 */
export function matchMcpPromptDraft(
  draft: string,
  prompts: readonly ComposerMcpPrompt[],
  pendingAttachments: readonly PendingAttachment[] = [],
): McpPromptDraftMatch | null {
  const match = /^\/([^\s]+)(?:\s+([\s\S]*))?$/.exec(draft);
  if (!match) return null;
  const token = match[1] ?? '';
  const prompt = prompts.find((candidate) => candidate.command === token);
  if (!prompt) return null;
  const rawArgs = (match[2] ?? '').trim();
  return { prompt, rawArgs, ...positionalArguments(rawArgs, 'prompt', { draft, pendingAttachments }) };
}

/** Validation result for one MCP prompt draft. */
export interface McpPromptArgumentResult {
  /** True when the positional values satisfy the prompt's declared arguments. */
  ok: boolean;
  /** Declared argument map for `invoke_mcp_prompt`; absent optional args are omitted. */
  arguments: Record<string, string>;
  /** User-facing validation error with usage, or null when ok. */
  error: string | null;
  /** Usage line including the command name. */
  usage: string;
}

export function validateMcpPromptDraft(
  { prompt, args, invalidQuotes }: McpPromptDraftMatch,
): McpPromptArgumentResult {
  if (invalidQuotes) {
    return {
      ok: false, arguments: {}, usage: mcpPromptUsage(prompt),
      error: 'Close each quoted argument and leave a space between values.',
    };
  }
  return buildMcpPromptArguments(prompt, args);
}

/**
 * Map OpenCode-style positional values onto an MCP prompt's declared
 * arguments (declaration order). Extra values are rejected rather than
 * silently dropped; missing required arguments produce a clean error with the
 * exact usage line. Absent optional arguments are omitted from the map (they
 * are never sent as empty strings).
 */
export function buildMcpPromptArguments(
  prompt: ComposerMcpPrompt,
  values: readonly string[],
): McpPromptArgumentResult {
  const usage = mcpPromptUsage(prompt);
  const args: Record<string, string> = {};
  if (values.length > prompt.arguments.length) {
    const extra = values.slice(prompt.arguments.length);
    return {
      ok: false,
      arguments: args,
      usage,
      error:
        prompt.arguments.length === 0
          ? `/${prompt.command} does not take arguments. Usage: ${usage}`
          : `Too many arguments for /${prompt.command} (unexpected: ${extra
              .map((value) => JSON.stringify(value))
              .join(', ')}). Usage: ${usage}`,
    };
  }
  prompt.arguments.forEach((argument, index) => {
    const value = values[index];
    if (value !== undefined) args[argument.name] = value;
  });
  const missing = prompt.arguments.filter(
    (argument) => argument.required && args[argument.name] === undefined,
  );
  if (missing.length > 0) {
    return {
      ok: false,
      arguments: args,
      usage,
      error: `/${prompt.command} needs ${missing
        .map((argument) => argument.name)
        .join(', ')}. Usage: ${usage}`,
    };
  }
  return { ok: true, arguments: args, usage, error: null };
}

/**
 * Merge the host's built-in + custom slash commands with the desktop-only
 * commands and connected MCP prompts (T57). The desktop exposes opencode-like
 * names (`/new` instead of the TUI's `/clear`; `/sessions` is omitted because
 * the sidebar lists sessions), keeps the host's descriptions for its built-ins
 * and appends every custom `.opencode/commands` template (a custom command
 * shadows a same-named desktop command). Connected MCP prompts are appended
 * after custom commands as OpenCode-style `<server>:<prompt>` entries with an
 * `mcp` payload; a custom command with the same name keeps precedence. Falls
 * back to the local built-ins when the host menu is unavailable, so the
 * composer always works; when no server exposes prompts nothing is added.
 */
export function buildDesktopCommands(menu: ComposerMenu | null, offerSpeed = false): ComposerCommand[] {
  const host = menu?.commands ?? [];
  const byName = new Map<string, ComposerCommand>();
  for (const command of host) {
    if (!command.builtin) continue;
    const name = HOST_BUILTIN_ALIASES[command.name] ?? command.name;
    if (HIDDEN_HOST_BUILTINS.has(name)) continue;
    byName.set(name, command);
  }
  // A template must never acquire a side question or goal objective.
  const customs = host.filter((command) =>
    !command.builtin && !['btw', 'side', 'goal'].includes(command.name.trim().toLowerCase()));
  const shadowed = new Set(customs.map((command) => command.name.trim().toLowerCase()));
  const commands: ComposerCommand[] = [];
  for (const name of DESKTOP_ORDER) {
    if (shadowed.has(name)) continue;
    const fallback = DESKTOP_COMMANDS[name];
    const hostCommand = byName.get(name);
    commands.push(
      hostCommand
        ? {
            ...fallback,
            description: hostCommand.description.trim() || fallback.description,
            hint: hostCommand.hint ?? fallback.hint,
          }
        : fallback,
    );
  }
  commands.push(...customs.map((command) =>
    /^(secret|connect)$/i.test(command.name)
      ? { ...command, hint: 'Custom template · no inline arguments' }
      : command,
  ));
  const taken = new Set(commands.map((command) => command.name.trim().toLowerCase()));
  for (const prompt of menu?.mcp_prompts ?? []) {
    const name = prompt.command.trim();
    if (name.length === 0 || taken.has(name.toLowerCase())) continue;
    taken.add(name.toLowerCase());
    commands.push({
      name,
      description: prompt.description.trim() || `MCP prompt from ${prompt.server}`,
      hint: prompt.hint,
      template: null,
      builtin: false,
      mcp: prompt,
    });
  }
  // Wait for the workspace's own commands before claiming either alias.
  if (offerSpeed && menu) {
    for (const name of ['fast', 'speed']) {
      if (taken.has(name)) continue;
      commands.push({
        name, builtin: true, hint: null, template: null,
        description: name === 'fast' ? 'Toggle Fast mode for one turn' : 'Cycle model speed',
      });
    }
  }
  return commands;
}
