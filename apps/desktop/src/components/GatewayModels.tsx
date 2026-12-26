import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Search } from 'lucide-react';
import { discoverCustomModels, type DiscoveryRequest } from '../contract';
import { CUSTOM_MODEL_LIMIT, parseModelIds, type CustomProviderDraft } from '../lib/onboarding';
import {
  addGatewayModels,
  filterGatewayModels,
  gatewayFailure,
  gatewayList,
  gatewayOrigin,
  gatewayReview,
  gatewaySources,
  type GatewayList,
  type GatewayReview,
} from '../lib/gatewayDiscovery';

const pageSize = 30;
const formats = {
  openai: 'OpenAI-compatible', litellm: 'LiteLLM', lmstudio: 'LM Studio',
} satisfies Record<DiscoveryRequest['format'], string>;

function GatewaySelection({ list, text, onAdd }: {
  list: GatewayList;
  text: string;
  onAdd: (value: string, review: GatewayReview | null) => void;
}) {
  const [query, setQuery] = useState('');
  const [page, setPage] = useState(0);
  const [picked, setPicked] = useState<string[]>([]);
  const search = useRef<HTMLInputElement>(null);
  const rows = useRef<HTMLDivElement>(null);
  const entered = useMemo(() => new Set(parseModelIds(text)), [text]);
  const models = useMemo(() => filterGatewayModels(list.models, query), [list, query]);
  const start = page * pageSize;
  const end = Math.min(start + pageSize, models.length);
  const full = entered.size + picked.length >= CUSTOM_MODEL_LIMIT;
  // A fresh lookup can recover a review for IDs that are already entered.
  // No settings are checked until the user chooses them again.
  const existing = useMemo(() => {
    if (!entered.size || entered.size > CUSTOM_MODEL_LIMIT) return null;
    const known = list.models.filter(({ id, settings }) => settings && entered.has(id));
    return gatewayReview(list, known.map(({ id }) => id));
  }, [list, entered]);
  useLayoutEffect(() => {
    if (rows.current) rows.current.scrollTop = 0;
  }, [query, page]);

  return (
    <div
      className="gateway-selection"
      onKeyDown={(event) => {
        // Native Enter on a checkbox also submits the parent setup form.
        if (!(event.target instanceof HTMLInputElement) ||
            event.key !== 'Enter' || event.nativeEvent.isComposing) return;
        event.preventDefault();
        if (event.target.type === 'checkbox' && !event.repeat) event.target.click();
      }}
    >
      <p className="muted onboarding-hint" role="status">
        {gatewaySources[list.source]} · {list.models.length} {list.models.length === 1 ? 'model' : 'models'}
        {list.omitted > 0 && <> · {list.omitted} entries skipped or merged</>}.
        {list.models.length === 0 ? ' Enter model IDs manually.' :
          ' Add IDs first, then choose which reported limits and features to use.'}
      </p>
      {list.models.length > 0 && <>
        <input
          ref={search}
          className="text-input"
          type="search"
          aria-label="Filter by model ID or upstream model"
          placeholder="Filter by ID or upstream model"
          spellCheck={false}
          autoComplete="off"
          value={query}
          maxLength={200}
          onChange={(event) => { setQuery(event.target.value); setPage(0); }}
        />
        <div className="gateway-bar">
          <span className="muted onboarding-hint" role="status">
            {models.length ? `${start + 1}–${end} of ${models.length}` : 'No matching models'}
          </span>
          {models.length > pageSize && <div className="gateway-page">
            {/* Keep the controls focused when a page reaches either boundary. */}
            <button type="button" className="button button-quiet" aria-disabled={page === 0}
              onClick={() => { if (page > 0) setPage(page - 1); }}>Previous</button>
            <button type="button" className="button button-quiet" aria-disabled={end === models.length}
              onClick={() => { if (end < models.length) setPage(page + 1); }}>Next</button>
          </div>}
        </div>
        {models.length > 0 && (
          <div ref={rows} className="onboarding-model-list gateway-models" role="group" aria-label="Gateway models">
            {models.slice(start, end).map(({ id, upstream, evidence }) => {
              const added = entered.has(id);
              const checked = picked.includes(id);
              const disabled = added || (full && !checked);
              return (
                <label key={id} className="gateway-model">
                  <input
                    type="checkbox"
                    checked={added || checked}
                    disabled={disabled}
                    onChange={() => setPicked(checked ? picked.filter((item) => item !== id) : [...picked, id])}
                  />
                  <span>
                    <bdi dir="ltr">{id}</bdi>
                    {added && <span className="muted"> · Already entered</span>}
                    {upstream && <small>Upstream · <bdi dir="ltr">{upstream}</bdi></small>}
                    {evidence && <small>{evidence}</small>}
                  </span>
                </label>
              );
            })}
          </div>
        )}
        <div className="gateway-bar">
          <span className="muted onboarding-hint" role="status">
            {picked.length} selected · {entered.size} entered
            {full && <> · Limit of {CUSTOM_MODEL_LIMIT} reached</>}
            {entered.size === 0 && picked.length > 0 && <> · Default <bdi dir="ltr">{picked[0]}</bdi></>}
          </span>
          <div className="gateway-page">
            {picked.length > 0 && (
              <button type="button" className="button button-quiet"
                onClick={() => { setPicked([]); search.current?.focus(); }}>Clear selection</button>
            )}
            {existing && !query.trim() && !picked.length && (
              <button type="button" className="button button-quiet" onClick={() => onAdd(text, existing)}>
                Review entered IDs
              </button>
            )}
            <button type="button" className="button" disabled={!picked.length} onClick={() => {
              const updated = addGatewayModels(text, list, picked);
              if (updated !== null) onAdd(updated, gatewayReview(list, picked));
            }}>Add selected</button>
          </div>
        </div>
      </>}
    </div>
  );
}

