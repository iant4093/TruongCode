import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { FolderPlus, RefreshCw } from 'lucide-react';
import { addGlobalReference, getReferenceManagement, removeGlobalReference, type ReferenceManagement } from '../contract';
import { validReferenceName } from '../lib/referencePicker';
import { canAddReference, managementCatalog, managementError, REFERENCE_CHANGED } from '../lib/referenceManagement';
import type { AttachmentRead } from '../lib/sendRecovery';

interface Props {
  workspacePath: string;
  sessionId: string | null;
  read: AttachmentRead;
  busy: boolean;
  setBusy: (pending: boolean) => void;
  revoked: () => void;
}

export function ReferenceManager({ workspacePath, sessionId, read, busy, setBusy, revoked }: Props) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const chooser = useRef<HTMLButtonElement>(null);
  const keep = useRef<HTMLButtonElement>(null);
  const composing = useRef(false);
  const pending = useRef(false);
  const mounted = useRef(false);
  const [catalog, setCatalog] = useState<ReferenceManagement | null>();
  const [refresh, setRefresh] = useState(0);
  const [draft, setDraft] = useState('');
  const [remove, setRemove] = useState<string | null>(null);
  const [notice, setNotice] = useState('');
  const [error, setError] = useState('');
  const valid = !draft || validReferenceName(draft);
  const addable = !!catalog && canAddReference(catalog, draft);
  const term = draft.toLowerCase();
  const filtered = catalog?.references.filter((row) => row.name.toLowerCase().includes(term));

  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  useLayoutEffect(() => {
    if (!busy) (remove ? keep : input).current?.focus();
  }, [remove, busy, refresh]);

  useEffect(() => {
    let live = true;
    void Promise.resolve().then(async () => {
      if (!live) return;
      if (!read.current()) return revoked();
      let result: ReferenceManagement | null;
      try {
        result = managementCatalog(await getReferenceManagement(workspacePath, sessionId));
      } catch {
        result = null;
      }
      if (!live) return;
      if (!read.current()) return revoked();
      setCatalog(result);
      if (!result) setError('Could not load reference settings. Refresh and try again.');
    });
    return () => { live = false; };
  }, [workspacePath, sessionId, read, refresh]);

  async function save() {
    if (!read.current()) return revoked();
    if (!catalog || busy || pending.current || composing.current) return;
    const name = remove ?? draft;
    if (remove ? !catalog.removable.includes(name) : !addable) return;
    pending.current = true;
    setBusy(true);
    setNotice('');
    setError('');
    try {
      const result = remove
        ? await removeGlobalReference(workspacePath, sessionId, catalog.ticket, name)
        : await addGlobalReference(workspacePath, sessionId, catalog.ticket, name);
      if (!mounted.current || !read.current() || (!remove && result === null)) return;
      const next = result && managementCatalog(result);
      if (!next || next.ticket === catalog.ticket || (remove
        ? next.references.some((row) => row.name === name)
        : !next.references.some((row) => row.name === name && row.scope === 'global'))) throw REFERENCE_CHANGED;
      setCatalog(next);
      setNotice(remove ? 'Reference removed. The folder is unchanged.' : 'Global reference added.');
      setDraft('');
    } catch (reason) {
      if (!mounted.current || !read.current()) return;
      const message = managementError(reason);
      if (message === REFERENCE_CHANGED) setCatalog(null);
      setError(message);
    } finally {
      pending.current = false;
      if (mounted.current) {
        if (!read.current()) revoked();
        else {
          setRemove(null);
          setBusy(false);
        }
      }
    }
  }

  if (remove) return (
    <div className="reference-confirm" onKeyDown={(event) => {
      if (event.key !== 'Escape' || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
      event.preventDefault();
      event.stopPropagation();
      if (!pending.current) setRemove(null);
    }}>
      <div className="reference-info" id={id}>
        Remove the global reference <strong><bdi>{remove}</bdi></strong> from every project?
        The folder and its files will stay on disk.
      </div>
      <div className="reference-actions">
        <button type="button" ref={keep} className="button" disabled={busy} aria-describedby={id}
          onClick={() => setRemove(null)}>Keep</button>
        <button type="button" className="button button-danger" disabled={busy}
          onClick={(event) => { if (event.detail <= 1) void save(); }}>{busy ? 'Removing…' : 'Remove reference'}</button>
      </div>
    </div>
  );

  return (
    <>
      <div className="reference-info" id={id}>
        Global names are available across projects. Managing references sends no file contents and grants no tool access.
      </div>
      <div className="palette-search">
        <input type="text" className="palette-search-input" ref={input} value={draft}
          aria-label="Reference name" placeholder="Filter names or enter a new name" aria-describedby={id}
          autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
          aria-invalid={!valid || undefined} maxLength={512} readOnly={busy}
          onChange={(event) => {
            setDraft(event.currentTarget.value);
            setNotice('');
            if (catalog) setError('');
          }}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onKeyDown={(event) => {
            if (event.key !== 'Enter' || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
                composing.current || event.repeat || busy) return;
            event.preventDefault();
            if (addable) chooser.current?.focus();
          }} />
        <button type="button" className="button" disabled={busy || catalog === undefined} onClick={() => {
          if (pending.current || composing.current) return;
          setCatalog(undefined);
          setError('');
          setNotice('');
          setRefresh((n) => n + 1);
        }}><RefreshCw size={13} aria-hidden="true" /> Refresh</button>
      </div>
      {!!filtered?.length && (
        <ul className="reference-list reference-managed" aria-label="Reference names">
          {filtered.map((row) => (
            <li key={row.name}>
              <bdi>{row.name}</bdi>
              <span className="palette-scope">{row.scope === 'global' ? 'Global' : 'Project'}</span>
              {catalog?.removable.includes(row.name) ? (
                <button type="button" className="button" aria-label={'Remove ' + row.name}
                  disabled={busy} onClick={() => {
                    if (!read.current()) return revoked();
                    if (!pending.current && !composing.current) setRemove(row.name);
                  }}>Remove…</button>
              ) : <span className="reference-read-only">Read only</span>}
            </li>
          ))}
        </ul>
      )}
      <div className="reference-info">
        {catalog === undefined ? 'Loading references…'
          : !valid ? 'Use up to 80 UTF-8 bytes. Avoid spaces, paths and a leading dot or dash.'
          : catalog && draft && !addable ? 'That name is already listed.'
          : !draft && !filtered?.length && catalog ? 'No visible references.' : null}
        {error && <div role="alert">{error}</div>}
        {notice && <div role="status">{notice}</div>}
      </div>
      <div className="reference-actions">
        <button ref={chooser} type="button" className="button button-primary" disabled={!addable || busy}
          onClick={() => void save()}>
          <FolderPlus size={14} aria-hidden="true" />{busy ? 'Choosing folder…' : 'Choose folder and add…'}
        </button>
      </div>
    </>
  );
}
