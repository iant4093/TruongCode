import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent } from 'react';
import { ChevronRight, FileMinus, FilePenLine, FilePlus, Files, FileText, GitCompare } from 'lucide-react';
import { fileTargetLabel, type FileNavigation } from '../lib/fileNavigation';
import type { InspectRecorded } from '../lib/inspectorDiff';
import type { ToolStepView, TurnView } from '../lib/ledger';
import { changeDestinations, turnChanges, type RecordedEdit } from '../lib/turnChanges';
import { guardToolChangeKey, toolChangeOpener } from '../lib/toolChange';

const previewCount = 5;
const icons = { created: FilePlus, modified: FilePenLine, deleted: FileMinus };

function describeCounts({ additions, deletions }: { additions: number; deletions: number }) {
  return additions + (additions === 1 ? ' addition, ' : ' additions, ') +
    deletions + (deletions === 1 ? ' deletion' : ' deletions');
}

function Counts({ additions, deletions }: { additions: number; deletions: number }) {
  return <span className="turn-change-counts tabular">
    <span className="diff-stat-add">+{additions}</span>
    <span className="diff-stat-del">−{deletions}</span>
  </span>;
}

interface Disclosure {
  owner: symbol;
  all: boolean;
  expanded?: number;
}

// A narrow dock can cover and reflow the transcript. When it closes,
// restoring focus with preventScroll can leave a focused row entirely
// outside either of its two scrollports. Leave visible origins alone.
function revealFocusedEdit(button: HTMLElement) {
  const row = button.getBoundingClientRect();
  if (!row.height || button.closest('[inert]')) return;
  for (const area of [button.closest('ol'), button.closest('.workbench-scroll')]) {
    const bounds = area?.getBoundingClientRect();
    if (bounds && (row.bottom <= bounds.top || row.top >= bounds.bottom)) {
      button.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
      return;
    }
  }
}

/** A read-only summary of recorded edits. No workspace or Review requests
 * occur until someone explicitly opens a destination. */
