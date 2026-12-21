// T116: Settings → Preferences → Web search.
//
// Real controls only: the default provider select persists `[websearch]
// provider` in the global config through `set_websearch_provider` (shared by
// the desktop/TUI/CLI `websearch` tool and `test_websearch`), the key rows
// show **presence only** from the backend (never values), and "Test search"
// runs an explicit user-triggered bounded search against the fixed Tavily/Exa
// endpoints (`test_websearch`; no agent permission, no side effects).
import { useEffect, useLayoutEffect, useRef, useState, type FormEvent } from 'react';
import { RefreshCw, Search } from 'lucide-react';
import type { WebsearchProviderId, WebsearchTestResult } from '../contract';
import { testWebsearch } from '../contract';
import { describeError } from '../lib/format';
import {
  WEBSEARCH_KEY_GUIDANCE,
  WEBSEARCH_PROVIDER_OPTIONS,
  WEBSEARCH_QUERY_MAX_CHARS,
  WEBSEARCH_QUERY_PLACEHOLDER,
  normalizeWebsearchProvider,
  validateWebsearchQuery,
  websearchFallbackLabel,
  websearchKeyStatusLabel,
  websearchLatencyLabel,
  websearchProviderLabel,
  websearchProviderResultLabel,
  websearchProviderSummary,
  websearchResultCountLabel,
} from '../lib/websearch';
import { Badge, SectionTitle, Spinner } from './ui';

export interface WebSearchPreferencesProps {
  /** Saved or optimistically selected default provider (`auto` when unknown). */
  provider: WebsearchProviderId;
  /** False until the settings overview has loaded the saved provider/keys. */
  ready: boolean;
  /** True while `set_websearch_provider` is in flight. */
  pending: boolean;
  /** Clean host error from the last failed provider save (rolled back). */
  providerError: string | null;
  /** Presence-only `TAVILY_API_KEY` status (never the value). */
  tavilyKeySet: boolean;
  /** Presence-only `EXA_API_KEY` status (never the value). */
  exaKeySet: boolean;
  /** True while an app update is installing (all settings controls locked). */
  locked: boolean;
  onSetProvider: (provider: WebsearchProviderId) => void;
}

