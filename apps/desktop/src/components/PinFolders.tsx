import { useLayoutEffect, useRef, useState } from 'react';
import {
  Check, ChevronDown, ChevronRight, CircleHelp, Ellipsis, Folder, FolderOpen, Loader2, ShieldQuestion, TriangleAlert,
} from 'lucide-react';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { pointFromElement } from '../lib/fieldEdit';
import {
  folderFor, folderNameIssue, PIN_COLORS, type PinColor, type PinEdit, type PinFolder, type PinOwner,
} from '../lib/pinFolders';
import type { PinMark } from '../lib/pinActivity';
import type { InboxWaitingKind } from '../lib/inbox';
import type { TabFailure } from '../lib/tabActivity';
import type { PinDestination, PinTarget } from '../lib/pinOrder';
import { getContextMenuRequest } from './ContextMenu';

export interface PinControls {
  workspace: string;
  folders: PinFolder[];
  owners: ReadonlyMap<string, number>;
  order: PinOwner[];
  waiting?: ReadonlyMap<string, InboxWaitingKind>;
  failures?: readonly TabFailure[];
  revision: number;
  owner: number;
  move: (target: PinTarget, destination: PinDestination, revision: number, owner: number) => boolean;
  blocked: boolean;
  toggle: (folder: PinFolder) => void;
  menu: (folder: PinFolder, anchor: HTMLElement, point: ContextMenuPoint) => void;
}

const COLOR_NAMES = { blue: 'Blue', green: 'Green', amber: 'Amber', rose: 'Rose' } as const;
const STATUS = {
  approval: { Icon: ShieldQuestion, label: 'Needs approval' },
  question: { Icon: CircleHelp, label: 'Needs input' },
  failed: { Icon: TriangleAlert, label: 'Turn failed' },
};

export function PinFolderHeader({ controls, folder, count, active, running, unread, mark }: {
  controls: PinControls;
  folder: PinFolder;
  count: number;
  active: boolean;
  running: number;
  unread: number;
  mark?: PinMark;
}) {
  const label = (folder.collapsed ? 'Expand' : 'Collapse') + ' pin folder ' + folder.name;
  const status = mark && mark !== 'unread' ? STATUS[mark] : undefined;
  const summary = [
    count + (count === 1 ? ' pinned chat' : ' pinned chats'),
    active && 'Current chat', running && running + ' running', status?.label,
    unread && unread + ' unread', folder.color && COLOR_NAMES[folder.color] + ' folder',
  ].filter(Boolean).join(' · ');
  const Chevron = folder.collapsed ? ChevronRight : ChevronDown;
  const Icon = folder.collapsed ? Folder : FolderOpen;
  return <div className="tab-section-heading is-recent pin-folder-heading" data-pin-folder={folder.id}
    data-pin-color={folder.color}
    onContextMenu={(event) => {
      event.stopPropagation();
      event.preventDefault();
      controls.menu(folder, event.currentTarget.querySelector('button')!, { x: event.clientX, y: event.clientY });
    }}
    onKeyDown={(event) => {
      if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
      event.stopPropagation();
      event.preventDefault();
      const anchor = event.target as HTMLElement;
      controls.menu(folder, anchor, pointFromElement(anchor));
    }}>
    <button type="button" className="tab-section-toggle" aria-expanded={!folder.collapsed}
      data-pin-signal={status || unread > 0 ? '' : undefined}
      title={label + ' · ' + summary} aria-label={label} aria-description={summary}
      disabled={controls.blocked} onClick={() => controls.toggle(folder)}>
      <Chevron size={12} aria-hidden="true" /><Icon className="pin-folder-icon" size={13} aria-hidden="true" />
      <bdi>{folder.name}</bdi>
      {running > 0 && <Loader2 className="spin" size={12} aria-hidden="true" />}
      {status ? <status.Icon data-pin-status={mark} size={13} strokeWidth={2.25} aria-hidden="true" />
        : unread > 0 && <span className="tab-unread-dot" data-pin-status={mark} aria-hidden="true" />}
      <span className="tab-section-count">{count}</span>
    </button>
    <button type="button" className="icon-button tab-section-menu" aria-haspopup="menu"
      aria-label={'Pin folder actions for ' + folder.name} title={'Pin folder actions for ' + folder.name}
      disabled={controls.blocked} onClick={(e) => controls.menu(folder, e.currentTarget, pointFromElement(e.currentTarget))}>
      <Ellipsis size={14} aria-hidden="true" />
    </button>
  </div>;
}

export type PinDialog = {
  workspace: string;
  anchor: HTMLElement;
  folders?: PinFolder[];
} & ({ kind: 'name'; folder: PinFolder } | { kind: 'place'; owner: PinOwner });

