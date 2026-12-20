import { useLayoutEffect, useRef, useState } from 'react';
import { defaultSectionName, sectionFor, sectionNameError, type SectionEdit, type TabSection } from '../lib/tabSections';
import { getContextMenuRequest } from './ContextMenu';
import { useDialogKeyboard } from '../lib/dialogKeyboard';

export interface TabSectionTarget {
  workspace: string;
  ids: string[];
  sections: TabSection[];
  rename?: TabSection;
  before?: string;
  anchor: HTMLElement;
}

export function TabSectionDialog({ target, onApply, onCancel }: {
  target: TabSectionTarget;
  onApply: (edit: SectionEdit) => void;
  onCancel: () => void;
}) {
  const { workspace, sections, ids, rename } = target;
  const choices = sections.filter((s) => s.workspace === workspace);
  const grouped = ids.some((sessionId) => !!sectionFor(sections, { workspace, sessionId }));
  const [destination, setDestination] = useState('new');
  const [name, setName] = useState(() => rename?.name ?? defaultSectionName(sections, workspace));
  const panel = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);
  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel });
  useLayoutEffect(() => {
    if (destination !== 'new') return;
    field.current?.focus();
    field.current?.select();
  }, [destination]);

  const existing = choices.find((section) => 'section:' + section.id === destination);
  const adding = existing && ids.some((id) => !existing.members.includes(id));
  const issue = destination === 'new' ? sectionNameError(sections, workspace, name, rename?.id) : undefined;
  const submit = () => {
    if (issue) return;
    if (rename) onApply({ kind: 'rename', section: rename.id, name });
    else if (destination === 'new') onApply({ kind: 'create', workspace, ids, name, before: target.before });
    else if (existing && adding) onApply({ kind: 'add', workspace, ids, section: existing.id });
    else if (destination === 'none' && grouped) onApply({ kind: 'ungroup', workspace, ids });
  };
  const title = rename ? 'Rename section' : ids.length > 1 ? 'Organize ' + ids.length + ' chats' : 'Organize chat';
  const action = rename ? 'Rename' : destination === 'new' ? 'Create section' :
    existing ? 'Move to section' : 'Remove from section';
  return <div className="modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onCancel(); }}>
    <div className="panel confirm-dialog tab-section-dialog" role="dialog" aria-modal="true"
      ref={panel} aria-labelledby="tab-section-title" aria-describedby="tab-section-project" tabIndex={-1}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === 'Enter' && (e.repeat || e.nativeEvent.isComposing || e.keyCode === 229)) e.preventDefault();
      }}>
      <h3 id="tab-section-title">{title}</h3>
      <p id="tab-section-project"><bdi dir="ltr">{workspace}</bdi></p>
      {!rename && (choices.length > 0 || grouped) && <label>Section
        <select className="settings-select" value={destination} onChange={(e) => setDestination(e.currentTarget.value)}>
          <option value="new">New section</option>
          {choices.map((section) => <option key={section.id} value={'section:' + section.id}>{section.name}</option>)}
          {grouped && <option value="none">No section</option>}
        </select>
      </label>}
      {destination === 'new' && <label>Section name
        <input className="text-input" ref={field} value={name} aria-invalid={!!issue}
          aria-describedby={issue ? 'tab-section-error' : undefined}
          onChange={(e) => setName(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key !== 'Enter' || e.repeat || e.nativeEvent.isComposing || e.keyCode === 229) return;
            e.preventDefault();
            submit();
          }}/>
      </label>}
      {issue && <p role="alert" id="tab-section-error">{issue}</p>}
      <div className="dialog-actions">
        <button type="button" className="button button-quiet" onClick={onCancel}>Cancel</button>
        <button type="button" className="button button-primary" disabled={!!issue || (!!existing && !adding)}
          onClick={submit}>{action}</button>
      </div>
    </div>
  </div>;
}
