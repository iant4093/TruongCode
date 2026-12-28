import { useLayoutEffect, useRef, useState } from 'react';
import { ArrowLeft } from 'lucide-react';
import { environmentHelp } from '../lib/setupValidation';
import {
  cancelModelSetup, getSetupInfo, prepareModelSetup,
  type ModelDto, type ModelSetupReview,
} from '../contract';
import {
  checkModelProviders, insecureModelOrigin, keyHint, matchesModelReview, reviewId, sameCheckedModel,
  type CheckedModel, type ModelCheck, type ModelSetupOwner, type PickerSearch,
} from '../lib/modelSetup';

/** An explicit local query, scoped to this picker and workspace. Only the
 * reduced result stays mounted. Refresh discards the previous result first. */
export function useModelCheck(owner: ModelSetupOwner | undefined, models: readonly ModelDto[]) {
  const [status, setStatus] = useState<'idle' | 'checking' | 'failed' | ModelCheck>('idle');
  const sequence = useRef(0);
  useLayoutEffect(() => () => { sequence.current++; }, [models]);
  async function inspect() {
    if (!owner?.current()) return;
    const request = ++sequence.current;
    setStatus('checking');
    try {
      const info = await getSetupInfo();
      if (request !== sequence.current) return;
      const checked = owner.current() ? checkModelProviders(owner.target.workspace, models, info) : null;
      setStatus(checked ?? 'failed');
    } catch {
      if (request === sequence.current) setStatus('failed');
    }
  }
  return { inspect, status };
}

function discard(review?: ModelSetupReview | null) {
  if (reviewId(review?.review_id)) void cancelModelSetup(review.review_id).catch(() => {});
}

type Props = {
  models: readonly ModelDto[];
  route: CheckedModel;
  owner: ModelSetupOwner;
  search: PickerSearch;
  back: () => void;
};

/** A review lives only within this explicit picker action. The host checks
 * config, credentials, endpoint and owner again when consuming its ticket. */
export function ModelSetup({ models, route, owner, search, back }: Props) {
  const [opening] = useState(owner);
  const [review, setReview] = useState<ModelSetupReview | null>(null);
  const [error, setError] = useState('');
  const key = useRef<HTMLInputElement>(null);
  const ticket = useRef<ModelSetupReview | null>(null);
  const backButton = useRef<HTMLButtonElement>(null);
  const stale = 'The model or provider changed. Go back and check providers again.';
  const blocked = !!route.environment && route.source !== 'environment';

  useLayoutEffect(() => {
    let disposed = false;
    let expiry: number | undefined;
    function active() {
      return !disposed && opening.current() && !opening.busy;
    }
    async function prepare() {
      if (disposed || blocked) return;
      try {
        if (!active()) return setError(stale);
        const info = await getSetupInfo();
        if (disposed) return;
        const checked = checkModelProviders(opening.target.workspace, models, info);
        if (!active() || !sameCheckedModel(route, checked?.routes.get(route.id))) return setError(stale);
        const next = await prepareModelSetup(route.id, route.provider, opening.target);
        if (!active() || !matchesModelReview(route, next)) {
          discard(next);
          if (!disposed) setError(stale);
          return;
        }
        ticket.current = next;
        setReview(next);
        expiry = window.setTimeout(() => {
          if (disposed || ticket.current !== next) return;
          ticket.current = null;
          discard(next);
          if (key.current) key.current.value = '';
          setReview(null);
          setError('This review expired. Go back to start a new review.');
        }, 10 * 60 * 1000);
      } catch {
        if (!disposed) setError('Could not prepare this model. Go back and check providers again.');
      }
    }
    void Promise.resolve().then(prepare);
    return () => {
      disposed = true;
      window.clearTimeout(expiry);
      discard(ticket.current);
      ticket.current = null;
      if (key.current) key.current.value = '';
    };
  }, [opening, route, models, blocked]);

  useLayoutEffect(() => {
    if (error || !review) backButton.current?.focus();
    else key.current?.focus();
  }, [review, error]);

  const insecure = review && insecureModelOrigin(review.origin);
  const missing = route.source === 'missing';
  const needsKey = route.required && missing;

  function confirm() {
    if (blocked || !review || ticket.current !== review || !matchesModelReview(route, review) ||
        (needsKey && insecure)) return;
    const input = key.current;
    const apiKey = missing && !insecure ? input?.value.trim() : undefined;
    if (input) {
      const invalid = apiKey && (apiKey.length > 16 * 1024 ||
        new TextEncoder().encode(apiKey).length > 16 * 1024 || /\p{Cc}/u.test(apiKey));
      input.setCustomValidity(invalid ? 'Use an API key up to 16 KiB without control characters.' : '');
      if (invalid || (needsKey && !apiKey)) {
        input.focus();
        input.reportValidity();
        return;
      }
      input.value = '';
    } else if (needsKey) return;
    ticket.current = null;
    if (opening.current() && owner.current() && !owner.busy &&
        owner.commit(review, search, apiKey || undefined)) return;
    discard(review);
    setReview(null);
    setError(stale);
  }

  return (
    <div className="model-setup">
      <button type="button" className="button button-quiet" ref={backButton} onClick={back}>
        <ArrowLeft size={14} aria-hidden="true" /> Back to models
      </button>
      <h2 id="model-setup-title">{blocked ? 'Environment variable required' : 'Set up this model'}</h2>
      {blocked ? (
        <p className="provider-environment" role="status">
          <bdi>{route.provider}</bdi> only uses the environment. {environmentHelp(route.environment)}
        </p>
      ) : error ? <p role="alert">{error}</p> : !review ? <p role="status">Checking this model…</p> : (
        <>
          <dl>
            <dt>Model</dt><dd><bdi>{route.id}</bdi></dd>
            <dt>Provider</dt><dd><bdi>{route.provider}</bdi></dd>
            <dt>Destination</dt><dd><bdi>{review.origin}</bdi></dd>
          </dl>
          {insecure && (
            <p className="model-setup-warning" role="alert">
              This connection is not encrypted. Chat content and any existing credentials could be exposed.
              {missing && ' Use HTTPS to add an API key.'}
            </p>
          )}
          {route.environment ? (
            <p className="provider-environment">Using {route.environment}. This provider only uses the environment.</p>
          ) : (
            <p>{keyHint(route)}.{!missing && route.required &&
              ' This key will be reused. Manage provider credentials separately in Settings.'}</p>
          )}
          {missing && !insecure && (
            <label className="model-setup-key">
              {needsKey ? 'API key' : 'API key (optional)'}
              <input ref={key} type="password" className="text-input" autoComplete="off"
                onInput={(event) => event.currentTarget.setCustomValidity('')}
                required={needsKey} autoCapitalize="off" spellCheck={false} pattern=".*\S.*" />
              <span>A new key is saved for this provider on this device.</span>
            </label>
          )}
          <p>This keeps your chat and draft, returns to the Build agent, resets your effort preference
            and remembers this model for new chats. Future messages go to this provider.</p>
          <button type="button" className="button button-primary" onClick={confirm}
            disabled={owner.busy || !!(needsKey && insecure)}>
            Save and use model
          </button>
        </>
      )}
    </div>
  );
}
