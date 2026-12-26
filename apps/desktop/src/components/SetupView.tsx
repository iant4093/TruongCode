// Guided first-run onboarding shown inside the regular desktop shell when
// `bootstrap()` reports that TruongCode is not configured yet (T7 — OpenCode
// style). Three steps:
//   1. Provider browser — search the expanded catalog, popular rows first,
//      show all providers, or jump to a custom OpenAI-compatible endpoint.
//   2. Connect — existing API-key flow (env/stored/change/get key) plus a
//      searchable model picker with context + reasoning badges.
//   3. Workspace — folder input/picker + summary + Start.
// Custom providers open their own short form and then continue to the
// workspace step; `complete_setup` saves the user catalog + key + global config
// and opens the workspace in one call, without a restart.
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { GatewayModels } from './GatewayModels';
import { CustomModelReview, CustomModelSummary } from './CustomModelReview';
import { editGatewayReview, gatewayRows, type GatewayReview } from '../lib/gatewayDiscovery';
import { mediaLabel } from '../lib/inputMedia';
import {
  ArrowLeft,
  ArrowRight,
  Boxes,
  Check,
  CircleAlert,
  Cloud,
  Cpu,
  ExternalLink,
  Eye,
  EyeOff,
  Flame,
  FolderOpen,
  Gauge,
  Gem,
  Globe,
  KeyRound,
  Plug,
  RefreshCw,
  Search,
  Server,
  Settings as SettingsIcon,
  ShieldCheck,
  Sparkles,
  Wind,
  X,
  Zap,
} from 'lucide-react';
import {
  completeSetup,
  getSetupInfo,
  pickWorkspaceDirectory,
  type CustomProviderInput,
  type DiscoveryRequest,
  type SetupInfo,
  type SetupModel,
  type SetupProvider,
  type WorkspaceSnapshot,
} from '../contract';
import {
  CONNECT_STEP_EYEBROW,
  CUSTOM_PROVIDER_LABEL,
  CUSTOM_STEP_EYEBROW,
  EMPTY_CUSTOM_PROVIDER_DRAFT,
  POPULAR_HEADING,
  PROVIDER_STEP_EYEBROW,
  RECOMMENDED_LABEL,
  START_BUSY_LABEL,
  START_LABEL,
  WORKSPACE_STEP_EYEBROW,
  buildCompleteSetupRequest,
  buildCustomSetupRequest,
  canChangeStoredKey,
  canKeepStoredKey,
  connectHeading,
  filterModels,
  formatContextWindow,
  initialModelFor,
  initialProviderId,
  connectSubtitleFor,
  keyDetectedLabel,
  keyInputNeeded,
  keyStatusFor,
  keySummaryFor,
  modelCountLabel,
  providerBrowser,
  providerById,
  resolveSetupDestination,
  setupWorkspaceKey,
  type SetupDestination,
  providerAccessHint,
  providerBlurb,
  validateApiKey,
  validateCustomProvider,
  validateWorkspacePath,
  type CustomProviderDraft,
  type CustomProviderErrors,
  type OnboardingStep,
  type ProviderChoice,
} from '../lib/onboarding';
import { describeError } from '../lib/format';
import { openExternalUrl } from '../lib/tauri';
import { Spinner } from './ui';

const PROVIDER_ICONS: Record<string, typeof Sparkles> = {
  anthropic: Sparkles,
  openai: Zap,
  google: Gem,
  openrouter: Globe,
  meta: KeyRound,
  deepseek: Cpu,
  xai: Wind,
  groq: Gauge,
  mistral: Flame,
  togetherai: Boxes,
  fireworks: Flame,
  cerebras: Cpu,
  vercel: Cloud,
};

