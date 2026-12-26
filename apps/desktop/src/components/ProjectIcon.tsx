import { createContext, useContext, useLayoutEffect, useRef, useState } from 'react';
import {
  BookOpen, Box, Cloud, CodeXml, Database, FlaskConical, Folder, Gamepad2, Globe,
  Layers, Music, Palette, Smartphone, Terminal, type LucideIcon,
} from 'lucide-react';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { iconNames, projectTile, type ProjectIconId, type ProjectIcons } from '../lib/projectIcons';
import { getContextMenuRequest } from './ContextMenu';

export const ProjectIconContext = createContext<ProjectIcons>(new Map());

const icons: Record<Exclude<ProjectIconId, 'mosaic'> | 'folder', LucideIcon> = {
  folder: Folder, code: CodeXml, terminal: Terminal, layers: Layers, package: Box,
  globe: Globe, phone: Smartphone, database: Database, cloud: Cloud, book: BookOpen,
  palette: Palette, music: Music, game: Gamepad2, flask: FlaskConical,
};

function Glyph({ id, path, size, strokeWidth }: {
  id?: ProjectIconId; path: string; size: number; strokeWidth?: number;
}) {
  if (id === 'mosaic') return (
    <svg width={size} height={size} viewBox="0 0 16.5 16.5" fill="currentColor"
      data-project-icon={id} aria-hidden="true">
      <path d={projectTile(path)} />
    </svg>
  );
  const Icon = icons[id ?? 'folder'];
  return <Icon size={size} strokeWidth={strokeWidth} aria-hidden="true" data-project-icon={id} />;
}

export function ProjectIcon({ path, size, strokeWidth = 1.7 }: {
  path: string; size: number; strokeWidth?: number;
}) {
  const id = useContext(ProjectIconContext).get(path);
  return <Glyph id={id} path={path} size={size} strokeWidth={strokeWidth} />;
}

const choices: readonly (ProjectIconId | undefined)[] = [undefined, ...Object.keys(iconNames) as ProjectIconId[]];
const columns = 5;
const label = (id?: ProjectIconId) => id ? iconNames[id] : 'Folder (default)';

export function ProjectIconDialog({ path, before, restored, onApply, onCancel, onDraft }: {
  path: string;
  before?: ProjectIconId;
  restored?: { value?: ProjectIconId };
  onDraft: (id?: ProjectIconId) => void;
  onApply: (id?: ProjectIconId) => string | undefined;
  onCancel: () => void;
}) {
  const [selected, setSelected] = useState(restored ? restored.value : before);
  const [failure, setFailure] = useState<string>();
  const panel = useRef<HTMLDivElement>(null);
  const group = useRef<HTMLDivElement>(null);
  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel });
  useLayoutEffect(() => {
    group.current?.querySelector<HTMLButtonElement>('[aria-checked=true]')?.focus();
  }, [selected]);

  function choose(id?: ProjectIconId) {
    setSelected(id);
    onDraft(id);
    setFailure(undefined);
  }

  return <div className="modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onCancel(); }}>
    <div className="panel confirm-dialog project-name-dialog" ref={panel}
      role="dialog" aria-modal="true" aria-labelledby="project-icon-title" aria-describedby="project-name-path"
      tabIndex={-1} onKeyDown={(event) => {
        event.stopPropagation();
        if (event.nativeEvent.isComposing || event.keyCode === 229 ||
            (event.repeat && (event.key === 'Enter' || event.key === ' '))) event.preventDefault();
      }}>
      <h3 id="project-icon-title">Choose project icon</h3>
      <p id="project-name-path"><bdi dir="ltr">{path}</bdi></p>
      <form onSubmit={(event) => {
        event.preventDefault();
        if (selected !== before) setFailure(onApply(selected));
      }}>
        <div ref={group} role="radiogroup" aria-label="Project icon" className="project-icon-options"
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.keyCode === 229 || e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return;
            const i = choices.indexOf(selected);
            let next;
            switch (e.key) {
              case 'ArrowRight': next = i + 1; break;
              case 'ArrowLeft': next = i - 1; break;
              case 'ArrowDown': next = i + columns; break;
              case 'ArrowUp': next = i - columns; break;
              case 'Home': next = 0; break;
              case 'End': next = choices.length - 1; break;
              default: return;
            }
            e.preventDefault();
            choose(choices[(next + choices.length) % choices.length]);
          }}>
          {choices.map((id) => <button type="button" key={id ?? 'folder'} role="radio"
            tabIndex={selected === id ? 0 : -1} aria-checked={selected === id}
            title={label(id)} aria-label={label(id)} onClick={() => choose(id)}>
            <Glyph path={path} id={id} size={20} strokeWidth={1.7} />
          </button>)}
        </div>
        <p id="project-name-info">
          <strong>{label(selected)}</strong> · {restored && 'Unsaved choice restored. '}Only this profile uses the icon.
        </p>
        {failure && <p id="project-name-error" role="alert">{failure}</p>}
        <div className="dialog-actions">
          <button type="button" className="button button-quiet" onClick={onCancel}>Cancel</button>
          <button type="submit" className="button button-primary" disabled={selected === before}>Save</button>
        </div>
      </form>
    </div>
  </div>;
}
