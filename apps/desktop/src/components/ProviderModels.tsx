import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { cancelProviderModels, previewProviderModels, type ProviderModelCandidate,
  type ProviderModelReview, type SetupProvider } from '../contract';
import { gatewayEvidence } from '../lib/gatewayDiscovery';
import { reviewId } from '../lib/modelSetup';
import { publicCatalogOrigin, publicRates, validProviderReview, type AddedProviderModel, type ProviderModelControl } from '../lib/providerModels';
import { Spinner } from './ui';

const lifetime = 5 * 60_000;
const pageSize = 30;
const stale = 'This list is no longer current. Find models again.';
const expired = 'This review expired. Find models again.';

function discard(review?: ProviderModelReview) {
  if (reviewId(review?.review_id)) void cancelProviderModels(review.review_id).catch(() => {});
}

interface Lookup {
  owner: ProviderModelControl;
  visible: () => boolean;
  provider: SetupProvider;
  wall: number;
  start: number;
  timer: number;
  review?: ProviderModelReview;
}

function withinReview(request: Lookup) {
  const age = Date.now() - request.wall;
  return age >= 0 && age < lifetime && performance.now() - request.start < lifetime;
}

/** WebKit can skip buttons on Tab, including the first action after a
 * Settings search focuses the row. Follow DOM order within this provider,
 * keeping a single radio stop and leaving both ends to the Settings page. */
export function providerRowTab(event: KeyboardEvent<HTMLDivElement>) {
  if (event.defaultPrevented || event.key !== 'Tab' || event.metaKey || event.ctrlKey || event.altKey ||
      event.getModifierState('AltGraph') || event.nativeEvent.isComposing || event.keyCode === 229) return;
  const row = event.currentTarget;
  if (event.target !== document.activeElement || row.closest('[hidden], [inert], [aria-hidden="true"]')) return;
  const controls = Array.from(row.querySelectorAll<HTMLElement>('button:enabled, input:enabled, select:enabled'))
    .filter(el => el.tabIndex >= 0 && !el.closest('[hidden], [inert], [aria-hidden="true"]') &&
      (el === event.target || el.getAttribute('aria-disabled') !== 'true'));
  const radio = controls.find(el => el.matches('input[type="radio"]:focus')) ??
    controls.find(el => el.matches('input:checked')) ?? controls.find(el => el.matches('input[type="radio"]'));
  const order = controls.filter(el => el === radio || !el.matches('input[type="radio"]'));
  const from = order.findIndex(el => el === event.target);
  if (from < 0 && (event.target !== row || event.shiftKey)) return;
  const next = order[from + (event.shiftKey ? -1 : 1)];
  if (!next) return;
  next.focus();
  if (document.activeElement === next) event.preventDefault();
}

/** The only outbound request before Add is an explicit anonymous list lookup.
 * The receipt and its candidate rows never leave this mounted provider row. */
