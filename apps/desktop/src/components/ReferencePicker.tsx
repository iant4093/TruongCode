import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { FileCode, Folder, Search, X } from 'lucide-react';
import { listLocalReferences, pickLocalReference, type LocalReferenceList, type ReadLocalContext } from '../contract';
import {
  filterReferences, matchesReferenceLines, referenceError, referenceLines, validReferenceName, visibleReferences,
} from '../lib/referencePicker';
import type { AttachmentRead } from '../lib/sendRecovery';
import { ReferenceManager } from './ReferenceManager';

interface Props {
  workspacePath: string;
  sessionId: string | null;
  read: AttachmentRead;
  finish: (file: ReadLocalContext | null, directory: boolean) => void;
}

export function ReferencePicker({ workspacePath, sessionId, read, finish }: Props) {
  const id = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const linesInput = useRef<HTMLInputElement>(null);
  const file = useRef<HTMLButtonElement>(null);
  const composing = useRef(false);
  const picking = useRef(false);
  const [busy, setBusy] = useState(false);
  const [managing, setManaging] = useState(false);
  const [catalog, setCatalog] = useState<LocalReferenceList | null>();
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const [typed, setTyped] = useState(false);
  const [lineSpec, setLineSpec] = useState('');
  const [cursor, setCursor] = useState<string | null>(null);
  const rows = catalog?.references ?? [];
  const matches = typed ? [] : filterReferences(rows, query);
  const index = Math.max(0, matches.findIndex((row) => row.name === (cursor ?? query)));
  const selected = typed ? rows.find((row) => row.name === query) : matches[index];
  const name = typed ? query : selected?.name;
  const lines = referenceLines(lineSpec);
  const invalidLines = !!lineSpec && !lines;
  const available = !!catalog && !!name && validReferenceName(name) && !invalidLines;
  const active = !typed && selected ? id + '-row-' + index : undefined;

  const close = () => {
    if (!managing || !busy) finish(null, false);
  };
  function toggleManagement() {
    if (busy || composing.current) return;
    if (!read.current()) return close();
    setCatalog(undefined);
    setQuery('');
    setCursor(null);
    setError('');
    setTyped(false);
    setLineSpec('');
    setManaging(!managing);
  }
  useLayoutEffect(() => {
    const node = dialog.current!;
    if (node.showModal) node.showModal();
    else node.setAttribute('open', '');
    return () => { node.close?.(); };
  }, []);

  useLayoutEffect(() => {
    if (!managing) input.current?.focus({ preventScroll: true });
  }, [managing]);

  useEffect(() => {
    if (managing) return;
    let live = true;
    // Defer the launch past cleanup of a detached or immediately replaced dialog.
    void Promise.resolve().then(async () => {
      if (!live) return;
      if (!read.current()) return close();
      let listing: LocalReferenceList | null;
      try {
        listing = visibleReferences(await listLocalReferences(workspacePath, sessionId));
      } catch {
        listing = null;
      }
      if (!live) return;
      if (!read.current()) return close();
      setCatalog(listing);
    });
    return () => { live = false; };
  }, [read, workspacePath, sessionId, managing]);

  useLayoutEffect(() => {
    if (active) document.getElementById(active)?.scrollIntoView?.({ block: 'nearest' });
  }, [active, query]);

  async function choose(directory: boolean) {
    if (!read.current()) return close();
    if (!dialog.current?.open || !available || !name || composing.current || picking.current) return;
    if (directory && lines) return;
    const failed = (message: string) => {
      picking.current = false;
      setBusy(false);
      setError(message);
      (lines ? linesInput : input).current?.focus({ preventScroll: true });
    };
    picking.current = true;
    setBusy(true);
    setError('');
    try {
      const result = await pickLocalReference(
        workspacePath, sessionId, name, selected?.scope ?? null, directory, lines?.suffix,
      );
      if (!dialog.current?.open) return;
      if (!read.current()) return close();
      if (lines && result !== null && !matchesReferenceLines(result, lines)) {
        return failed('Could not verify the selected lines. Choose the file again.');
      }
      finish(result, directory);
    } catch (reason) {
      if (!dialog.current?.open) return;
      if (!read.current()) return close();
      failed(referenceError(reason));
    }
  }

  function key(event: KeyboardEvent<HTMLDialogElement>) {
    event.stopPropagation();
    if (event.defaultPrevented || event.nativeEvent.isComposing ||
        event.nativeEvent.keyCode === 229 || composing.current) return;
    if (event.repeat && event.target instanceof HTMLButtonElement && (event.key === 'Enter' || event.key === ' ')) {
      event.preventDefault();
      return;
    }
    if (event.key === 'Escape') {
      event.preventDefault();
      close();
    } else if (event.key === 'Tab' && !event.altKey && !event.metaKey && !event.ctrlKey) {
      // WebKit can skip buttons when full keyboard access is off. Keep
      // the chooser and its confirmation reachable in either direction.
      event.preventDefault();
      const controls = [...event.currentTarget.querySelectorAll<HTMLElement>('button:enabled, input:enabled')];
      const current = controls.findIndex((control) => control === event.target);
      const next = event.shiftKey ? (current <= 0 ? controls.length - 1 : current - 1) : current + 1;
      (controls[next] ?? controls[0])?.focus();
    } else if (!busy && !event.altKey && !event.ctrlKey && !event.metaKey &&
        (event.target === input.current || event.target === linesInput.current)) {
      if (event.key === 'Enter') {
        // Confirming either field never launches the OS file dialog.
        event.preventDefault();
        if (event.repeat) return;
        if (invalidLines) linesInput.current?.focus();
        else if (available) file.current?.focus();
        else input.current?.focus();
      } else if (event.target === input.current && matches.length &&
          (event.key === 'ArrowUp' || event.key === 'ArrowDown')) {
        event.preventDefault();
        const step = event.key === 'ArrowDown' ? 1 : -1;
        setCursor(matches[(index + matches.length + step) % matches.length]!.name);
        setError('');
      }
    }
  }

  const picker = !managing && (
    <>
      <div className="palette-search">
        <Search size={15} className="palette-search-icon" aria-hidden="true" />
        <input ref={input} className="palette-search-input" type="text" value={query}
          role={typed ? undefined : 'combobox'} autoComplete="off" autoCapitalize="off"
          autoCorrect="off" spellCheck={false} maxLength={512} readOnly={busy}
          aria-label={typed ? 'Exact reference name' : 'Search references'}
          aria-describedby={id + '-help'} aria-invalid={typed && !!query && !validReferenceName(query) || undefined}
          placeholder={typed ? 'Exact name' : 'Name, scope or description'}
          aria-controls={typed ? undefined : id + '-list'} aria-expanded={typed ? undefined : true}
          aria-activedescendant={active} aria-autocomplete={typed ? undefined : 'list'}
          onChange={(event) => {
            setQuery(event.currentTarget.value);
            setCursor(null);
            setError('');
          }} />
        <button type="button" className="button" disabled={busy} onClick={() => {
          if (composing.current) return;
          setTyped(!typed);
          setLineSpec('');
          setQuery('');
          setCursor(null);
          setError('');
          input.current?.focus();
        }}>{typed ? 'Browse' : 'Exact name'}</button>
      </div>
      {!typed && (
        <div className="reference-list" id={id + '-list'} role="listbox" aria-label="Named folders">
          {matches.map((row, i) => (
            <div key={row.name} role="option" id={id + '-row-' + i} aria-selected={row === selected}
              className="reference-option" onMouseDown={(event) => event.preventDefault()}
              onClick={() => {
                if (busy || composing.current) return;
                setCursor(row.name);
                setError('');
                input.current?.focus();
              }}>
              <span>
                <bdi>{row.name}</bdi>
                {row.description && <bdi className="reference-description">{row.description}</bdi>}
              </span>
              <span className="palette-scope">{row.scope === 'global' ? 'Global' : 'Project'}</span>
            </div>
          ))}
        </div>
      )}
      <div className="reference-info" id={id + '-help'}>
        {catalog === undefined ? 'Loading references…' : catalog === null
          ? 'Could not load references. Check your configuration and try again.'
          : typed && query && !validReferenceName(query)
            ? 'Use a reference name up to 80 UTF-8 bytes. Do not enter a path or start with a dot or dash.'
          : typed ? 'Enter the exact name, including capitalization. Hidden names are never suggested.'
          : !rows.length ? (
            <>No visible references. In the project’s <code>opencode.toml</code>, add
              <pre>{'[references]\ndocs = "./docs"'}</pre>
              Use Manage to add a folder across all projects.</>
          ) : !matches.length ? 'No visible references match.'
          : 'Choose a UTF-8 text file or a list of names directly inside a folder. Review before sending.'}
        {selected?.scope === 'global' && <div>Global references can point outside this project.</div>}
        {!!catalog?.omitted && !typed && <div>{catalog.omitted} unavailable or shadowed.</div>}
        {busy && <div role="status">Waiting for a selection…</div>}
        {error && <div role="alert">{error}</div>}
      </div>
      <div className="reference-lines">
        <label htmlFor={id + '-lines'}>Lines <span>(optional)</span></label>
        <input id={id + '-lines'} ref={linesInput} type="text" className="text-input"
          placeholder="7 or 7-12" value={lineSpec} maxLength={32} readOnly={busy}
          aria-invalid={invalidLines || undefined} aria-describedby={id + '-lines-help'}
          autoComplete="off" autoCapitalize="off" autoCorrect="off" spellCheck={false}
          onChange={(event) => {
            setLineSpec(event.currentTarget.value);
            setError('');
          }}
          onPaste={(event) => {
            // A single-line input silently joins pasted numbers across
            // newlines. Keep a visible separator so the range stays invalid.
            const value = event.clipboardData.getData('text/plain');
            if (/[\r\n]/.test(value)) {
              event.preventDefault();
              if (busy || composing.current) return;
              setLineSpec(value.slice(0, 32).replace(/[\r\n]/g, ' '));
              setError('');
            }
          }} />
        <span id={id + '-lines-help'} role="status">
          {invalidLines ? 'Use a line number or a range of up to 200 lines, like 7 or 7-12.'
            : lines ? (lines.first === lines.last ? 'Only line ' + lines.first
              : 'Only lines ' + lines.first + '–' + lines.last) + ' · Up to 16 KiB from a file up to 1 MiB.'
            : 'Leave blank for a whole file or a folder listing.'}
        </span>
      </div>
      <div className="reference-actions">
        <button type="button" className="button" disabled={busy || !available || !!lines}
          onClick={() => void choose(true)}>
          <Folder size={14} aria-hidden="true" /> Folder listing…
        </button>
        <button type="button" ref={file} className="button button-primary" disabled={busy || !available}
          aria-describedby={lines ? id + '-lines-help' : undefined} onClick={() => void choose(false)}>
          <FileCode size={14} aria-hidden="true" /> Text file…
        </button>
      </div>
    </>
  );

  return createPortal(
    <dialog ref={dialog} className="palette-panel plus-menu reference-picker" aria-modal="true"
      aria-labelledby={id + '-title'} onKeyDown={key}
      onCompositionStart={() => { composing.current = true; }}
      onCompositionEnd={() => { composing.current = false; }}
      onCancel={(event) => { event.preventDefault(); if (!composing.current) close(); }}
      onClick={(event) => {
        if (event.target !== event.currentTarget) return;
        const box = event.currentTarget.getBoundingClientRect();
        if (event.clientX < box.left || event.clientX > box.right ||
            event.clientY < box.top || event.clientY > box.bottom) close();
      }}>
      <div className="reference-head">
        <strong id={id + '-title'}>{managing ? 'Manage references' : 'Attach from reference'}</strong>
        <button type="button" className="button" disabled={busy} onClick={toggleManagement}>
          {managing ? 'Back' : 'Manage'}
        </button>
        <button type="button" className="icon-button" disabled={managing && busy}
          onClick={close} aria-label="Close references">
          <X size={15} aria-hidden="true" />
        </button>
      </div>
      {managing ? (
        <ReferenceManager workspacePath={workspacePath} sessionId={sessionId} read={read}
          busy={busy} setBusy={setBusy} revoked={() => finish(null, false)} />
      ) : picker}
    </dialog>,
    document.body,
  );
}