export function GatewayModels({ draft, disabled, onAdd, source, onReset, format, onFormat }: {
  draft: CustomProviderDraft;
  format: DiscoveryRequest['format'];
  onFormat: (format: DiscoveryRequest['format']) => void;
  source?: GatewayList['source'];
  onReset: () => void;
  disabled: boolean;
  onAdd: (value: string, review: GatewayReview | null) => void;
}) {
  const [pending, setPending] = useState(false);
  const [list, setList] = useState<GatewayList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const active = useRef<symbol | null>(null);
  const origin = gatewayOrigin(draft.baseUrl, format);
  const apiKey = draft.apiKey.trim() || null;

  function reset() {
    active.current = null;
    setPending(false);
    setList(null);
    setError(null);
  }

  // Each draft edit produces a new object. Reject even late responses after
  // editing A → B → A, switching the source, closing or reopening this step.
  useLayoutEffect(() => {
    reset();
    return () => { active.current = null; };
  }, [draft, format, disabled]);

  async function find() {
    if (disabled || !origin || active.current) return;
    const ticket = Symbol();
    const request = { baseUrl: draft.baseUrl.trim(), apiKey, format };
    active.current = ticket;
    onReset();
    setPending(true);
    setError(null);
    try {
      const response = await discoverCustomModels(request);
      if (active.current !== ticket) return;
      const projected = gatewayList(response, request);
      if (projected) setList(projected);
      else setError(gatewayFailure(null, format));
    } catch (reason) {
      if (active.current === ticket) setError(gatewayFailure(reason, format));
    } finally {
      if (active.current === ticket) {
        active.current = null;
        setPending(false);
      }
    }
  }

  return (
    <div className="gateway-discovery">
      <div className="gateway-bar">
        <div className="segmented-control" role="group" aria-label="Model list type">
          {(['openai', 'litellm', 'lmstudio'] as const).map((type) => (
            <button key={type} type="button" className="button" aria-pressed={format === type}
              disabled={disabled} onClick={() => {
                if (type !== format) onReset();
                onFormat(type);
              }}>
              {formats[type]}
            </button>
          ))}
        </div>
        <button type="button" className="button" disabled={disabled || !origin}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && (event.repeat || event.nativeEvent.isComposing || event.keyCode === 229)) {
              event.preventDefault();
            }
          }}
          aria-describedby="gateway-hint" onClick={pending || list ? reset : () => void find()}>
          {!pending && !list && <Search size={14} aria-hidden="true" />}
          {pending ? 'Stop waiting' : list ? 'Close list' : 'Find models'}
        </button>
      </div>
      <p id="gateway-hint" className="muted onboarding-hint">
        {!origin && format === 'lmstudio' ? <>
          Enter the LM Studio chat URL on this computer, such as <code>http://localhost:1234/v1</code>.
          Use a loopback address ending in <code>/v1</code>.
        </> : !origin ? 'To find models, use HTTPS or HTTP on localhost. For other HTTP servers, enter IDs manually.' : <>
          Find models {apiKey ? 'sends the key entered above to' : 'contacts'}{' '}
          {apiKey && origin.includes(apiKey) ? 'the base URL above' : <bdi dir="ltr">{origin}</bdi>}
          {apiKey ? '.' : ' without a key.'} Saved and environment keys are never used here.
          {format === 'lmstudio' && <> The list uses <code>/api/v1/models</code> under the same path prefix.
            Chat stays on <code>/v1</code>.</>}
        </>}
      </p>
      {source && <p className="muted onboarding-hint">Changing the list type or starting a new lookup clears the current review.</p>}
      {pending && <p className="muted onboarding-hint" role="status">Requesting the model list…</p>}
      {error && <p className="onboarding-field-error" role="alert">{error}</p>}
      {list && <GatewaySelection list={list} text={draft.modelIdsText} onAdd={onAdd} />}
    </div>
  );
}