export function PublicProviderModels({ provider, control, active, activate, visible, onHidden }: {
  provider: SetupProvider;
  control: ProviderModelControl;
  active: boolean;
  activate: () => void;
  visible: () => boolean;
  onHidden?: (added: AddedProviderModel) => void;
}) {
  const hint = useId();
  const panel = useRef<HTMLDivElement>(null);
  const action = useRef<HTMLButtonElement>(null);
  const lookup = useRef<Lookup | null>(null);
  const returnFocus = useRef(false);
  const [phase, setPhase] = useState<'idle' | 'loading' | 'saving'>('idle');
  const [review, setReview] = useState<ProviderModelReview | null>(null);
  const [notice, setNotice] = useState('');
  const [added, setAdded] = useState<AddedProviderModel | null>(null);
  const origin = publicCatalogOrigin(provider);
  const waiting = phase === 'loading';
  const saving = phase === 'saving';
  const busy = control.locked || control.pending !== null || saving;

  function release(consumed = false) {
    const current = lookup.current;
    if (!current) return;
    lookup.current = null;
    window.clearTimeout(current.timer);
    if (!consumed) discard(current.review);
  }

  function close(message = '') {
    returnFocus.current = !!panel.current?.contains(document.activeElement);
    release();
    setPhase('idle');
    setReview(null);
    setNotice(message);
    setAdded(null);
  }

  function current(request: Lookup) {
    return lookup.current === request && request.visible() && request.owner.current(request.provider) &&
      panel.current?.isConnected && !panel.current.closest('[inert],[hidden],[aria-hidden="true"]') &&
      !document.hidden && withinReview(request);
  }

  useLayoutEffect(() => {
    const hidden = () => {
      if (document.hidden && lookup.current) close(stale);
      if (document.hidden) setAdded(null);
    };
    document.addEventListener('visibilitychange', hidden);
    return () => {
      document.removeEventListener('visibilitychange', hidden);
      release();
    };
  }, []);

  useLayoutEffect(() => {
    if (returnFocus.current && phase === 'idle' && !review) {
      returnFocus.current = false;
      if (!busy && !document.hidden && document.activeElement === document.body) action.current?.focus({ preventScroll: true });
    }
    if (added && (!active || !added.current() || provider.id !== added.provider)) {
      setAdded(null);
      setNotice('');
    }
    const pending = lookup.current;
    if (pending && (!active || busy || pending.provider !== provider || !current(pending))) {
      close(active ? stale : '');
    }
  });

  async function find() {
    if (!origin || busy || lookup.current || !visible() || !control.current(provider) || document.hidden) return;
    const request: Lookup = {
      owner: control, provider, visible, wall: Date.now(), start: performance.now(),
      timer: window.setTimeout(() => { if (lookup.current === request) close(expired); }, lifetime),
    };
    activate();
    lookup.current = request;
    setPhase('loading');
    setAdded(null);
    setNotice('');
    try {
      const result = await previewProviderModels(provider.id, control.target);
      if (request !== lookup.current) { discard(result); return; }
      request.review = result;
      if (!current(request)) return close(stale);
      if (!validProviderReview(result, provider, control.models)) return close('Could not verify the public model list.');
      if (!result.models.length) return close('No additional tool-capable models are available in this list.');
      setPhase('idle');
      // Keep only the snapshot we reviewed, independent of subsequent IPC refreshes.
      request.review = structuredClone(result);
      setReview(request.review);
    } catch {
      if (lookup.current === request) close('Could not load the public model list. Try again.');
    }
  }

  async function add(row: ProviderModelCandidate) {
    const request = lookup.current;
    if (!request || saving) return;
    if (!active || busy || !current(request) || !review || request.review !== review ||
        !review.models.includes(row)) return close(stale);
    // Consume the exact receipt once. A repeated key or a late cancel must
    // never reissue the write or withdraw a receipt the host is using.
    returnFocus.current = !!panel.current?.contains(document.activeElement);
    release(true);
    setReview(null);
    setPhase('saving');
    const status = await request.owner.add(provider, review, row);
    if (!panel.current?.isConnected) return;
    setPhase('idle');
    if (typeof status === 'object' && (status.id !== row.localId || status.provider !== provider.id ||
        !status.current())) return close(stale);
    const destination = typeof status === 'object' ? status : null;
    setAdded(destination);
    setNotice(destination ? '' : status === 'saved' ? 'Added ' + row.localId + '. Your current model is unchanged.'
      : status === 'changed' ? stale
      : status === 'refresh' ? 'Could not verify the updated catalog. Refresh Settings before trying again.'
      : 'Could not add this model. Find models again to review the current list.');
  }

  function show(model: AddedProviderModel) {
    if (model !== added || !active || busy || !visible() || !control.current(provider) ||
        !model.current() || model.provider !== provider.id || !panel.current?.isConnected || document.hidden ||
        panel.current.closest('[inert],[hidden],[aria-hidden="true"]')) return;
    if (model.hidden) onHidden?.(model);
    else model.show();
  }

  function keys(event: KeyboardEvent<HTMLDivElement>) {
    const composing = event.nativeEvent.isComposing || event.keyCode === 229;
    const modified = event.metaKey || event.ctrlKey || event.altKey || event.shiftKey || event.getModifierState('AltGraph');
    if ((event.key === 'Enter' || event.key === ' ') && event.target instanceof HTMLButtonElement &&
        (event.repeat || composing || modified)) event.preventDefault();
    if (event.key === 'Escape' && lookup.current && !composing && !modified) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) { close(); action.current?.focus(); }
    }
  }

  if (!origin) return null;
  return (
    <div className="settings-provider-models" ref={panel} onKeyDownCapture={keys}>
      <div className="provider-models-heading">
        <p className="muted" id={hint}>
          Find models checks the public catalog at <bdi dir="ltr">{origin}</bdi> without sending a key.
          Your account may have access to fewer models.
        </p>
        <button ref={action} type="button" className="button" disabled={busy} aria-describedby={hint}
          onClick={waiting || review ? () => close() : () => void find()}>
          {(waiting || saving) && <Spinner size={13} />}
          {saving ? 'Adding…' : waiting ? 'Stop waiting' : review ? 'Close list' : 'Find models'}
        </button>
      </div>
      {(notice || added) && <div className="provider-models-heading">
        <p role="status" className="muted">
          {added ? <>Added <bdi dir="ltr">{added.id}</bdi>. Your current model is unchanged.</> : notice}
          {added?.hidden && ' This model is hidden. Turn it on in Settings → Models to use it.'}</p>
        {added && (!added.hidden || onHidden) && (
          <button type="button" className="button" disabled={busy} onClick={() => show(added)}>
            {added.hidden ? 'Manage visibility' : 'Show in model picker'}
          </button>
        )}
      </div>}
      {review && <CandidateList review={review} onAdd={add} />}
    </div>
  );
}