export function TurnChanges({ turn, navigation, onSelectTool, onInspectRecorded, onResize }: {
  turn: TurnView;
  navigation: FileNavigation;
  onSelectTool: (callId: string, tool: ToolStepView) => void;
  onInspectRecorded?: InspectRecorded;
  onResize?: () => void;
}) {
  const summary = useMemo(() => navigation.currentTurn && navigation.sessionId
    ? turnChanges(turn, navigation.workspace, navigation.sessionId) : null, [turn, navigation]);
  // A disclosure must not retain the previous turn's diff after resync.
  const owner = useMemo(() => Symbol(), [summary]);
  const [choice, setChoice] = useState<Disclosure>();
  const open = choice?.owner === owner ? choice : undefined;
  const targets = useMemo(() => open && summary && changeDestinations(summary, navigation.workspace),
    [open?.owner, summary, navigation.workspace]);
  const panelId = useId();
  const toggle = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const [active, setActive] = useState(0);

  useLayoutEffect(() => {
    if (!open) return;
    onResize?.();
    const focused = document.activeElement;
    if (!(focused instanceof HTMLElement) || (focused !== toggle.current && !panel.current?.contains(focused)) ||
        typeof requestAnimationFrame === 'undefined') return;
    const frame = requestAnimationFrame(() => {
      if (focused !== document.activeElement || focused.closest('[inert]')) return;
      // Bring newly revealed rows above the composer and Jump to latest.
      const revealed = focused === toggle.current ? focused.parentElement : focused.closest('li') ?? focused;
      revealed?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    });
    return () => cancelAnimationFrame(frame);
  }, [open, onResize]);

  if (!summary) return null;
  const count = summary.files.length;
  const visible = open?.all ? summary.files : summary.files.slice(0, previewCount);
  const label = count === 1 ? '1 file edited' : count + ' files edited';

  function act(event: MouseEvent<HTMLButtonElement>, edit: RecordedEdit, action?: () => void) {
    const button = event.currentTarget;
    if (event.defaultPrevented || event.button || event.detail > 1 || event.altKey || event.ctrlKey ||
        event.metaKey || event.shiftKey || !panel.current?.contains(button) || !edit.current() ||
        !navigation.currentTurn?.(turn, edit.tool, button)) return;
    if (action) action();
    else {
      button.focus({ preventScroll: true });
      if (onInspectRecorded) onInspectRecorded(edit, button);
      else onSelectTool(edit.tool.callId, edit.tool);
    }
  }

  function handleKey(event: KeyboardEvent<HTMLDivElement>) {
    if (!open || event.defaultPrevented || event.metaKey || event.altKey || event.ctrlKey || event.shiftKey ||
        event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    const target = event.target as HTMLElement;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (open.expanded !== undefined && target.closest('[data-expanded-edit]')) {
        panel.current?.querySelector<HTMLButtonElement>('[data-expanded-edit] [data-turn-file]')?.focus();
        setChoice({ ...open, expanded: undefined });
      } else {
        toggle.current?.focus();
        setChoice(undefined);
      }
      return;
    }
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
    const rows = [...panel.current?.querySelectorAll<HTMLButtonElement>('[data-turn-file],[data-turn-edit]') ?? []];
    const row = target.closest('li')?.querySelector<HTMLButtonElement>('[data-turn-file]');
    const index = rows.findIndex(button => target === button || (!target.hasAttribute('data-turn-edit') && row === button));
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? rows.length - 1 :
      event.key === 'ArrowUp' ? index - 1 : index + 1;
    event.preventDefault();
    event.stopPropagation();
    (rows[next] ?? toggle.current)?.focus();
  }

  return (
    <div className="turn-changes" data-turn-changes data-quote-ignore="true" onKeyDown={handleKey}>
      <button type="button" className="turn-changes-toggle" ref={toggle} aria-expanded={!!open}
        aria-label={label + ', ' + describeCounts(summary) +
          (summary.repeated ? ', cumulative' : '') + (summary.partial ? ', partial' : '')}
        aria-controls={open ? panelId : undefined}
        onClick={event => {
          event.currentTarget.focus({ preventScroll: true });
          setActive(0);
          setChoice(open ? undefined : { owner, all: false });
        }}>
        <Files size={14} aria-hidden />
        <span>{label}</span>
        <Counts {...summary} />
        {summary.repeated && <span>Cumulative</span>}
        {summary.partial && <span>Partial</span>}
        <ChevronRight size={13} aria-hidden />
      </button>
      {open && <div ref={panel} id={panelId} className="turn-changes-panel">
        {summary.partial && <p>Only edits with complete recorded diffs are shown.</p>}
        {summary.repeated && <p>Line counts include every edit to each file.</p>}
        <ol aria-label="Recorded edits" aria-description="Use Up and Down to move through files and individual edits.">
          {visible.map((file, i) => {
            const { path, edits } = file;
            const edit = edits.at(-1)!;
            const multiple = edits.length > 1;
            const expanded = open.expanded === i;
            const Icon = multiple ? ChevronRight : icons[edit.kind];
            const at = path.lastIndexOf('/') + 1;
            const tabIndex = i === active ? 0 : -1;
            const { source, review } = targets?.get(file) ?? {};
            const title = multiple ? (expanded ? 'Hide ' : 'Show ') + edits.length + ' edits to ' + path :
              'Inspect recorded diff for ' + path + ' (' + edit.kind + ')';
            return <li key={path} data-expanded-edit={expanded || undefined} onFocusCapture={event => {
              setActive(i);
              revealFocusedEdit(event.target);
            }}>
              <div className="turn-change-row">
                <button type="button" data-turn-file tabIndex={tabIndex} title={title}
                  aria-label={title + ', ' + describeCounts(file)}
                  aria-expanded={multiple ? expanded : undefined}
                  onClick={event => {
                    if (!multiple) return act(event, edit);
                    event.currentTarget.focus({ preventScroll: true });
                    setChoice({ ...open, expanded: expanded ? undefined : i });
                  }}>
                  <Icon size={14} aria-hidden />
                  <bdi className="mono" dir="ltr">
                    {at > 0 && <span>{path.slice(0, at)}</span>}
                    <span>{path.slice(at)}</span>
                  </bdi>
                  {multiple && <span>{edits.length} edits</span>}
                  <Counts {...file} />
                </button>
                {review && <button key={toolChangeOpener(edit.tool).key} className="icon-button" type="button" tabIndex={tabIndex}
                  aria-label={'Show change in ' + path} title={'Show change in ' + path}
                  onKeyDown={guardToolChangeKey}
                  onClick={event => act(event, edit, () => navigation.open({
                    ...review, opener: toolChangeOpener(edit.tool),
                  }, event.currentTarget))}>
                  <GitCompare size={14} aria-hidden />
                </button>}
                {source && <button className="icon-button" type="button" tabIndex={tabIndex}
                  aria-label={fileTargetLabel(source)} title={fileTargetLabel(source)}
                  onClick={event => act(event, edit, () => navigation.open(source, event.currentTarget, edit.tool))}>
                  <FileText size={14} aria-hidden />
                </button>}
              </div>
              {expanded && edits.map((item, j) => (
                <button type="button" key={j} data-turn-edit tabIndex={tabIndex}
                  aria-label={'Inspect edit ' + (j + 1) + ' of ' + edits.length + ' to ' + path +
                    ' (' + item.kind + '), ' + describeCounts(item)}
                  onClick={event => act(event, item)}>
                  <span>Edit {j + 1} · {item.kind}</span>
                  <Counts {...item} />
                </button>
              ))}
            </li>;
          })}
        </ol>
        {count > previewCount && <button type="button" className="turn-changes-more" aria-expanded={open.all}
          onClick={event => {
            event.currentTarget.focus({ preventScroll: true });
            setActive(0);
            setChoice({ owner, all: !open.all, expanded:
              open.expanded !== undefined && open.expanded < previewCount ? open.expanded : undefined });
          }}>{open.all ? 'Show less' : 'Show all ' + count + ' files'}</button>}
      </div>}
    </div>
  );
}
