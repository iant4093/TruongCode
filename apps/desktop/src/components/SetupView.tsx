// Guided first-run onboarding shown inside the regular desktop shell when
// `bootstrap()` reports that TruongCode is not configured yet.
//
// Two small steps — pick a provider, then connect it — get a brand-new user to
// a working workbench with no config files or terminal commands: paste (or
// reuse a detected) API key, choose a model, choose a folder, and Start. The
// backend saves the key + global config and opens the workspace in one call,
// so the app transitions straight to the workbench without a restart.
//
// The raw startup error is never the hero: it lives in a collapsed "Technical
// details" disclosure, and a readable fallback card handles setup-info load
// failures (for example a malformed existing config).
import { useCallback, useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import {
  ArrowLeft,
  ArrowRight,
  Check,
  CircleAlert,
  ExternalLink,
  Eye,
  EyeOff,
  FolderOpen,
  KeyRound,
  RefreshCw,
  Settings as SettingsIcon,
  ShieldCheck,
  Sparkles,
  Zap,
} from 'lucide-react';
import {
  completeSetup,
  getSetupInfo,
  pickWorkspaceDirectory,
  type SetupInfo,
  type SetupProvider,
  type WorkspaceSnapshot,
} from '../contract';
import {
  CONNECT_STEP_EYEBROW,
  PROVIDER_STEP_EYEBROW,
  RECOMMENDED_LABEL,
  START_BUSY_LABEL,
  START_LABEL,
  buildCompleteSetupRequest,
  canChangeStoredKey,
  canKeepStoredKey,
  connectHeading,
  initialModelFor,
  initialProviderId,
  keyDetectedLabel,
  keyInputNeeded,
  keyStatusFor,
  modelOptionsFor,
  providerById,
  providerChoices,
  validateApiKey,
  validateWorkspacePath,
  type OnboardingStep,
} from '../lib/onboarding';
import { describeError } from '../lib/format';
import { openExternalUrl } from '../lib/tauri';
import { Dropdown } from './Dropdown';
import { Spinner } from './ui';

function ProviderMark({ providerId, small = false }: { providerId: string; small?: boolean }) {
  const Icon = providerId === 'openai' ? Zap : providerId === 'anthropic' ? Sparkles : KeyRound;
  return (
    <span className={`provider-mark${small ? ' is-small' : ''}`} aria-hidden="true">
      <Icon size={small ? 15 : 18} strokeWidth={1.7} />
    </span>
  );
}

function TechnicalDetails({ startupError }: { startupError: string }) {
  if (startupError.trim().length === 0) {
    return null;
  }
  return (
    <details className="onboarding-details">
      <summary>Technical details</summary>
      <pre>{startupError}</pre>
    </details>
  );
}

function Footer({
  startupError,
  onOpenSettings,
  onCancel,
}: {
  startupError: string;
  onOpenSettings: () => void;
  /** Present only while re-opening setup from Settings; replaces the settings shortcut. */
  onCancel?: () => void;
}) {
  return (
    <div className="onboarding-footer-wrap">
      <div className="onboarding-footer">
        <span className="onboarding-assurance muted">
          <ShieldCheck size={13} aria-hidden="true" />
          Your key stays on this device.
        </span>
        {onCancel ? (
          <button type="button" className="button button-quiet onboarding-settings-link" onClick={onCancel}>
            <ArrowLeft size={13} aria-hidden="true" />
            Cancel setup
          </button>
        ) : (
          <button type="button" className="button button-quiet onboarding-settings-link" onClick={onOpenSettings}>
            <SettingsIcon size={13} aria-hidden="true" />
            Settings &amp; updates
          </button>
        )}
      </div>
      <TechnicalDetails startupError={startupError} />
    </div>
  );
}

export function SetupView({
  startupError,
  onReady,
  onOpenSettings,
  onPickDirectory = pickWorkspaceDirectory,
  reconfigure = false,
  onCancel,
}: {
  /** The last `bootstrap()` error; shown only in collapsed technical details. */
  startupError: string;
  /** Called with the ready snapshot after `complete_setup` succeeds. */
  onReady: (snapshot: WorkspaceSnapshot) => void;
  onOpenSettings: () => void;
  onPickDirectory?: () => Promise<string | null>;
  /** Re-opened from Settings while the workbench is already running. */
  reconfigure?: boolean;
  /** Return to Settings while reconfiguring. */
  onCancel?: () => void;
}) {
  const [attempt, setAttempt] = useState(0);
  const [info, setInfo] = useState<SetupInfo | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [step, setStep] = useState<OnboardingStep>('provider');
  const [providerId, setProviderId] = useState<string | null>(null);
  const [modelId, setModelId] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [changing, setChanging] = useState(false);
  const [showKey, setShowKey] = useState(false);
  const [workspace, setWorkspace] = useState('');
  const [busy, setBusy] = useState(false);
  const [browsing, setBrowsing] = useState(false);

  const [keyError, setKeyError] = useState<string | null>(null);
  const [workspaceError, setWorkspaceError] = useState<string | null>(null);
  const [submitError, setSubmitError] = useState<string | null>(null);

  const headingRef = useRef<HTMLHeadingElement>(null);
  const keyInputRef = useRef<HTMLInputElement>(null);
  const workspaceInputRef = useRef<HTMLInputElement>(null);

  // Initial load: fetch setup info, prefill the workspace and preselect the
  // backend-preferred provider. Retry bumps `attempt` and re-runs this effect.
  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setLoadError(null);
    getSetupInfo()
      .then((next) => {
        if (cancelled) return;
        setInfo(next);
        setWorkspace(next.workspace_path);
        setProviderId(initialProviderId(next));
        setModelId('');
        setApiKey('');
        setChanging(false);
        setShowKey(false);
        setKeyError(null);
        setWorkspaceError(null);
        setSubmitError(null);
        setStep('provider');
        setLoading(false);
      })
      .catch((reason: unknown) => {
        if (cancelled) return;
        setInfo(null);
        setLoadError(describeError(reason));
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [attempt]);

  const provider = info === null ? null : providerById(info, providerId);
  const preferredProviderId = info === null ? null : initialProviderId(info);
  const hasProviders = info !== null && info.providers.length > 0;
  const activeStep: OnboardingStep = step === 'connect' && provider !== null ? 'connect' : 'provider';

  // Move focus to the connect heading after picking a provider so keyboard and
  // screen-reader users land at the top of the new step.
  useEffect(() => {
    if (activeStep === 'connect') {
      headingRef.current?.focus();
    }
  }, [activeStep]);

  // Best-effort refresh after a failed submit so key detection stays accurate
  // (for example, the key was saved but the runtime build failed). Fields and
  // the inline error are preserved; a failure here changes nothing.
  const refreshInfo = useCallback(async () => {
    try {
      const next = await getSetupInfo();
      setInfo(next);
      if (providerId === null) return;
      const updated = next.providers.find((entry) => entry.id === providerId);
      if (updated && updated.key_source !== 'missing') {
        setChanging(false);
        setApiKey('');
        setShowKey(false);
      }
    } catch {
      // Keep the already-loaded info and the inline submit error.
    }
  }, [providerId]);

  function chooseProvider(next: SetupProvider) {
    if (busy) return;
    setProviderId(next.id);
    setModelId(initialModelFor(next, info?.configured_model ?? null));
    setApiKey('');
    setChanging(false);
    setShowKey(false);
    setKeyError(null);
    setWorkspaceError(null);
    setSubmitError(null);
    setStep('connect');
  }

  function backToProviders() {
    if (busy) return;
    setStep('provider');
    setApiKey('');
    setChanging(false);
    setShowKey(false);
    setKeyError(null);
    setWorkspaceError(null);
    setSubmitError(null);
  }

  function keepStoredKey() {
    setChanging(false);
    setApiKey('');
    setShowKey(false);
    setKeyError(null);
  }

  async function browse() {
    if (busy || browsing) return;
    setBrowsing(true);
    try {
      const picked = await onPickDirectory();
      if (picked !== null && picked.trim().length > 0) {
        setWorkspace(picked);
        setWorkspaceError(null);
      }
    } finally {
      setBrowsing(false);
    }
  }

  function retryLoad() {
    setAttempt((count) => count + 1);
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || provider === null) return;

    const needsKey = keyInputNeeded(provider, changing);
    const nextKeyError = validateApiKey(apiKey, needsKey, provider.label);
    const nextWorkspaceError = validateWorkspacePath(workspace);
    setKeyError(nextKeyError);
    setWorkspaceError(nextWorkspaceError);
    setSubmitError(null);
    if (nextKeyError !== null || nextWorkspaceError !== null) {
      if (nextKeyError !== null) {
        keyInputRef.current?.focus();
      } else {
        workspaceInputRef.current?.focus();
      }
      return;
    }

    const request = buildCompleteSetupRequest({
      provider,
      model: modelId,
      workspace,
      apiKey,
      changing,
    });
    setBusy(true);
    try {
      const snapshot = await completeSetup(request);
      onReady(snapshot);
    } catch (reason) {
      setSubmitError(describeError(reason));
      setBusy(false);
      void refreshInfo();
    }
  }

  // --- Loading state --------------------------------------------------------
  if (loading && info === null) {
    return (
      <div className="onboarding-view">
        <div className="card onboarding-loading" role="status" aria-live="polite">
          <Spinner size={18} />
          <div>
            <div className="onboarding-loading-title">Preparing setup…</div>
            <div className="muted">Reading your model catalog and saved settings.</div>
          </div>
        </div>
      </div>
    );
  }

  // --- Readable fallback when setup info itself cannot load -----------------
  if (info === null || !hasProviders) {
    const message =
      loadError ??
      'The model catalog does not define any providers. Restore config/models.toml, then retry.';
    const details = [loadError, startupError.trim()].filter(
      (entry): entry is string => typeof entry === 'string' && entry.trim().length > 0,
    );
    return (
      <div className="onboarding-view onboarding-fallback-view">
        <header className="onboarding-head">
          <span className="onboarding-eyebrow">First-run setup</span>
          <h2>Setup needs attention</h2>
          <p className="onboarding-subtitle">
            We couldn&apos;t load your setup information. Fix the file called out below, then retry
            — your existing settings are left untouched.
          </p>
        </header>
        <div className="card onboarding-fallback">
          <div className="card-body stack-md">
            <div className="error-banner onboarding-fallback-error" role="alert">
              <CircleAlert size={15} aria-hidden="true" />
              <span>{message}</span>
            </div>
            {details.length > 0 && (
              <details className="onboarding-details">
                <summary>Technical details</summary>
                <pre>{details.join('\n\n')}</pre>
              </details>
            )}
            <div className="onboarding-actions">
              <button type="button" className="button button-quiet" onClick={onOpenSettings}>
                <SettingsIcon size={14} aria-hidden="true" />
                Open settings &amp; updates
              </button>
              <span className="onboarding-actions-spacer" />
              <button
                type="button"
                className="button button-primary"
                onClick={retryLoad}
                disabled={loading}
              >
                {loading ? <Spinner size={14} /> : <RefreshCw size={14} aria-hidden="true" />}
                {loading ? 'Retrying…' : 'Retry'}
              </button>
            </div>
          </div>
        </div>
      </div>
    );
  }

  // --- Step 1: choose a provider --------------------------------------------
  if (activeStep === 'provider') {
    return (
      <div className="onboarding-view">
        <header className="onboarding-head">
          <span className="onboarding-eyebrow">
            {reconfigure ? 'MODEL & PROVIDER · STEP 1 OF 2' : PROVIDER_STEP_EYEBROW}
          </span>
          <h2>{reconfigure ? 'Update your provider' : 'Welcome to TruongCode'}</h2>
          <p className="onboarding-subtitle">
            {reconfigure
              ? 'Switch providers, rotate a key, or pick a different default model.'
              : "Pick a provider and paste a key — we'll handle the config."}
          </p>
        </header>

        <div className="grid-2 provider-grid" role="group" aria-label="Providers">
          {providerChoices(info).map(({ provider: choice, recommended, keyDetected }) => {
            const detected = keyDetectedLabel(choice);
            return (
              <button
                key={choice.id}
                type="button"
                className="selectable-card provider-card"
                onClick={() => chooseProvider(choice)}
                aria-label={`${choice.label}${recommended ? ' — recommended' : ''}${
                  keyDetected ? ' — key detected' : ''
                }. Continue`}
                autoFocus={choice.id === preferredProviderId}
              >
                <span className="provider-card-top">
                  <ProviderMark providerId={choice.id} />
                  <span className="provider-card-copy">
                    <span className="provider-card-name-row">
                      <span className="provider-card-name">{choice.label}</span>
                      {recommended && (
                        <span className="badge provider-badge">{RECOMMENDED_LABEL}</span>
                      )}
                      {detected !== null && (
                        <span className="badge badge-ok provider-badge">
                          <Check size={11} aria-hidden="true" />
                          {detected}
                        </span>
                      )}
                    </span>
                    <span className="provider-card-desc">{choice.description}</span>
                  </span>
                </span>
                <span className="provider-card-foot">
                  <span className={`provider-key-hint${keyDetected ? ' is-ready' : ''}`}>
                    {keyDetected ? (
                      <>
                        <Check size={13} aria-hidden="true" />
                        Key ready — no retyping needed
                      </>
                    ) : (
                      <>
                        <KeyRound size={13} aria-hidden="true" />
                        Have an API key handy
                      </>
                    )}
                  </span>
                  <span className="provider-card-cta">
                    Continue
                    <ArrowRight size={14} aria-hidden="true" />
                  </span>
                </span>
              </button>
            );
          })}
        </div>

        <p className="muted onboarding-note">
          One key, one model, one folder. Everything stays local to this device.
        </p>

        <Footer
          startupError={startupError}
          onOpenSettings={onOpenSettings}
          onCancel={onCancel}
        />
      </div>
    );
  }

  // --- Step 2: connect the chosen provider ----------------------------------
  const selected = provider;
  if (selected === null) {
    // Defensive: setup info changed underneath the selection; render step 1.
    return (
      <div className="onboarding-view">
        <div className="card onboarding-loading" role="status">
          <Spinner size={18} />
          <div className="onboarding-loading-title">Refreshing setup…</div>
        </div>
      </div>
    );
  }

  const needsKey = keyInputNeeded(selected, changing);
  const keyStatus = keyStatusFor(selected, changing);
  const modelChoices = modelOptionsFor(selected);
  const selectedModel = selected.models.find((model) => model.id === modelId) ?? null;
  const heading = connectHeading(selected);

  return (
    <div className="onboarding-view">
      <button
        type="button"
        className="button button-quiet onboarding-back"
        onClick={backToProviders}
        disabled={busy}
      >
        <ArrowLeft size={14} aria-hidden="true" />
        Providers
      </button>

      <header className="onboarding-head onboarding-connect-head">
        <span className="onboarding-eyebrow">
          {reconfigure ? 'MODEL & PROVIDER · STEP 2 OF 2' : CONNECT_STEP_EYEBROW}
        </span>
        <div className="onboarding-title-row">
          <ProviderMark providerId={selected.id} small />
          <h2 id="onboarding-connect-heading" ref={headingRef} tabIndex={-1}>
            {heading}
          </h2>
        </div>
        <p className="onboarding-subtitle">
          Paste your API key and pick a model — everything else is handled for you.
        </p>
      </header>

      <form
        className="card onboarding-card"
        onSubmit={submit}
        noValidate
        aria-labelledby="onboarding-connect-heading"
      >
        <div className="card-body onboarding-card-body">
          <section className="onboarding-section">
            <div className="onboarding-field-head">
              {needsKey ? (
                <label className="onboarding-label" htmlFor="onboarding-api-key">
                  API key
                </label>
              ) : (
                <span className="onboarding-label">API key</span>
              )}
              {needsKey && selected.key_url !== null && (
                <button
                  type="button"
                  className="button button-quiet onboarding-link"
                  onClick={() => {
                    if (selected.key_url !== null) {
                      void openExternalUrl(selected.key_url);
                    }
                  }}
                  disabled={busy}
                >
                  Get an API key
                  <ExternalLink size={12} aria-hidden="true" />
                </button>
              )}
            </div>

            {keyStatus.kind === 'environment' && (
              <>
                <div className="ok-banner onboarding-key-banner" role="status">
                  <Check size={14} aria-hidden="true" />
                  <span>{keyStatus.message}</span>
                </div>
                {keyStatus.detail !== null && (
                  <p className="muted onboarding-hint">{keyStatus.detail}</p>
                )}
              </>
            )}

            {keyStatus.kind === 'stored' && (
              <div className="onboarding-key-row">
                <div className="onboarding-key-summary">
                  <span className="onboarding-key-check" aria-hidden="true">
                    <Check size={14} />
                  </span>
                  <div>
                    <div className="onboarding-key-title">{keyStatus.message}</div>
                    {keyStatus.detail !== null && (
                      <div className="muted onboarding-key-detail">{keyStatus.detail}</div>
                    )}
                  </div>
                </div>
                {canChangeStoredKey(selected, changing) && (
                  <button
                    type="button"
                    className="button"
                    onClick={() => {
                      setChanging(true);
                      setApiKey('');
                      setShowKey(false);
                      setKeyError(null);
                    }}
                    disabled={busy}
                  >
                    Change key
                  </button>
                )}
              </div>
            )}

            {needsKey && (
              <>
                <div className="onboarding-key-input-row">
                  <input
                    ref={keyInputRef}
                    id="onboarding-api-key"
                    className="text-input onboarding-key-input"
                    type={showKey ? 'text' : 'password'}
                    value={apiKey}
                    onChange={(event) => {
                      setApiKey(event.target.value);
                      if (keyError !== null) setKeyError(null);
                    }}
                    placeholder={selected.key_placeholder}
                    autoComplete="off"
                    autoCapitalize="off"
                    autoCorrect="off"
                    spellCheck={false}
                    disabled={busy}
                    aria-invalid={keyError !== null ? 'true' : undefined}
                    aria-describedby="onboarding-key-hint"
                  />
                  <button
                    type="button"
                    className="icon-button onboarding-key-toggle"
                    onClick={() => setShowKey((visible) => !visible)}
                    aria-label={showKey ? 'Hide API key' : 'Show API key'}
                    aria-pressed={showKey}
                    title={showKey ? 'Hide API key' : 'Show API key'}
                    disabled={busy}
                  >
                    {showKey ? (
                      <EyeOff size={15} aria-hidden="true" />
                    ) : (
                      <Eye size={15} aria-hidden="true" />
                    )}
                  </button>
                </div>
                <div className="onboarding-hint-row">
                  <p id="onboarding-key-hint" className="muted onboarding-hint">
                    {changing
                      ? 'Paste a new key to replace the one saved on this device.'
                      : 'Saved to your local credentials file — it never leaves this device.'}
                  </p>
                  {canKeepStoredKey(selected, changing) && (
                    <button
                      type="button"
                      className="button button-quiet onboarding-link"
                      onClick={keepStoredKey}
                      disabled={busy}
                    >
                      Use saved key
                    </button>
                  )}
                </div>
              </>
            )}

            {keyError !== null && (
              <p className="onboarding-field-error" role="alert">
                {keyError}
              </p>
            )}
          </section>

          <section className="onboarding-section">
            <div className="onboarding-field-head">
              <span className="onboarding-label" id="onboarding-model-label">
                Model
              </span>
            </div>
            <Dropdown
              label="Model"
              className="onboarding-dropdown"
              value={modelId}
              options={modelChoices}
              onChange={setModelId}
              disabled={busy || modelChoices.length === 0}
              title={selectedModel?.label ?? modelId}
            />
            <p className="muted onboarding-hint">
              {modelId === selected.recommended_model
                ? 'Recommended for this provider — you can switch models any time from the workbench header.'
                : 'You can switch models any time from the workbench header.'}
            </p>
          </section>

          <section className="onboarding-section">
            <label className="onboarding-label" htmlFor="onboarding-workspace">
              Workspace
            </label>
            <div className="onboarding-workspace-row">
              <input
                ref={workspaceInputRef}
                id="onboarding-workspace"
                className="text-input onboarding-workspace-input"
                type="text"
                value={workspace}
                onChange={(event) => {
                  setWorkspace(event.target.value);
                  if (workspaceError !== null) setWorkspaceError(null);
                }}
                placeholder="/Users/you/project"
                spellCheck={false}
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                disabled={busy}
                aria-invalid={workspaceError !== null ? 'true' : undefined}
                aria-describedby="onboarding-workspace-hint"
              />
              <button
                type="button"
                className="button onboarding-browse"
                onClick={() => void browse()}
                disabled={busy || browsing}
              >
                {browsing ? (
                  <Spinner size={14} />
                ) : (
                  <FolderOpen size={14} aria-hidden="true" />
                )}
                {browsing ? 'Choosing…' : 'Browse folder…'}
              </button>
            </div>
            <p id="onboarding-workspace-hint" className="muted onboarding-hint">
              Sessions and snapshots stay in this folder.
            </p>
            {workspaceError !== null && (
              <p className="onboarding-field-error" role="alert">
                {workspaceError}
              </p>
            )}
          </section>

          {submitError !== null && (
            <div className="error-banner onboarding-submit-error" role="alert">
              <CircleAlert size={15} aria-hidden="true" />
              <span>{submitError}</span>
            </div>
          )}

          <div className="onboarding-actions">
            <span className="muted onboarding-actions-note">
              You can switch models any time from the workbench header.
            </span>
            <button
              type="submit"
              className="button button-primary onboarding-start"
              disabled={busy}
            >
              {busy ? (
                <Spinner size={14} />
              ) : (
                <Sparkles size={14} aria-hidden="true" />
              )}
              {busy ? START_BUSY_LABEL : START_LABEL}
              {!busy && <ArrowRight size={14} aria-hidden="true" />}
            </button>
          </div>
        </div>
      </form>

      <Footer
        startupError={startupError}
        onOpenSettings={onOpenSettings}
        onCancel={onCancel}
      />
    </div>
  );
}
