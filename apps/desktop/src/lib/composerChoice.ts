import type { ComposerCommand, ComposerMcpPrompt } from '../contract';
import type { MentionItem } from './composer';

export type PopupItem =
  | { kind: 'command'; command: ComposerCommand }
  | { kind: 'directory'; path: string }
  | MentionItem;

function name(item: PopupItem): string {
  switch (item.kind) {
    case 'command': return item.command.name.trim().toLowerCase();
    case 'skill': return item.skill.id;
    case 'agent': return item.agent.name;
    case 'session': return item.session.id;
    case 'attachment': return item.choice.attachment.id;
    case 'project':
    case 'model': return item.id;
    case 'file':
    case 'directory': return item.path;
  }
}

function samePrompt(a?: ComposerMcpPrompt, b?: ComposerMcpPrompt) {
  if (!a || !b) return a === b;
  return a.connection === b.connection && a.command === b.command &&
    a.server === b.server && a.name === b.name && a.title === b.title &&
    a.description === b.description && a.hint === b.hint &&
    Array.isArray(a.arguments) && Array.isArray(b.arguments) &&
    a.arguments.length === b.arguments.length && a.arguments.every((argument, index) => {
      const next = b.arguments[index];
      return next && argument.name === next.name && argument.required === next.required &&
        argument.description === next.description;
    });
}

// Compare only the candidate with the reviewed name. A command's routing,
// template or MCP connection can change even if its label stays identical.
function sameTarget(current: PopupItem, prior: PopupItem): boolean {
  switch (current.kind) {
    case 'command': {
      if (prior.kind !== 'command') return false;
      const a = current.command, b = prior.command;
      return a.name === b.name && a.builtin === b.builtin && a.description === b.description && a.hint === b.hint &&
        a.template === b.template && a.agent === b.agent && a.model === b.model &&
        a.subtask === b.subtask && samePrompt(a.mcp, b.mcp);
    }
    case 'agent': {
      if (prior.kind !== 'agent') return false;
      const a = current.agent, b = prior.agent;
      return a.scope === b.scope && a.mode === b.mode && a.model === b.model &&
        a.tools === b.tools && a.description === b.description;
    }
    case 'skill': {
      if (prior.kind !== 'skill') return false;
      const a = current.skill, b = prior.skill;
      if (a.scope === 'mcp' || b.scope === 'mcp') {
        return a.scope === 'mcp' && b.scope === 'mcp' && a.server === b.server && a.revision === b.revision;
      }
      return a.scope === b.scope && a.path === b.path && a.name === b.name && a.description === b.description;
    }
    case 'session': {
      if (prior.kind !== 'session') return false;
      const a = current.session, b = prior.session;
      // Ordinary activity changes the relative timestamp and the ordering.
      return a.workspace_path === b.workspace_path && a.created_at === b.created_at &&
        a.parent_id === b.parent_id && a.title === b.title;
    }
    case 'attachment':
      // Staged objects belong to this draft. Never serialize their payloads.
      return prior.kind === 'attachment' && current.choice.attachment === prior.choice.attachment &&
        current.choice.label === prior.choice.label;
    case 'project':
    case 'model':
      return prior.kind === current.kind && current.text === prior.text;
    case 'file':
    case 'directory':
      return true;
  }
}

/** One exact choice, or no safe implicit completion after a menu refresh. */
export function reviewedChoiceIndex(items: readonly PopupItem[], prior: PopupItem): number {
  // The composer creates new row objects on each refresh. Within the exact
  // same list a fresh gesture can pick a particular row, even with a shared
  // label. Once the list changes, do not guess which duplicate to follow.
  const picked = items.indexOf(prior);
  if (picked !== -1) return picked;
  let match = -1;
  const id = name(prior);
  for (const [index, item] of items.entries()) {
    if (item.kind !== prior.kind || name(item) !== id) continue;
    if (match !== -1 || !sameTarget(item, prior)) return -1;
    match = index;
  }
  return match;
}