export function WebSearchSettings({
  provider: rawProvider,
  ready,
  pending,
  providerError,
  tavilyKeySet,
  exaKeySet,
  locked,
  onSetProvider,
}: WebSearchPreferencesProps) {
  const provider = normalizeWebsearchProvider(rawProvider);
  const [query, setQuery] = useState('');
  const [testing, setTesting] = useState(false);
  const [result, setResult] = useState<WebsearchTestResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [lastQuery, setLastQuery] = useState<string | null>(null);
  const testSeqRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      testSeqRef.current += 1;
    };
  }, []);

  useLayoutEffect(() => {
    testSeqRef.current += 1;
    setTesting(false);
    setError(null);
    setResult(null);
    setLastQuery(null);
  }, [provider]);

  const trimmed = query.trim();
  // A user can turn off further requests even while a probe is running.
  const selectDisabled = !ready || pending || locked;
  const off = provider === 'off';
  const probeDisabled = selectDisabled || off || testing;
  const testDisabled = probeDisabled || trimmed.length === 0;

  async function runTest(raw: string) {
    if (probeDisabled) return;
    const validation = validateWebsearchQuery(raw);
    if (!validation.ok) {
      setResult(null);
      setError(validation.error);
      return;
    }
    const seq = ++testSeqRef.current;
    setTesting(true);
    setError(null);
    setResult(null);
    setLastQuery(validation.query);
    try {
      const outcome = await testWebsearch(validation.query, provider);
      if (!mountedRef.current || testSeqRef.current !== seq) return;
      setResult(outcome);
      setTesting(false);
    } catch (reason) {
      if (!mountedRef.current || testSeqRef.current !== seq) return;
      setError(describeError(reason));
      setTesting(false);
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    void runTest(query);
  }

  function retry() {
    if (lastQuery === null) return;
    void runTest(lastQuery);
  }

  const fallbackLabel = result === null ? null : websearchFallbackLabel(result);

  return (
    <>
      <SectionTitle>Web search</SectionTitle>
      <div
        className="card settings-pref-card"
        role="group"
        aria-label="Web search preferences"
        data-testid="settings-websearch-card"
      >
        <div className="settings-pref-row">
          <div className="settings-pref-copy">
            <div className="settings-pref-title">Default provider</div>
            <p className="muted settings-pref-desc" data-testid="websearch-provider-summary">
              {websearchProviderSummary(provider)} {!off && WEBSEARCH_KEY_GUIDANCE}
            </p>
          </div>
          <div className="settings-pref-control">
            <select
              className="settings-select websearch-provider-select"
              aria-label="Default web search provider"
              data-testid="websearch-provider-select"
              value={provider}
              disabled={selectDisabled}
              aria-busy={pending || undefined}
              onChange={(event) =>
                onSetProvider(normalizeWebsearchProvider(event.target.value))
              }
            >
              {WEBSEARCH_PROVIDER_OPTIONS.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </div>
        </div>
        {providerError !== null && (
          <div
            className="error-banner settings-error-row"
            role="alert"
            data-testid="websearch-provider-error"
          >
            <span>Could not save the default web search provider: {providerError}</span>
          </div>
        )}
        <div className="settings-pref-row">
          <div className="settings-pref-copy">
            <div className="settings-pref-title">API key status</div>
            <p className="muted settings-pref-desc">
              Add optional keys in Settings → Secrets or set them in your environment.
            </p>
          </div>
          <div className="settings-pref-control">
            <div
              className="websearch-key-statuses"
              data-testid="websearch-key-statuses"
              aria-label="Web search API key status"
            >
              <div
                className="websearch-key-row"
                data-testid="websearch-key-tavily"
                data-key="TAVILY_API_KEY"
                data-key-set={tavilyKeySet ? 'true' : 'false'}
              >
                <code className="websearch-key-name">TAVILY_API_KEY</code>
                <Badge tone={ready && tavilyKeySet ? 'ok' : 'muted'}>
                  {ready ? websearchKeyStatusLabel(tavilyKeySet) : 'checking…'}
                </Badge>
              </div>
              <div
                className="websearch-key-row"
                data-testid="websearch-key-exa"
                data-key="EXA_API_KEY"
                data-key-set={exaKeySet ? 'true' : 'false'}
              >
                <code className="websearch-key-name">EXA_API_KEY</code>
                <Badge tone={ready && exaKeySet ? 'ok' : 'muted'}>
                  {ready ? websearchKeyStatusLabel(exaKeySet) : 'checking…'}
                </Badge>
              </div>
            </div>
          </div>
        </div>
      </div>

      <div
        className="card settings-websearch-test"
        role="group"
        aria-label="Test web search"
        data-testid="websearch-test-card"
      >
        <div className="card-body stack-md">
          <div>
            <div className="settings-card-title">Test search</div>
            <p className="muted settings-card-description">
              {off
                ? 'Choose a provider above to enable search and run a test.'
                : 'Send a query to the selected provider without adding it to your chat history.'}
            </p>
          </div>
          <form className="websearch-test-form" aria-label="Test web search" onSubmit={submit}>
            <input
              type="text"
              className="text-input websearch-test-input"
              aria-label="Test search query"
              data-testid="websearch-test-query"
              placeholder={WEBSEARCH_QUERY_PLACEHOLDER}
              value={query}
              disabled={probeDisabled}
              autoComplete="off"
              spellCheck={false}
              onChange={(event) => {
                setQuery(Array.from(event.target.value).slice(0, WEBSEARCH_QUERY_MAX_CHARS).join(''));
                setResult(null);
                setLastQuery(null);
                if (error !== null) setError(null);
              }}
            />
            <button
              type="submit"
              className="button button-primary websearch-test-button"
              data-testid="websearch-test-button"
              disabled={testDisabled}
              aria-busy={testing || undefined}
            >
              {testing ? (
                <>
                  <Spinner size={13} />
                  Testing…
                </>
              ) : (
                <>
                  <Search size={14} aria-hidden="true" />
                  Test search
                </>
              )}
            </button>
          </form>
          <p className="muted websearch-test-hint" data-testid="websearch-test-hint">
            {websearchProviderLabel(provider)} · {Array.from(trimmed).length}/{WEBSEARCH_QUERY_MAX_CHARS} characters
          </p>
          {error !== null && (
            <div
              className="error-banner websearch-test-error"
              role="alert"
              data-testid="websearch-test-error"
            >
              <span>{error}</span>
              {lastQuery !== null && (
                <button
                  type="button"
                  className="button button-quiet settings-retry"
                  data-testid="websearch-test-retry"
                  onClick={retry}
                  disabled={probeDisabled}
                >
                  <RefreshCw size={13} aria-hidden="true" />
                  Retry
                </button>
              )}
            </div>
          )}
          {testing && (
            <div className="websearch-test-busy" role="status" aria-live="polite">
              <Spinner size={13} />
              Searching the web…
            </div>
          )}
          {result !== null && !testing && (
            <div
              className="websearch-test-result"
              role="status"
              aria-live="polite"
              data-testid="websearch-test-result"
              data-provider={result.provider}
              data-fallback={result.fallback ? 'true' : 'false'}
            >
              <div className="websearch-result-meta">
                <Badge tone="ok">
                  Provider: {websearchProviderResultLabel(result.provider)}
                </Badge>
                <Badge tone={result.fallback ? 'warn' : 'muted'}>
                  {result.fallback ? 'Fallback used' : 'No fallback'}
                </Badge>
                <Badge>{websearchResultCountLabel(result.results_count)}</Badge>
                <Badge>Latency: {websearchLatencyLabel(result.latency_ms)}</Badge>
              </div>
              {fallbackLabel !== null && (
                <p className="websearch-result-fallback" data-testid="websearch-fallback-note">
                  {fallbackLabel}
                </p>
              )}
              {result.results_count === 0 ? (
                <p className="muted websearch-result-empty" data-testid="websearch-empty-results">
                  No results found. Try a different query.
                </p>
              ) : (
                <>
                  <div className="websearch-result-heading">
                    Top {result.top.length} of {result.results_count}{' '}
                    {result.results_count === 1 ? 'result' : 'results'}
                  </div>
                  <ol className="websearch-result-list" aria-label="Top search results">
                    {result.top.map((hit, index) => (
                      <li
                        key={`${hit.url}-${index}`}
                        className="websearch-result-row"
                        data-testid={`websearch-result-${index}`}
                      >
                        <span className="websearch-result-title">{hit.title}</span>
                        <span className="websearch-result-url mono">{hit.url}</span>
                      </li>
                    ))}
                  </ol>
                </>
              )}
              <p className="muted websearch-result-note">
                Verify important claims at the source.
              </p>
            </div>
          )}
        </div>
      </div>
    </>
  );
}