function ProviderMark({
  providerId,
  custom = false,
  small = false,
}: {
  providerId: string;
  custom?: boolean;
  small?: boolean;
}) {
  const Icon = custom ? Server : (PROVIDER_ICONS[providerId] ?? Plug);
  return (
    <span
      className={`provider-mark${small ? ' is-small' : ''}${custom ? ' is-custom' : ''}`}
      aria-hidden="true"
    >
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
          Keys are stored locally.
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

function ProviderRow({
  choice,
  onChoose,
  autoFocus,
}: {
  choice: ProviderChoice;
  onChoose: (provider: SetupProvider) => void;
  autoFocus?: boolean;
}) {
  const { provider, recommended, keyDetected } = choice;
  const detected = keyDetectedLabel(provider);
  return (
    <button
      type="button"
      className={`provider-row${recommended ? ' is-recommended' : ''}`}
      onClick={() => onChoose(provider)}
      aria-label={`${provider.label}${recommended ? ' — recommended' : ''}${
        keyDetected ? ' — key detected' : ''
      }. ${provider.description}. Continue`}
      data-provider={provider.id}
      autoFocus={autoFocus}
    >
      <ProviderMark providerId={provider.id} custom={provider.custom} />
      <span className="provider-row-copy">
        <span className="provider-row-name-line">
          <span className="provider-row-name">{provider.label}</span>
          {recommended && <span className="badge provider-badge">{RECOMMENDED_LABEL}</span>}
          {detected !== null && (
            <span className="badge badge-ok provider-badge">
              <Check size={11} aria-hidden="true" />
              {detected}
            </span>
          )}
          {provider.custom && <span className="badge provider-badge">Custom</span>}
          {provider.id === 'opencode' && (
            <span className="badge provider-badge">Requires key</span>
          )}
        </span>
        <span className="provider-row-desc">{providerBlurb(provider)}</span>
        <span className={`provider-row-hint${keyDetected ? ' is-ready' : ''}`}>
          {keyDetected ? (
            <>
              <Check size={12} aria-hidden="true" />
              Key ready
            </>
          ) : !provider.key_required ? (
            <>
              <KeyRound size={12} aria-hidden="true" />
              {providerAccessHint(provider)} · {provider.models.length} model
              {provider.models.length === 1 ? '' : 's'}
            </>
          ) : (
            <>
              <KeyRound size={12} aria-hidden="true" />
              {provider.env_var} · {provider.models.length} model{provider.models.length === 1 ? '' : 's'}
            </>
          )}
        </span>
      </span>
      <span className="provider-row-cta" aria-hidden="true">
        <ArrowRight size={15} />
      </span>
    </button>
  );
}

function ModelOption({
  model,
  selected,
  recommended,
  onSelect,
}: {
  model: SetupModel;
  selected: boolean;
  recommended: boolean;
  onSelect: () => void;
}) {
  const context = formatContextWindow(model.context_window);
  const media = mediaLabel(model.input_media);
  return (
    <button
      type="button"
      role="option"
      aria-selected={selected}
      className={`onboarding-model-option${selected ? ' is-selected' : ''}`}
      onClick={onSelect}
      data-model={model.id}
    >
      <span className={`onboarding-model-check${selected ? ' is-on' : ''}`} aria-hidden="true">
        {selected && <Check size={12} strokeWidth={2.4} />}
      </span>
      <span className="onboarding-model-copy">
        <span className="onboarding-model-name">{model.label}</span>
        {model.id !== model.label && <span className="onboarding-model-id mono">{model.id}</span>}
        {media && <span className="model-media-label" title={media}>{media}</span>}
      </span>
      <span className="onboarding-model-badges">
        {model.supports_tools === false && <span className="badge provider-badge">Chat only</span>}
        {recommended && <span className="badge provider-badge">Recommended</span>}
        {model.free && (
          <span className="badge onboarding-free-badge" data-free="true">
            Free
          </span>
        )}
        {model.reasoning && <span className="badge onboarding-reasoning-badge">Reasoning</span>}
        {context.length > 0 && <span className="badge onboarding-context-badge">{context} context</span>}
      </span>
    </button>
  );
}

export function SetupView({
  startupError,
  onReady,
  onOpenSettings,
  onPickDirectory = pickWorkspaceDirectory,
  reconfigure = false,
  destination,
  fromProject,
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
  destination?: SetupDestination;
  /** The active project when opened from the composer. */
  fromProject?: string;
  /** Return to the view that opened setup. */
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

  const [providerQuery, setProviderQuery] = useState('');
  const [showAllProviders, setShowAllProviders] = useState(false);
  const [modelQuery, setModelQuery] = useState('');

  const [customDraft, setCustomDraft] = useState<CustomProviderDraft>(EMPTY_CUSTOM_PROVIDER_DRAFT);
  const [customErrors, setCustomErrors] = useState<CustomProviderErrors>({});
  const [customInput, setCustomInput] = useState<CustomProviderInput | null>(null);
  const [customActive, setCustomActive] = useState(false);
  const [customKeyCleared, setCustomKeyCleared] = useState(false);
  const [discoveryFormat, setDiscoveryFormat] = useState<DiscoveryRequest['format']>('openai');
  const [review, setReview] = useState<GatewayReview | null>(null);

  const [keyError, setKeyError] = useState<string | null>(null);
  const [modelError, setModelError] = useState<string | null>(null);
  const [workspaceError, setWorkspaceError] = useState<string | null>(null);
  const [submitError, setSubmitError] = useState<string | null>(null);

  const headingRef = useRef<HTMLHeadingElement>(null);
  const keyInputRef = useRef<HTMLInputElement>(null);
  const workspaceInputRef = useRef<HTMLInputElement>(null);
  const customIdRef = useRef<HTMLInputElement>(null);
  const customUrlRef = useRef<HTMLInputElement>(null);
  const customModelsRef = useRef<HTMLTextAreaElement>(null);
  const customContextRef = useRef<HTMLInputElement>(null);
  const providerSearchRef = useRef<HTMLInputElement>(null);
  const owner = useRef<symbol | null>(null);

  // Initial load: fetch setup info, prefill the workspace and preselect the
  // backend-preferred provider. Retry bumps `attempt` and re-runs this effect.
  useLayoutEffect(() => {
    // Retire credentials and staged settings before the next lookup, even
    // when the native request is delayed or the same project reopens.
    const ticket = Symbol();
    owner.current = ticket;
    setInfo(null);
    setDiscoveryFormat('openai');
    setReview(null);
    setCustomDraft(EMPTY_CUSTOM_PROVIDER_DRAFT);
    setCustomInput(null);
    setApiKey('');
    setShowKey(false);
    setBusy(false);
    setBrowsing(false);
    setStep('provider');
    setLoading(true);
    setLoadError(null);
    getSetupInfo()
      .then((next) => {
        if (owner.current !== ticket) return;
        const action = destination && resolveSetupDestination(next, destination);
        if (action === null) {
          setInfo(null);
          setLoadError('The workspace or provider details changed. Cancel setup and choose again in Settings.');
          setLoading(false);
          return;
        }
        const selected = action === 'custom' ? undefined : action;
        setInfo(next);
        setWorkspace(fromProject ?? next.workspace_path);
        setProviderId(selected?.id ?? initialProviderId(next));
        setModelId(selected ? initialModelFor(selected, next.configured_model) : '');
        setChanging(false);
        setKeyError(null);
        setModelError(null);
        setWorkspaceError(null);
        setSubmitError(null);
        setStep(action === 'custom' ? 'custom' : selected ? 'connect' : 'provider');
        setProviderQuery('');
        setShowAllProviders(false);
        setModelQuery('');
        setCustomKeyCleared(false);
        setCustomErrors({});
        setCustomActive(false);
        setLoading(false);
      })
      .catch((reason: unknown) => {
        if (owner.current !== ticket) return;
        setInfo(null);
        setLoadError(destination ? 'Could not verify this provider. Retry or return to Settings.' : describeError(reason));
        setLoading(false);
      });
    return () => { owner.current = null; };
  }, [attempt, fromProject, reconfigure, destination]);

  const provider = info === null ? null : providerById(info, providerId);
  const preferredProviderId = info === null ? null : initialProviderId(info);
  const hasProviders = info !== null && info.providers.length > 0;
  const providerForStep = customActive ? null : provider;

  // Move focus to the step heading after navigating so keyboard and
  // screen-reader users land at the top of the new step.
  useEffect(() => {
    if (step !== 'provider' || loadError) headingRef.current?.focus();
  }, [step, loadError]);

  // Best-effort refresh after a failed submit so key detection stays accurate
  // (for example, the key was saved but the runtime build failed). A removed
  // provider must lead to recovery, never a workspace page with no selection.
  async function refreshInfo() {
    if (!info || !provider) return;
    const ticket = owner.current;
    try {
      const next = await getSetupInfo();
      if (owner.current !== ticket) return;
      const updated = providerById(next, provider.id);
      if (updated?.models.some((model) => model.id === modelId) &&
          (!destination || (setupWorkspaceKey(info) === destination.workspace &&
            resolveSetupDestination(next, { action: provider, workspace: destination.workspace })))) {
        setInfo(next);
        if (updated.key_source !== 'missing') {
          setChanging(false);
          setApiKey('');
          setShowKey(false);
        }
        return;
      }
    } catch {
      if (owner.current !== ticket || !destination) return;
    }
    setInfo(null);
    setApiKey('');
    setShowKey(false);
    setLoadError('Could not verify the selected provider and model. Review the provider again before saving.');
  }

  function clearTransientErrors() {
    setKeyError(null);
    setModelError(null);
    setWorkspaceError(null);
    setSubmitError(null);
  }

  function chooseProvider(next: SetupProvider) {
    if (busy) return;
    setProviderId(next.id);
    setModelId(initialModelFor(next, info?.configured_model ?? null));
    setModelQuery('');
    setApiKey('');
    setChanging(false);
    setShowKey(false);
    setCustomActive(false);
    setCustomInput(null);
    clearTransientErrors();
    setStep('connect');
  }

  function openCustomForm() {
    if (busy) return;
    setShowKey(false);
    setCustomActive(false);
    setCustomErrors({});
    setSubmitError(null);
    setWorkspaceError(null);
    setStep('custom');
  }

  function backToProviders() {
    if (busy) return;
    setCustomInput(null);
    setReview(null);
    if (customDraft.apiKey) {
      setCustomKeyCleared(true);
      setCustomDraft((draft) => ({ ...draft, apiKey: '' }));
    }
    setStep('provider');
    setCustomActive(false);
    setApiKey('');
    setChanging(false);
    setShowKey(false);
    setModelQuery('');
    clearTransientErrors();
  }

  function backFromConnect() {
    if (busy) return;
    setStep('provider');
    setModelQuery('');
    clearTransientErrors();
  }

  function keepStoredKey() {
    setChanging(false);
    setApiKey('');
    setShowKey(false);
    setKeyError(null);
  }

  async function browse() {
    if (busy || browsing) return;
    const ticket = owner.current;
    setBrowsing(true);
    try {
      const picked = await onPickDirectory();
      if (owner.current !== ticket) return;
      if (picked !== null && picked.trim().length > 0) {
        setWorkspace(picked);
        setWorkspaceError(null);
      }
    } finally {
      if (owner.current === ticket) setBrowsing(false);
    }
  }

  function retryLoad() {
    setAttempt((count) => count + 1);
  }

  function continueFromConnect() {
    if (busy || provider === null) return;
    const keyRequired = provider.key_required !== false;
    const needsKey = keyInputNeeded(provider, changing);
    const nextKeyError = validateApiKey(apiKey, needsKey, provider.label, keyRequired);
    const nextModelError =
      provider.models.some((model) => model.id === modelId) || provider.models.length === 0
        ? null
        : 'Choose a model to continue.';
    setKeyError(nextKeyError);
    setModelError(nextModelError);
    setSubmitError(null);
    if (nextKeyError !== null) {
      keyInputRef.current?.focus();
      return;
    }
    if (nextModelError !== null) return;
    setStep('workspace');
  }

  function continueFromCustom() {
    if (busy || info === null) return;
    const bundledIds = info.providers.filter((entry) => !entry.custom).map((entry) => entry.id);
    const result = validateCustomProvider(customDraft, bundledIds);
    setCustomErrors(result.errors);
    setSubmitError(null);
    if (result.input === null) {
      if (result.errors.id) customIdRef.current?.focus();
      else if (result.errors.baseUrl) customUrlRef.current?.focus();
      else if (result.errors.modelIds) customModelsRef.current?.focus();
      else if (result.errors.contextWindow) customContextRef.current?.focus();
      return;
    }
    const { input } = result;
    const modelSettings = gatewayRows(review, input.modelIds, input.contextWindow)
      .filter((row) => review?.selected.includes(row.id));
    setCustomInput(modelSettings.length ? { ...input, modelSettings } : input);
    setCustomActive(true);
    setWorkspaceError(null);
    setStep('workspace');
  }

  function backFromWorkspace() {
    if (busy) return;
    setSubmitError(null);
    setWorkspaceError(null);
    if (customActive) setCustomInput(null);
    setStep(customActive ? 'custom' : 'connect');
  }

  function patchCustom(field: keyof CustomProviderDraft, value: string) {
    // Do not silently forward a previously typed key to an edited endpoint.
    const clearKey = field === 'baseUrl' && customDraft.apiKey !== '' &&
      customDraft.baseUrl.trim() !== value.trim();
    if (clearKey) {
      setShowKey(false);
      setCustomKeyCleared(true);
    } else if (field === 'apiKey') {
      setCustomKeyCleared(false);
    }
    setCustomInput(null);
    setReview((current) => editGatewayReview(current, field, value));
    setCustomDraft((draft) => ({ ...draft, ...(clearKey ? { apiKey: '' } : {}), [field]: value }));
    const errorField: keyof CustomProviderErrors | null =
      field === 'id'
        ? 'id'
        : field === 'baseUrl'
          ? 'baseUrl'
          : field === 'modelIdsText'
            ? 'modelIds'
            : field === 'contextWindowText'
              ? 'contextWindow'
              : null;
    if (errorField !== null && customErrors[errorField] !== undefined) {
      setCustomErrors((errors) => ({ ...errors, [errorField]: undefined }));
    }
    if (submitError !== null) setSubmitError(null);
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    const nextWorkspaceError = validateWorkspacePath(workspace);
    setWorkspaceError(nextWorkspaceError);
    setSubmitError(null);
    if (nextWorkspaceError !== null) {
      workspaceInputRef.current?.focus();
      return;
    }
    let request;
    if (customActive) {
      if (customInput === null) {
        setSubmitError('Custom provider details are missing. Go back and review.');
        return;
      }
      request = buildCustomSetupRequest(customInput, workspace);
    } else {
      if (provider === null) return;
      request = buildCompleteSetupRequest({
        provider,
        model: modelId,
        workspace,
        apiKey,
        changing,
      });
    }
    const ticket = owner.current;
    setBusy(true);
    try {
      const snapshot = await completeSetup(request);
      onReady(snapshot);
    } catch (reason) {
      if (owner.current !== ticket) return;
      const message = describeError(reason);
      setSubmitError(request.apiKey && message.includes(request.apiKey)
        ? 'Setup failed. Check the provider details and try again.'
        : message);
      if (!customActive) await refreshInfo();
      if (owner.current === ticket) setBusy(false);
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
          </div>
        </div>
        {onCancel && (
          <Footer startupError="" onOpenSettings={onOpenSettings} onCancel={onCancel} />
        )}
      </div>
    );
  }

  // --- Readable fallback when setup info itself cannot load -----------------
  if (info === null || !hasProviders) {
    const message =
      loadError ??
      'No providers configured. Restore config/models.toml, then retry.';
    const details = [loadError, startupError.trim()].filter(
      (entry): entry is string => typeof entry === 'string' && entry.trim().length > 0,
    );
    return (
      <div className="onboarding-view onboarding-fallback-view">
        <header className="onboarding-head">
          <span className="onboarding-eyebrow">{reconfigure ? 'Model & provider' : 'First-run setup'}</span>
          <h2 ref={headingRef} tabIndex={-1}>Setup needs attention</h2>
          <p className="onboarding-subtitle">
            Couldn&apos;t load setup. Fix the error below, then retry.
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
              {onCancel ? (
                <button type="button" className="button button-quiet onboarding-settings-link" onClick={onCancel}>
                  Cancel setup
                </button>
              ) : (
                <button type="button" className="button button-quiet" onClick={onOpenSettings}>
                  <SettingsIcon size={14} aria-hidden="true" />
                  Settings &amp; updates
                </button>
              )}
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

  // --- Step 1: provider browser ---------------------------------------------
  if (step === 'provider' || (step === 'connect' && provider === null)) {
    const browser = providerBrowser(info, providerQuery);
    const searching = browser.hasQuery;
    return (
      <div className="onboarding-view onboarding-provider-view">
        <header className="onboarding-head">
          <span className="onboarding-eyebrow">
            {reconfigure ? 'MODEL & PROVIDER 1/3' : PROVIDER_STEP_EYEBROW}
          </span>
          <h2>{reconfigure ? 'Update your provider' : 'Welcome to TruongCode'}</h2>
          <p className="onboarding-subtitle">
            {fromProject
              ? <>Opened from <bdi className="mono" title={fromProject}>{fromProject}</bdi>. Saving changes your default provider across projects.</>
              : reconfigure ? 'Switch provider, key or model.' : 'Choose a provider.'}
          </p>
        </header>

        <div className="onboarding-provider-toolbar">
          <div className="onboarding-search-field">
            <Search size={15} aria-hidden="true" className="onboarding-search-icon" />
            <input
              ref={providerSearchRef}
              id="onboarding-provider-search"
              type="search"
              className="text-input onboarding-provider-search"
              placeholder="Search providers…"
              aria-label="Search providers"
              value={providerQuery}
              onChange={(event) => {
                setProviderQuery(event.target.value);
                if (showAllProviders) setShowAllProviders(false);
              }}
              autoComplete="off"
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              disabled={busy}
            />
            {providerQuery.length > 0 && (
              <button
                type="button"
                className="icon-button onboarding-search-clear"
                onClick={() => {
                  setProviderQuery('');
                  providerSearchRef.current?.focus();
                }}
                aria-label="Clear provider search"
                title="Clear provider search"
                disabled={busy}
              >
                <X size={14} aria-hidden="true" />
              </button>
            )}
          </div>
          <span className="onboarding-provider-count muted" aria-live="polite">
            {searching
              ? `${browser.matching.length} of ${browser.total}`
              : `${browser.total} providers`}
          </span>
        </div>

        {searching ? (
          browser.matching.length === 0 ? (
            <div className="card onboarding-provider-empty">
              <div className="card-body stack-sm">
                <div className="onboarding-provider-empty-title">
                  No providers match &ldquo;{providerQuery.trim()}&rdquo;
                </div>
                <p className="muted">
                  Try a name, model or protocol, or use a custom endpoint.
                </p>
                <div>
                  <button
                    type="button"
                    className="button"
                    onClick={() => {
                      setProviderQuery('');
                      providerSearchRef.current?.focus();
                    }}
                  >
                    Clear search
                  </button>
                </div>
              </div>
            </div>
          ) : (
            <section className="onboarding-provider-section" aria-labelledby="onboarding-search-results">
              <div className="onboarding-section-label" id="onboarding-search-results">
                Providers <span className="muted">({browser.matching.length})</span>
              </div>
              <div className="onboarding-provider-grid" role="group" aria-label="Provider search results">
                {browser.popular.map((choice, index) => (
                  <ProviderRow
                    key={choice.provider.id}
                    choice={choice}
                    onChoose={chooseProvider}
                    autoFocus={index === 0}
                  />
                ))}
              </div>
            </section>
          )
        ) : (
          <>
            <section className="onboarding-provider-section" aria-labelledby="onboarding-popular-title">
              <div className="onboarding-section-label" id="onboarding-popular-title">
                {POPULAR_HEADING}
              </div>
              <div className="onboarding-provider-grid" role="group" aria-label="Popular providers">
                {browser.popular.map((choice, index) => (
                  <ProviderRow
                    key={choice.provider.id}
                    choice={choice}
                    onChoose={chooseProvider}
                    autoFocus={choice.provider.id === preferredProviderId && index === 0}
                  />
                ))}
              </div>
            </section>
            {showAllProviders && browser.others.length > 0 && (
              <section className="onboarding-provider-section" aria-labelledby="onboarding-more-title">
                <div className="onboarding-section-label" id="onboarding-more-title">
                  More providers
                </div>
                <div className="onboarding-provider-grid" role="group" aria-label="More providers">
                  {browser.others.map((choice) => (
                    <ProviderRow key={choice.provider.id} choice={choice} onChoose={chooseProvider} />
                  ))}
                </div>
              </section>
            )}
          </>
        )}

        {!searching && browser.others.length > 0 && (
          <div className="onboarding-show-all-row">
            <button
              type="button"
              className="button onboarding-show-all"
              aria-expanded={showAllProviders}
              aria-controls="onboarding-more-title"
              onClick={() => setShowAllProviders((visible) => !visible)}
              disabled={busy}
            >
              {showAllProviders
                ? 'Show fewer providers'
                : `Show all providers (${browser.total})`}
            </button>
          </div>
        )}

        <button
          type="button"
          className="onboarding-custom-cta"
          onClick={openCustomForm}
          disabled={busy}
          data-action="custom-provider"
        >
          <ProviderMark providerId="custom" custom />
          <span className="onboarding-custom-copy">
            <span className="onboarding-custom-title">{CUSTOM_PROVIDER_LABEL}</span>
            <span className="onboarding-custom-desc">
              Ollama, LM Studio, vLLM or any compatible endpoint.
            </span>
          </span>
          <ArrowRight size={15} aria-hidden="true" />
        </button>

        <Footer startupError={startupError} onOpenSettings={onOpenSettings} onCancel={onCancel} />
      </div>
    );
  }

  // --- Custom provider form -------------------------------------------------
  if (step === 'custom') {
    const bundledIds = info.providers.filter((entry) => !entry.custom).map((entry) => entry.id);
    const validation = validateCustomProvider(customDraft, bundledIds);
    const normalizedId = validation.normalizedId;
    const reviewRows = validation.errors.contextWindow ? [] : gatewayRows(
      review, validation.modelIds, Number(customDraft.contextWindowText.trim() || '128000'),
    );
    const existingCustom = info.providers.some(
      (entry) => entry.custom && entry.id === normalizedId,
    );
    return (
      <div className="onboarding-view onboarding-custom-view">
        <button
          type="button"
          className="button button-quiet onboarding-back"
          onClick={backToProviders}
          disabled={busy}
        >
          <ArrowLeft size={14} aria-hidden="true" />
          Providers
        </button>
        <header className="onboarding-head">
          <span className="onboarding-eyebrow">
            {reconfigure ? 'MODEL & PROVIDER · CUSTOM' : CUSTOM_STEP_EYEBROW}
          </span>
          <h2 id="onboarding-custom-heading" ref={headingRef} tabIndex={-1}>
            Custom provider
          </h2>
          <p className="onboarding-subtitle">Any OpenAI-compatible endpoint — local or hosted.</p>
        </header>
        <form
          className="card onboarding-card"
          onSubmit={(event) => {
            event.preventDefault();
            continueFromCustom();
          }}
          noValidate
          aria-labelledby="onboarding-custom-heading"
        >
          <div className="card-body onboarding-card-body">
            <section className="onboarding-section">
              <label className="onboarding-label" htmlFor="onboarding-custom-id">
                Provider ID
              </label>
              <input
                ref={customIdRef}
                id="onboarding-custom-id"
                className="text-input"
                type="text"
                value={customDraft.id}
                onChange={(event) => patchCustom('id', event.target.value)}
                placeholder="ollama"
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                disabled={busy}
                aria-invalid={customErrors.id ? 'true' : undefined}
                aria-describedby="onboarding-custom-id-hint"
              />
              <p id="onboarding-custom-id-hint" className="muted onboarding-hint">
                Lowercase ID; built-in IDs are reserved.
                {normalizedId && normalizedId !== customDraft.id.trim() && (
                  <> Saved as <code>{normalizedId}</code>.</>
                )}{' '}
                Reusing an ID replaces it. Use a new ID when switching a saved key to another gateway.
                {existingCustom && (
                  <> <strong>This updates your existing custom provider `{normalizedId}`.</strong></>
                )}
              </p>
              {customErrors.id && (
                <p className="onboarding-field-error" role="alert">
                  {customErrors.id}
                </p>
              )}
            </section>

            <section className="onboarding-section">
              <label className="onboarding-label" htmlFor="onboarding-custom-url">
                Base URL
              </label>
              <input
                ref={customUrlRef}
                id="onboarding-custom-url"
                className="text-input"
                type="url"
                value={customDraft.baseUrl}
                onChange={(event) => patchCustom('baseUrl', event.target.value)}
                placeholder="http://localhost:11434/v1"
                spellCheck={false}
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                disabled={busy}
                aria-invalid={customErrors.baseUrl ? 'true' : undefined}
                aria-describedby="onboarding-custom-url-hint"
              />
              <p id="onboarding-custom-url-hint" className="muted onboarding-hint">
                OpenAI-compatible API root, usually ending in <code>/v1</code>.
              </p>
              {customErrors.baseUrl && (
                <p className="onboarding-field-error" role="alert">
                  {customErrors.baseUrl}
                </p>
              )}
            </section>

            <section className="onboarding-section">
              <div className="onboarding-field-head">
                <label className="onboarding-label" htmlFor="onboarding-custom-key">
                  API key <span className="muted">(optional)</span>
                </label>
              </div>
              <div className="onboarding-key-input-row">
                <input
                  id="onboarding-custom-key"
                  className="text-input onboarding-key-input"
                  type={showKey ? 'text' : 'password'}
                  value={customDraft.apiKey}
                  onChange={(event) => patchCustom('apiKey', event.target.value)}
                  placeholder="Leave blank for local servers"
                  autoComplete="off"
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  disabled={busy}
                  aria-describedby="onboarding-custom-key-hint"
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
                  {showKey ? <EyeOff size={15} aria-hidden="true" /> : <Eye size={15} aria-hidden="true" />}
                </button>
              </div>
              <p id="onboarding-custom-key-hint" className="muted onboarding-hint">
                {customKeyCleared && <strong role="status">Key cleared. Re-enter it if needed. </strong>}
                Leave blank for local servers. Setup uses a placeholder when no key is required.
              </p>
            </section>

            <section className="onboarding-section">
              <label className="onboarding-label" htmlFor="onboarding-custom-models">
                Model IDs
              </label>
              <textarea
                ref={customModelsRef}
                id="onboarding-custom-models"
                className="text-input onboarding-custom-models"
                rows={3}
                value={customDraft.modelIdsText}
                onChange={(event) => patchCustom('modelIdsText', event.target.value)}
                placeholder={'llama3.1:8b\nqwen2.5-coder:32b'}
                spellCheck={false}
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                disabled={busy}
                aria-invalid={customErrors.modelIds ? 'true' : undefined}
                aria-describedby="onboarding-custom-models-hint"
              />
              <p id="onboarding-custom-models-hint" className="muted onboarding-hint">
                One per line or comma-separated. First is default.
              </p>
              {customErrors.modelIds && (
                <p className="onboarding-field-error" role="alert">
                  {customErrors.modelIds}
                </p>
              )}
              <GatewayModels
                key={JSON.stringify([fromProject, reconfigure])}
                draft={customDraft}
                disabled={busy}
                format={discoveryFormat}
                onFormat={setDiscoveryFormat}
                source={review?.source}
                onReset={() => setReview(null)}
                onAdd={(text, nextReview) => {
                  patchCustom('modelIdsText', text);
                  setReview(nextReview);
                  customModelsRef.current?.focus();
                }}
              />
            </section>

            <section className="onboarding-section">
              <label className="onboarding-label" htmlFor="onboarding-custom-context">
                Context window <span className="muted">(optional)</span>
              </label>
              <input
                ref={customContextRef}
                id="onboarding-custom-context"
                className="text-input onboarding-custom-context"
                type="text"
                inputMode="numeric"
                value={customDraft.contextWindowText}
                onChange={(event) => patchCustom('contextWindowText', event.target.value)}
                placeholder="128000"
                autoComplete="off"
                disabled={busy}
                aria-invalid={customErrors.contextWindow ? 'true' : undefined}
                aria-describedby="onboarding-custom-context-hint"
              />
              <p id="onboarding-custom-context-hint" className="muted onboarding-hint">
                Defaults to <code>128000</code>.
              </p>
              {customErrors.contextWindow && (
                <p className="onboarding-field-error" role="alert">
                  {customErrors.contextWindow}
                </p>
              )}
            </section>

            {review && reviewRows.length > 0 && (
              <CustomModelReview review={review} rows={reviewRows}
                onChoose={(selected) => setReview({ ...review, selected })} />
            )}

            <div className="onboarding-actions">
              <span className="onboarding-actions-spacer" />
              <button type="submit" className="button button-primary onboarding-start" disabled={busy}>
                Continue to workspace
                <ArrowRight size={14} aria-hidden="true" />
              </button>
            </div>
          </div>
        </form>
        <Footer startupError={startupError} onOpenSettings={onOpenSettings} onCancel={onCancel} />
      </div>
    );
  }

  // --- Step 2: connect the chosen provider (key + searchable model picker) --
  if (step === 'connect' && providerForStep !== null) {
    const selected = providerForStep;
    const needsKey = keyInputNeeded(selected, changing);
    const keyStatus = keyStatusFor(selected, changing);
    const keyRequired = selected.key_required !== false;
    const modelResults = filterModels(selected, modelQuery);

    return (
      <div className="onboarding-view">
        <button
          type="button"
          className="button button-quiet onboarding-back"
          onClick={backFromConnect}
          disabled={busy}
        >
          <ArrowLeft size={14} aria-hidden="true" />
          Providers
        </button>

        <header className="onboarding-head onboarding-connect-head">
          <span className="onboarding-eyebrow">
            {reconfigure ? 'MODEL & PROVIDER 2/3' : CONNECT_STEP_EYEBROW}
          </span>
          <div className="onboarding-title-row">
            <ProviderMark providerId={selected.id} custom={selected.custom} small />
            <h2 id="onboarding-connect-heading" ref={headingRef} tabIndex={-1}>
              {connectHeading(selected)}
              {info.providers.some((entry) => entry.id !== selected.id && entry.label === selected.label) &&
                <> ({selected.id})</>}
            </h2>
          </div>
          <p className="onboarding-subtitle">{connectSubtitleFor(selected)}</p>
        </header>

        <form
          className="card onboarding-card"
          onSubmit={(event) => {
            event.preventDefault();
            continueFromConnect();
          }}
          noValidate
          aria-labelledby="onboarding-connect-heading"
        >
          <div className="card-body onboarding-card-body">
            <section className="onboarding-section">
              <div className="onboarding-field-head">
                {needsKey ? (
                  <label className="onboarding-label" htmlFor="onboarding-api-key">
                    API key{!keyRequired && <span className="muted"> (optional)</span>}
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
                        ? 'Paste a new key to replace the saved one.'
                        : keyRequired
                          ? 'Stored locally and sent to the provider for authentication.'
                          : selected.id === 'opencode'
                            ? 'Optional. Blank uses the free public gateway; a saved key stays local.'
                            : 'Optional. Blank uses a local placeholder key.'}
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

            <section className="onboarding-section onboarding-model-section">
              <div className="onboarding-model-head">
                <span className="onboarding-label" id="onboarding-model-label">
                  Model
                </span>
                <span className="onboarding-model-count" aria-live="polite">
                  {modelCountLabel(selected.models.length, modelResults.length)}
                </span>
              </div>
              <div className="onboarding-search-field onboarding-model-search-field">
                <Search size={15} aria-hidden="true" className="onboarding-search-icon" />
                <input
                  id="onboarding-model-search"
                  type="search"
                  className="text-input onboarding-model-search"
                  placeholder="Search models…"
                  aria-label="Search models"
                  value={modelQuery}
                  onChange={(event) => {
                    setModelQuery(event.target.value);
                    if (modelError !== null) setModelError(null);
                  }}
                  autoComplete="off"
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  disabled={busy}
                />
                {modelQuery.length > 0 && (
                  <button
                    type="button"
                    className="icon-button onboarding-search-clear"
                    onClick={() => setModelQuery('')}
                    aria-label="Clear model search"
                    title="Clear model search"
                    disabled={busy}
                  >
                    <X size={14} aria-hidden="true" />
                  </button>
                )}
              </div>
              {modelResults.length === 0 ? (
                <div className="onboarding-model-empty">
                  <p className="muted">
                    No models match &ldquo;{modelQuery.trim()}&rdquo;.
                  </p>
                  <button
                    type="button"
                    className="button"
                    onClick={() => setModelQuery('')}
                  >
                    Clear search
                  </button>
                </div>
              ) : (
                <div
                  className="onboarding-model-list"
                  role="listbox"
                  aria-label="Models"
                  id="onboarding-model-label"
                >
                  {modelResults.map((model) => (
                    <ModelOption
                      key={model.id}
                      model={model}
                      selected={model.id === modelId}
                      recommended={model.id === selected.recommended_model}
                      onSelect={() => {
                        setModelId(model.id);
                        if (modelError !== null) setModelError(null);
                      }}
                    />
                  ))}
                </div>
              )}
              {modelError !== null && (
                <p className="onboarding-field-error" role="alert">
                  {modelError}
                </p>
              )}
            </section>

            <div className="onboarding-actions">
              <span className="onboarding-actions-spacer" />
              <button
                type="submit"
                className="button button-primary onboarding-start"
                disabled={busy || selected.models.length === 0}
              >
                Continue to workspace
                <ArrowRight size={14} aria-hidden="true" />
              </button>
            </div>
          </div>
        </form>

        <Footer startupError={startupError} onOpenSettings={onOpenSettings} onCancel={onCancel} />
      </div>
    );
  }

  // --- Step 3: workspace + summary + Start ----------------------------------
  const workspaceProvider = customActive ? null : provider;
  if ((!customActive && workspaceProvider === null) || (customActive && customInput === null)) {
    return (
      <div className="onboarding-view">
        <div className="card onboarding-loading" role="status">
          <Spinner size={18} />
          <div className="onboarding-loading-title">Refreshing setup…</div>
        </div>
      </div>
    );
  }
  const summaryProvider = customActive ? customInput?.id ?? 'Custom provider'
    : info.providers.some((entry) => entry.id !== workspaceProvider!.id && entry.label === workspaceProvider!.label)
      ? `${workspaceProvider!.label} (${workspaceProvider!.id})`
      : workspaceProvider!.label;
  const firstReport = customInput?.modelSettings?.find((row) => row.id === customInput.modelIds[0]);
  const firstContext = firstReport?.contextWindow ?? customInput?.contextWindow ?? 128_000;
  const summaryModelMeta = customActive
    ? `${customInput?.modelIds[0] ?? ''} · ${firstContext.toLocaleString()} context · ${firstReport?.tools === false ? 'Chat only' : 'Custom'}`
    : (() => {
        const found = workspaceProvider!.models.find((model) => model.id === modelId);
        if (found === null || found === undefined) return modelId;
        const context = formatContextWindow(found.context_window);
        return `${found.label}${context ? ` · ${context} context` : ''}${found.reasoning ? ' · Reasoning' : ''}`;
      })();
  const summaryKey = customActive
    ? customInput?.apiKey
      ? 'Key ready to save'
      : 'No key needed'
    : keySummaryFor(workspaceProvider!, apiKey, changing);

  return (
    <div className="onboarding-view onboarding-workspace-view">
      <button
        type="button"
        className="button button-quiet onboarding-back"
        onClick={backFromWorkspace}
        disabled={busy}
      >
        <ArrowLeft size={14} aria-hidden="true" />
        {customActive ? 'Custom provider' : 'Key & model'}
      </button>

      <header className="onboarding-head onboarding-workspace-head">
        <span className="onboarding-eyebrow">
          {reconfigure ? 'MODEL & PROVIDER 3/3' : WORKSPACE_STEP_EYEBROW}
        </span>
        <h2 id="onboarding-workspace-heading" ref={headingRef} tabIndex={-1}>
          Choose your workspace
        </h2>
        <p className="onboarding-subtitle">Sessions and snapshots stay here.</p>
      </header>

      <div className="card onboarding-summary" aria-label="Setup summary">
        <div className="card-body onboarding-summary-body">
          <ProviderMark
            providerId={customActive ? 'custom' : workspaceProvider!.id}
            custom={customActive || workspaceProvider?.custom === true}
            small
          />
          <div className="onboarding-summary-copy">
            <div className="onboarding-summary-provider">
              {summaryProvider}
              {customActive && <span className="badge provider-badge">Custom</span>}
              {!customActive && workspaceProvider!.key_required === false && (
                <span className="badge provider-badge">
                  {workspaceProvider!.id === 'opencode' ? 'No key needed' : 'Key optional'}
                </span>
              )}
            </div>
            <div className="onboarding-summary-model" data-custom={customActive || undefined}>{summaryModelMeta}</div>
          </div>
          <span className="onboarding-summary-key muted">
            <KeyRound size={12} aria-hidden="true" />
            {summaryKey}
          </span>
        </div>
        {customActive && review && customInput?.modelSettings && (
          <CustomModelSummary source={review.source} rows={customInput.modelSettings} />
        )}
      </div>

      <form
        className="card onboarding-card"
        onSubmit={submit}
        noValidate
        aria-labelledby="onboarding-workspace-heading"
      >
        <div className="card-body onboarding-card-body">
          <section className="onboarding-section">
            <label className="onboarding-label" htmlFor="onboarding-workspace">
              Workspace folder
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
              Must already exist and be readable.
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
            <span className="onboarding-actions-spacer" />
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

      <Footer startupError={startupError} onOpenSettings={onOpenSettings} onCancel={onCancel} />
    </div>
  );
}