function CandidateList({ review, onAdd }: {
  review: ProviderModelReview;
  onAdd: (row: ProviderModelCandidate) => void;
}) {
  const id = useId();
  const list = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState('');
  const [page, setPage] = useState(0);
  const [picked, setPicked] = useState<ProviderModelCandidate | null>(null);
  const matches = useMemo(() => {
    const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
    return !terms.length ? review.models : review.models.filter(row => {
      const name = row.localId.toLowerCase();
      return terms.every(term => name.includes(term));
    });
  }, [review, query]);
  const start = page * pageSize;
  const rows = matches.slice(start, start + pageSize);

  useLayoutEffect(() => {
    if (list.current) list.current.scrollTop = 0;
  }, [page, query]);

  function move(next: number) {
    if (next < 0 || (next && next * pageSize >= matches.length)) return;
    setPage(next);
    setPicked(null);
  }

  return (
    <div className="provider-candidates">
      <input type="search" className="text-input" aria-label="Filter public models" placeholder="Filter public models…"
        autoComplete="off" spellCheck={false} maxLength={200} value={query}
        onKeyDown={event => {
          if (!rows.length || !['ArrowDown', 'ArrowUp'].includes(event.key) ||
              event.ctrlKey || event.metaKey || event.altKey || event.shiftKey || event.getModifierState('AltGraph') ||
              event.nativeEvent.isComposing || event.keyCode === 229) return;
          event.preventDefault();
          list.current?.querySelector<HTMLInputElement>(event.key === 'ArrowDown' ?
            'label:first-child input' : 'label:last-child input')?.focus();
        }}
        onChange={event => { setQuery(event.target.value); move(0); }} />
      <div className="provider-models-heading">
        <span className="muted" role="status">
          {rows.length ? (start + 1) + '–' + (start + rows.length) + ' of ' + matches.length : 'No matching models'}
          {review.omitted > 0 && ' · ' + review.omitted + ' omitted from the public list'}
        </span>
        {matches.length > pageSize && <div className="provider-candidate-pages">
          <button type="button" className="button" aria-disabled={!page} onClick={() => move(page - 1)}>Previous</button>
          <button type="button" className="button" aria-disabled={start + pageSize >= matches.length}
            onClick={() => move(page + 1)}>Next</button>
        </div>}
      </div>
      {!!rows.length && <div ref={list} className="provider-candidate-list" role="radiogroup" aria-label="Public models">
        {rows.map(row => (
          <label key={row.id}>
            <input type="radio" name={id} value={row.id} checked={picked === row} onChange={() => setPicked(row)}
              onKeyDown={event => {
                if (event.key !== 'Enter' || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
                    event.getModifierState('AltGraph') || event.nativeEvent.isComposing || event.keyCode === 229) return;
                event.preventDefault();
                setPicked(row);
              }} />
            <bdi dir="ltr">{row.id}</bdi>
          </label>
        ))}
      </div>}
      {picked && rows.includes(picked) && <div className="provider-candidate-review">
        <strong><bdi dir="ltr">{picked.id}</bdi></strong>
        {picked.localId !== picked.id && <p>Local ID <bdi dir="ltr">{picked.localId}</bdi></p>}
        {picked.id.startsWith('~') && <p>This rolling alias can change models, limits and rates.</p>}
        {(picked.maxOutput ?? 0) > 256_000 && <p>TruongCode limits replies to 256,000 tokens or less.</p>}
        <p>{gatewayEvidence(picked)}
          {picked.vision === null && ' · image support unknown, disabled'}
          {picked.pdf === null && ' · PDF support unknown, disabled'}</p>
        {picked.pdf && <p>Gateway PDF parsing or OCR may cost extra on each request, including chat history.</p>}
        <p>{publicRates(picked)}</p>
        <div className="provider-models-heading">
          <span className="muted">Adds to this provider on this device. Keeps your current model and default.</span>
          <button type="button" className="button button-primary" onClick={() => onAdd(picked)}>Add model</button>
        </div>
      </div>}
    </div>
  );
}