export function PinFolderDialog({ target, owners, onApply, onCancel }: {
  target: PinDialog;
  owners?: ReadonlyMap<string, number>;
  onApply: (change: PinEdit) => void;
  onCancel: () => void;
}) {
  const { workspace, folders = [] } = target;
  const local = folders.filter((item) => item.workspace === workspace);
  const rename = target.kind === 'name' ? target.folder : null;
  const current = target.kind === 'place' ? folderFor(local, target.owner) : null;
  // A missing member may be loading, hidden or in another project. The
  // current pin can still leave its folder without editing any other pin.
  const choices = local.filter((folder) => folder === current ||
    folder.members.every((member) => owners?.get(member.id) === member.createdAt));
  const [destination, setDestination] = useState(() => current ? 'to:' + current.id : 'new');
  const [name, setName] = useState(rename?.name ?? '');
  const [color, setColor] = useState<PinColor | null>(rename?.color ?? null);
  const panel = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const select = useRef<HTMLSelectElement>(null);
  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel });
  useLayoutEffect(() => {
    if (input.current) {
      input.current.focus();
      input.current.select();
    } else select.current?.focus();
  }, [destination]);

  const issue = destination === 'new' ? folderNameIssue(local, workspace, name, rename?.id) : undefined;
  const picked = choices.find((choice) => 'to:' + choice.id === destination);
  const disabled = !!issue || (destination === 'new' ? rename?.name === name.trim() && (rename.color ?? null) === color
    : destination === 'loose' ? !current : !picked || picked === current);
  const apply = () => {
    if (disabled) return;
    if (target.kind === 'name') onApply({ kind: 'rename', folder: target.folder, name, color });
    else if (destination === 'new') onApply({ kind: 'create', owner: target.owner, name, color });
    else onApply({ kind: 'assign', owner: target.owner, folder: picked ?? null });
  };
  return <div className="modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onCancel(); }}>
    <div className="panel confirm-dialog tab-section-dialog pin-folder-dialog" role="dialog" aria-modal="true"
      ref={panel} aria-labelledby="pin-folder-title" aria-describedby="pin-folder-project" tabIndex={-1}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === 'Enter' && (e.repeat || e.nativeEvent.isComposing || e.keyCode === 229)) e.preventDefault();
      }}>
      <h3 id="pin-folder-title">{rename ? 'Edit pin folder' : 'Organize pin'}</h3>
      <p id="pin-folder-project"><bdi>{workspace}</bdi></p>
      {!rename && (!!choices.length || destination.startsWith('to:')) && <label>Pin folder
        <select className="settings-select" ref={select} value={destination}
          onChange={(e) => setDestination(e.currentTarget.value)}>
          {destination.startsWith('to:') && !picked &&
            <option value={destination} disabled>Folder unavailable</option>}
          <option value="new">New folder</option>
          {choices.map((folder) => <option key={folder.id} value={'to:' + folder.id}>{folder.name}</option>)}
          {current && <option value="loose">No folder · keep pinned</option>}
        </select>
      </label>}
      {destination === 'new' && <label>Folder name
        <input className="text-input" ref={input} value={name} placeholder="Folder name"
          aria-invalid={!!name && !!issue} aria-describedby={issue && name ? 'pin-folder-error' : undefined}
          onChange={(e) => setName(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key !== 'Enter' || e.repeat || e.nativeEvent.isComposing || e.keyCode === 229) return;
            e.preventDefault();
            apply();
          }} />
      </label>}
      {issue && !!name && <p role="alert" id="pin-folder-error">{issue}</p>}
      {destination === 'new' && <fieldset className="pin-color-picker">
        <legend>Folder color</legend>
        <div>
          {[null, ...PIN_COLORS].map((value) => (
            <label key={value ?? 'neutral'} data-pin-color={value ?? 'neutral'}>
              <input className="sr-only" type="radio" name="pin-color" value={value ?? 'neutral'} checked={color === value}
                onChange={() => setColor(value)} />
              <Folder size={16} aria-hidden="true" className="pin-folder-icon" />
              {color === value && <Check className="pin-color-check" size={11} aria-hidden="true" />}
              {value ? COLOR_NAMES[value] : 'Default'}
            </label>
          ))}
        </div>
      </fieldset>}
      <div className="dialog-actions">
        <button type="button" className="button button-quiet" onClick={onCancel}>Cancel</button>
        <button type="button" className="button button-primary" disabled={disabled} onClick={apply}>
          {rename ? 'Save' : destination === 'new' ? 'Create folder' : picked ? 'Move pin' : 'Remove from folder'}
        </button>
      </div>
    </div>
  </div>;
}
