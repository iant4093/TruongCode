import { useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { listMcpSkillMentions, type McpSkillMentions } from '../contract';
import { mentionQuery, type RemoteSkill } from './composer';

const empty: RemoteSkill[] = [];
const revisionId = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;
const qualified = /^([A-Za-z0-9][A-Za-z0-9._-]{0,63}):[A-Za-z0-9._~-]+$/;

export function verifiedMentions(workspace: string, answer: McpSkillMentions): RemoteSkill[] {
  if (!workspace || answer?.workspace_path !== workspace || !Array.isArray(answer.items) ||
      !answer.items.length || answer.items.length > 512 || typeof answer.revision !== 'string' ||
      !revisionId.test(answer.revision)) return empty;
  const seen = new Set<string>();
  const rows: RemoteSkill[] = [];
  for (const item of answer.items) {
    if (typeof item?.id !== 'string' || item.id.length > 192 || !item.server ||
        qualified.exec(item.id)?.[1] !== item.server || seen.has(item.id)) return empty;
    seen.add(item.id);
    rows.push({ scope: 'mcp', id: item.id, server: item.server, revision: answer.revision });
  }
  return rows;
}

type Options = {
  field: RefObject<HTMLTextAreaElement | null>;
  owner: object;
  workspace: string;
  current?: () => boolean;
  signal?: number;
  agent: string;
  model: string;
  start?: number;
  value: string;
  caret: number;
};

// Check the native metadata cache once per explicitly opened @ menu and
// once more on acceptance. Never request a description, body or resource.
export function useMcpSkillMentions({ field, owner, workspace, current, signal, agent, model, start,
  value, caret }: Options) {
  const [armed, setArmed] = useState<{ owner: object; token: string; end: number } | null>(null);
  const [answer, setAnswer] = useState<{ menu: object; rows: RemoteSkill[] } | null>(null);
  const pending = useRef<object | null>(null);
  const enabled = !!current && !!workspace && signal !== undefined && start !== undefined &&
    armed?.owner === owner && armed.end === caret && armed.token === value.slice(start + 1, caret);
  const menu = useMemo(() => enabled ? {} : null, [enabled, owner, workspace, agent, model, start, signal]);
  // A single metadata request can span many keystrokes. Pause only the
  // token visible when focus left, never a later edit or restored draft.
  const token = useMemo(() => start === undefined ? null : {},
    [owner, workspace, agent, model, start, value, caret]);
  const [interrupted, setInterrupted] = useState<object | null>(null);
  const loading = !!menu && answer?.menu !== menu;
  const paused = !!token && interrupted === token;
  const pauseToken = useRef<object | null>(null);
  const live = useRef(current);
  function cancel() { pending.current = null; }
  function clear(reason?: 'blur') {
    cancel();
    setArmed(null);
    setInterrupted(reason === 'blur' ? pauseToken.current : null);
  }
  function focused(editor: HTMLTextAreaElement) {
    const doc = editor.ownerDocument;
    return field.current === editor && editor.isConnected && !doc.hidden && doc.activeElement === editor &&
      !editor.disabled && !editor.readOnly && !editor.dataset.composing && !editor.closest('[inert], [hidden]') &&
      !doc.querySelector('[aria-modal="true"], [role="menu"]') && editor.selectionStart === editor.selectionEnd;
  }
  useLayoutEffect(() => {
    live.current = current;
    return cancel;
  }, [menu, value, caret, current]);
  useLayoutEffect(() => {
    pauseToken.current = loading || paused ? token : null;
  }, [loading, paused, token]);
  useLayoutEffect(() => {
    if (!menu) {
      setAnswer(null);
      setArmed(null);
      return;
    }
    const editor = field.current;
    if (!editor || !focused(editor) || !live.current?.()) {
      clear();
      return;
    }
    let active = true;
    const doc = editor.ownerDocument;
    const win = doc.defaultView;
    const close = () => { active = false; clear('blur'); };
    const finish = (rows: RemoteSkill[]) => {
      if (active) setAnswer({ menu, rows: focused(editor) && live.current?.() ? rows : empty });
    };
    doc.addEventListener('visibilitychange', close);
    win?.addEventListener('blur', close);
    void listMcpSkillMentions(workspace).then(
      result => finish(verifiedMentions(workspace, result)), () => finish(empty),
    );
    return () => {
      active = false;
      doc.removeEventListener('visibilitychange', close);
      win?.removeEventListener('blur', close);
    };
  }, [menu, field, workspace]);

  const rows = answer?.menu === menu ? answer.rows : empty;
  async function confirm(skill: RemoteSkill, accept: () => void, stale: () => void) {
    const editor = field.current;
    if (!menu || pending.current || !editor || !current || !rows.includes(skill)) return;
    const valid = () => focused(editor) && editor.value === value && editor.selectionEnd === caret && current();
    if (!valid()) return;
    const request = {};
    pending.current = request;
    let matches = false;
    try {
      const fresh = verifiedMentions(workspace, await listMcpSkillMentions(workspace));
      matches = fresh.some(item => skill.id === item.id && skill.revision === item.revision &&
        skill.server === item.server);
    } catch { /* Fail closed without displaying errors from a server. */ }
    if (pending.current !== request) return;
    cancel();
    if (!valid()) return;
    if (matches) accept();
    else {
      setAnswer({ menu, rows: empty });
      stale();
    }
  }
  return {
    rows, loading, paused, confirm, cancel, clear,
    arm: () => {
      cancel();
      setInterrupted(null);
      const editor = field.current;
      if (signal === undefined || !editor || !current) return clear();
      const end = editor.selectionEnd;
      // Retain at most a single bounded alias, never the entire draft.
      const span = mentionQuery(editor.value.slice(Math.max(0, end - 194), end), 194);
      setArmed(span && span.query.length <= 192 && focused(editor) ? { owner, token: span.query, end } : null);
    },
  };
}
