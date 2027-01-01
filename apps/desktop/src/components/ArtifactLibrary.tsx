import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Copy, Download, FileText, Library, RefreshCw, Settings, WrapText, X } from 'lucide-react';
import {
  listArtifacts, readArtifact, saveArtifactText, type ArtifactContent, type ArtifactInfo,
} from '../contract';
import { useButtonCopy } from '../lib/copyAction';
import { formatRelativeTime } from '../lib/format';
import { formatFileSize } from '../lib/files';
import { getContextMenuRequest } from './ContextMenu';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { Spinner } from './ui';

export interface ArtifactOwner {
  workspace: string;
  sessionId: string;
}

interface LibraryProps extends ArtifactOwner {
  enabled?: boolean;
  onClose: () => void;
  onPreferences: () => void;
}

type Result<T> = { status: 'loading' | 'error' } | { status: 'ready'; data: T };

// The list, each revision, and the copy/save controls have separate lifetimes.
// A navigation replaces the reader synchronously, before old IPC can resolve.
function useArtifactRead<T>(request: () => Promise<T>) {
  const [finished, setFinished] = useState<{ request: typeof request; result: Result<T> } | null>(null);
  const result: Result<T> = finished?.request === request ? finished.result : { status: 'loading' };
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    // StrictMode may dispose the first mount before its request starts.
    queueMicrotask(async () => {
      if (!active) return;
      try {
        const data = await request();
        if (active) setFinished({ request, result: { status: 'ready', data } });
      } catch {
        if (active) setFinished({ request, result: { status: 'error' } });
      }
    });
    return () => { active = false; };
  }, [request, attempt]);
  function retry() {
    setFinished(null);
    setAttempt((value) => value + 1);
  }
  return { result, retry };
}

function validInfo(info: ArtifactInfo) {
  return info && typeof info.id === 'string' && info.id.length > 0 &&
    typeof info.title === 'string' && !!info.title.trim() && typeof info.entry === 'string' && !!info.entry &&
    Number.isSafeInteger(info.bytes) && info.bytes >= 0 &&
    Number.isSafeInteger(info.created_at) && Number.isSafeInteger(info.updated_at) &&
    Number.isSafeInteger(info.version) && info.version >= 1 && info.version <= 64 &&
    Number.isSafeInteger(info.file_count) && info.file_count >= 1 && info.file_count <= 64;
}

function ReadStatus({ error, onRetry }: { error?: string; onRetry: () => void }) {
  return <div className="artifact-placeholder">
    {error ? <>
      <span role="alert">{error}</span>
      <button className="button" type="button" onClick={onRetry}>Retry</button>
    </> : <span className="artifact-loading" role="status"><Spinner size={14} /> Loading…</span>}
  </div>;
}

interface SourceProps extends ArtifactOwner {
  id: string;
  version: number;
  path: string;
  text: string;
}

const COPY_FAILURE = 'Could not copy. Select the source and copy it manually.';

