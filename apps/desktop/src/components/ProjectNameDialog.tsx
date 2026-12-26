import { useLayoutEffect, useRef, useState } from 'react';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { NAME_LIMIT, projectNameError } from '../lib/projectNames';
import { getContextMenuRequest } from './ContextMenu';
import type { ProjectIconId } from '../lib/projectIcons';

export type ProjectEditTarget = {
  path: string;
  folder: string;
  owner: number;
  workspace: string;
  anchor: HTMLElement;
  view: 'home' | 'settings';
} & (
  | { kind: 'name'; before?: string; restored?: string }
  | { kind: 'icon'; before?: ProjectIconId; restored?: { value?: ProjectIconId } }
);

export type ProjectEdit = { kind: 'name'; name: string } | { kind: 'icon'; icon?: ProjectIconId };
export type ProjectEditDraft = Pick<ProjectEditTarget, 'owner' | 'workspace' | 'path' | 'folder' | 'before'> & ProjectEdit;

export function resumeProjectEdit(target: ProjectEditTarget, draft: ProjectEditDraft | null): ProjectEditTarget {
  if (!draft || target.owner !== draft.owner || target.path !== draft.path ||
      target.workspace !== draft.workspace || target.folder !== draft.folder || target.before !== draft.before) return target;
  if (target.kind === 'name' && draft.kind === 'name') return { ...target, restored: draft.name };
  if (target.kind === 'icon' && draft.kind === 'icon') return { ...target, restored: { value: draft.icon } };
  return target;
}

export function ProjectNameDialog({ target, onApply, onCancel, onDraft }: {
  target: Extract<ProjectEditTarget, { kind: 'name' }>;
  onDraft: (name: string) => void;
  onApply: (name?: string) => string | undefined;
  onCancel: () => void;
}) {
  const [name, setName] = useState(target.restored ?? target.before ?? target.folder);
  const [failure, setFailure] = useState<string>();
  const issue = projectNameError(name);
  const error = issue ?? failure;
  const next = name.trim() === target.folder ? undefined : name.trim();
  const panel = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  useDialogKeyboard(panel, { blocked: () => composing.current || getContextMenuRequest() !== null, onCancel });
  useLayoutEffect(() => {
    field.current?.focus();
    field.current?.select();
  }, []);

  return <div className="modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onCancel(); }}>
    <div className="panel confirm-dialog project-name-dialog" ref={panel}
      role="dialog" aria-modal="true" aria-labelledby="project-name-title" aria-describedby="project-name-path"
      tabIndex={-1} onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === 'Enter' && (event.repeat || event.keyCode === 229 ||
            event.nativeEvent.isComposing || composing.current)) event.preventDefault();
      }}>
      <h3 id="project-name-title">Edit project name</h3>
      <p id="project-name-path"><bdi dir="ltr">{target.path}</bdi></p>
      <form onSubmit={(event) => {
        event.preventDefault();
        if (!composing.current && !issue && next !== target.before) setFailure(onApply(next));
      }}>
        <label htmlFor="project-name-field">Display name</label>
        <input id="project-name-field" ref={field} value={name} className="text-input"
          autoComplete="off" spellCheck={false} dir="auto"
          aria-invalid={!!issue} aria-describedby={error ? 'project-name-info project-name-error' : 'project-name-info'}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onChange={(event) => {
            const value = event.currentTarget.value;
            setName(value);
            onDraft(value);
            setFailure(undefined);
          }} />
        <p id="project-name-info">
          {target.restored !== undefined && <strong>Unsaved name restored. </strong>}
          Up to {NAME_LIMIT} characters. Only this profile uses the name. The folder stays unchanged.
        </p>
        {error && <p id="project-name-error" role="alert">{error}</p>}
        <div className="dialog-actions">
          {target.before !== undefined && <button type="button" className="button button-quiet"
            onClick={() => setFailure(onApply())}>Use folder name</button>}
          <button type="button" className="button button-quiet" onClick={onCancel}>Cancel</button>
          <button type="submit" className="button button-primary"
            disabled={!!issue || next === target.before}>Save</button>
        </div>
      </form>
    </div>
  </div>;
}