function ArtifactSource({ sessionId, workspace, id, version, path, text }: SourceProps) {
  const [wrap, setWrap] = useState(true);
  const [notice, setNotice] = useState<{ error: boolean; message: string } | null>(null);
  const [pending, setPending] = useState<'copy' | 'save' | null>(null);
  const inFlight = useRef(false);
  // The reader is keyed by chat, workspace, artifact, revision and file.
  const copySource = useButtonCopy(text);
  const size = useMemo(() => formatFileSize(new TextEncoder().encode(text).length), [text]);

  async function perform(action: 'copy' | 'save', button: HTMLButtonElement) {
    if (inFlight.current) return;
    if (action === 'copy' && (!text || getContextMenuRequest() ||
        (document.activeElement !== document.body &&
          !button.closest('.artifact-library')?.contains(document.activeElement)))) return;
    inFlight.current = true;
    setPending(action);
    setNotice(null);
    try {
      if (action === 'copy') {
        await copySource(button, text, () => inFlight.current && !getContextMenuRequest(), copied => {
          setNotice({ error: !copied, message: copied ? 'Copied file text.' : COPY_FAILURE });
        });
      } else {
        // The host re-reads this exact revision. Only the native dialog can
        // choose a destination. No local OS paths or file bytes are sent.
        const saved = await saveArtifactText(sessionId, workspace, id, version, path);
        setNotice({ error: false, message: saved ? 'Saved as plain text.' : 'Save canceled.' });
      }
    } catch {
      setNotice({ error: true, message: action === 'copy' ? COPY_FAILURE
        : 'Could not save. Choose a new .txt file in a writable folder and try again.' });
    } finally {
      inFlight.current = false;
      setPending(null);
    }
  }

  return <>
    {/* Inert, selectable text only, even for HTML, SVG and script entry files. */}
    <textarea className="artifact-source" value={text} readOnly spellCheck={false}
      wrap={wrap ? 'soft' : 'off'} aria-label={'Plain text of ' + path} placeholder="Empty file" />
    <div className="artifact-footer">
      {notice ? <span className={notice.error ? 'artifact-error' : 'muted'}
        role={notice.error ? 'alert' : 'status'}>{notice.message}</span>
        : <span className="muted">Plain text · {size}</span>}
      <div className="artifact-actions">
        <button type="button" className="icon-button" aria-label="Wrap lines" title="Wrap lines"
          aria-pressed={wrap} onClick={() => setWrap(!wrap)}><WrapText size={15} aria-hidden="true" /></button>
        {/* Native disabled would blur the focused Copy button and retire
            its own fallback. The synchronous lock covers repeat presses. */}
        <button type="button" className="button button-quiet" disabled={pending === 'save' || !text}
          aria-disabled={pending === 'copy' || undefined} aria-busy={pending === 'copy' || undefined}
          onKeyDown={event => {
            if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
          }}
          onClick={event => void perform('copy', event.currentTarget)}>
          <Copy size={14} aria-hidden="true" /> {pending === 'copy' ? 'Copying…' : 'Copy'}
        </button>
        <button type="button" className="button" disabled={!!pending}
          title="Save this file as a new .txt file" onClick={event => void perform('save', event.currentTarget)}>
          <Download size={14} aria-hidden="true" /> {pending === 'save' ? 'Saving…' : 'Save as text…'}
        </button>
      </div>
    </div>
  </>;
}

function ArtifactFiles({ sessionId, workspace, info, files }: ArtifactOwner & ArtifactContent) {
  const [member, setMember] = useState<string | null>(null);
  const paths = [info.entry, ...Object.keys(files).filter((path) => path !== info.entry)];
  const path = member !== null && Object.hasOwn(files, member) ? member : info.entry;
  return <>
    <div className="artifact-file-row">
      <FileText size={14} aria-hidden="true" />
      <select className="settings-select mono" aria-label="Artifact file" value={path} title={path}
        onChange={(event) => setMember(event.target.value)}>
        {paths.map((file) => <option key={file} value={file}>{file}</option>)}
      </select>
      <span className="muted">{formatRelativeTime(info.updated_at)}</span>
    </div>
    <ArtifactSource key={path} sessionId={sessionId} workspace={workspace}
      id={info.id} version={info.version} path={path} text={files[path]} />
  </>;
}

function ArtifactReader({ sessionId, workspace, latest }: ArtifactOwner & { latest: ArtifactInfo }) {
  const [version, setVersion] = useState(latest.version);
  const id = latest.id;
  const request = useCallback(async (): Promise<ArtifactContent> => {
    const revision = await readArtifact(sessionId, workspace, id, version);
    if (!validInfo(revision.info) || revision.info.id !== id || revision.info.version !== version ||
        !revision.files || Array.isArray(revision.files) || typeof revision.files !== 'object' ||
        !Object.hasOwn(revision.files, revision.info.entry) ||
        Object.keys(revision.files).length !== revision.info.file_count ||
        Object.values(revision.files).some((file) => typeof file !== 'string')) throw new Error();
    return revision;
  }, [sessionId, workspace, id, version]);
  const { result, retry } = useArtifactRead(request);
  const title = result.status === 'ready' ? result.data.info.title : latest.title;
  return <div className="artifact-reader">
    <div className="artifact-reader-head">
      <strong dir="auto" title={title}>{title}</strong>
      <select className="settings-select" aria-label="Artifact version" value={version}
        onChange={(event) => setVersion(Number(event.target.value))}>
        {Array.from({ length: latest.version }, (_, i) => latest.version - i).map((number) =>
          <option key={number} value={number}>Version {number}{number === latest.version ? ' · Latest' : ''}</option>)}
      </select>
    </div>
    {result.status === 'ready'
      ? <ArtifactFiles key={version} sessionId={sessionId} workspace={workspace}
        info={result.data.info} files={result.data.files} />
      : <ReadStatus onRetry={retry}
        error={result.status === 'error' ? 'Could not load this version. Retry or refresh the list.' : undefined} />}
  </div>;
}

function LibraryDialog({ sessionId, workspace, enabled, onClose, onPreferences }: LibraryProps) {
  const panel = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const [selection, setSelection] = useState<string | null>(null);
  const request = useCallback(async () => {
    const rows = await listArtifacts(sessionId, workspace);
    if (!Array.isArray(rows) || !rows.every(validInfo) ||
        new Set(rows.map((item) => item.id)).size !== rows.length) throw new Error();
    return rows;
  }, [sessionId, workspace]);
  const { result, retry } = useArtifactRead(request);
  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel: onClose });
  useEffect(() => { close.current?.focus(); }, []);

  const rows = result.status === 'ready' ? result.data : [];
  const selected = rows.find((row) => row.id === selection) ?? rows[0];
  return <div className="modal-backdrop" onMouseDown={(event) => {
    if (event.target === event.currentTarget) onClose();
  }}>
    <div ref={panel} className="panel confirm-dialog artifact-library" role="dialog" aria-modal="true"
      aria-labelledby="artifact-title" tabIndex={-1}>
      <header className="artifact-header">
        <Library size={18} aria-hidden="true" />
        <h3 id="artifact-title">Chat artifacts</h3>
        <button className="icon-button" type="button" aria-label="Refresh artifacts"
          title="Refresh artifacts and show the latest versions" disabled={result.status === 'loading'}
          onClick={retry}><RefreshCw size={15} aria-hidden="true" /></button>
        <button ref={close} className="icon-button" type="button" aria-label="Close artifacts"
          title="Close (Esc)" onClick={onClose}><X size={16} aria-hidden="true" /></button>
      </header>
      {result.status !== 'ready' ? <ReadStatus onRetry={retry}
        error={result.status === 'error' ? 'Could not list the artifacts in this chat.' : undefined} />
        : !selected ? <div className="artifact-placeholder">
          <strong>No artifacts in this chat</strong>
          <span className="muted">{enabled === true
            ? 'Ask the agent in Build mode to create an artifact. Saved versions will appear here.'
            : enabled === false
              ? 'Turn on Local artifacts in Preferences to let the agent create them.'
              : 'Check Local artifacts in Preferences to allow the agent to create them.'}</span>
          {enabled !== true && <button className="button" type="button" onClick={onPreferences}>
            <Settings size={14} aria-hidden="true" /> Open Preferences
          </button>}
        </div> : <div className="artifact-body">
          <div className="artifact-list" role="group" aria-label="Saved artifacts">
            {rows.map((entry, index) => <button key={entry.id}
              className="artifact-item" type="button" title={entry.title}
              aria-pressed={selected.id === entry.id}
              onClick={() => setSelection(entry.id)}
              onKeyDown={(event) => {
                if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
                event.preventDefault();
                const next = (index + (event.key === 'ArrowUp' ? -1 : 1) + rows.length) % rows.length;
                setSelection(rows[next]!.id);
                event.currentTarget.parentElement?.querySelectorAll('button')[next]?.focus();
              }}>
              <span dir="auto">{entry.title}</span>
              <span className="muted">v{entry.version} · {entry.file_count} {entry.file_count === 1 ? 'file' : 'files'} · {formatFileSize(entry.bytes)}</span>
            </button>)}
          </div>
          <ArtifactReader key={selected.id} latest={selected} sessionId={sessionId} workspace={workspace} />
        </div>}
    </div>
  </div>;
}

export function ArtifactLibrary(props: LibraryProps) {
  return <LibraryDialog key={JSON.stringify([props.workspace, props.sessionId])} {...props} />;
}
