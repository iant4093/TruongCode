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
import type { FormEvent, FormHTMLAttributes, SyntheticEvent } from 'react';
import { GatewayModels, GatewayRoute } from './GatewayModels';
import { environmentOnly, missingEnvironment } from '../lib/setupValidation';
import {
  CustomModelReview, CustomModelSummary, GatewayReplacementReview, SavedGatewayModels,
} from './CustomModelReview';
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
  type GatewayReplacement,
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
  customSetupSummary,
  connectHeading,
  filterModels,
  formatContextWindow,
  freeSetupModel,
  initialModelFor,
  initialProviderId,
  connectSubtitleFor,
  keyDetectedLabel,
  keyInputNeeded,
  keyStatusFor,
  keySummaryFor,
  modelCountLabel,
  modelOptionLabel,
  providerBrowser,
  providerById,
  resolveSetupDestination,
  gatewayDestination,
  gatewayReplacement,
  missingGatewayModels,
  reservedGateway,
  sameSetupRoute,
  setupRouteRevision,
  setupProviderMatch,
  setupWorkspaceKey,
  slugifyProviderId,
  type CompleteSetupRequest,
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
import { compactInput, inputHint, modelLimits } from '../lib/modelLimits';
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
  optionId,
  active,
  duplicate,
}: {
  choice: ProviderChoice;
  onChoose: () => void;
  optionId: string;
  active: boolean;
  duplicate: boolean;
}) {
  const { provider, recommended, keyDetected, modelMatch } = choice;
  const detected = keyDetectedLabel(provider);
  const title = duplicate ? `${provider.label} (${provider.id})` : provider.label;
  const model = modelMatch?.model;
  const hint = model && (model.id === model.label ? model.id : `${model.label} (${model.id})`);
  return (
    <button
      type="button"
      id={optionId}
      role="option"
      aria-selected={active}
      tabIndex={-1}
      className={`provider-row${recommended ? ' is-recommended' : ''}`}
      onClick={onChoose}
      aria-label={`${title}${recommended ? ' — recommended' : ''}${
        keyDetected ? ' — key detected' : ''
      }. ${providerBlurb(provider, 'description')}.${hint ? ' Matches ' + hint + '.' : ''} Continue`}
      data-provider={provider.id}
    >
      <ProviderMark providerId={provider.id} custom={provider.custom} />
      <span className="provider-row-copy">
        <span className="provider-row-name-line">
          <span className="provider-row-name">{title}</span>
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
        {hint && <span className="provider-row-match" title={hint}>Matches <bdi>{hint}</bdi></span>}
        <span className={`provider-row-hint${keyDetected ? ' is-ready' : ''}`}>
          {keyDetected ? (
            <>
              <Check size={12} aria-hidden="true" />
              Key ready
            </>
          ) : (
            <>
              <KeyRound size={12} aria-hidden="true" />
              {providerAccessHint(provider)} · {provider.models.length} model
              {provider.models.length === 1 ? '' : 's'}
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
  optionId,
  active,
  selected,
  recommended,
  onSelect,
}: {
  model: SetupModel;
  optionId: string;
  active: boolean;
  selected: boolean;
  recommended: boolean;
  onSelect: () => void;
}) {
  const context = formatContextWindow(model.context_window);
  const limits = modelLimits(model);
  const media = mediaLabel(model.input_media);
  return (
    <button
      type="button"
      role="option"
      id={optionId}
      tabIndex={-1}
      title={model.id === model.label ? model.id : model.label + ' (' + model.id + ')'}
      aria-description={limits && inputHint(limits.input)}
      aria-selected={selected}
      className={`onboarding-model-option${selected ? ' is-selected' : ''}${active ? ' is-active' : ''}`}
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
        {freeSetupModel(model) && (
          <span className="badge onboarding-free-badge" data-free="true">
            Free
          </span>
        )}
        {model.reasoning && <span className="badge onboarding-reasoning-badge">Reasoning</span>}
        {context.length > 0 && <span className="badge onboarding-context-badge">{context} context</span>}
        {limits && <span className="badge onboarding-context-badge" title={inputHint(limits.input)}>
          {compactInput(limits.input)}
        </span>}
      </span>
    </button>
  );
}

// Enter accepts an IME candidate before the user is ready to submit. Some
// WebViews send a submit event without a matching composing keydown.
function useSetupFormComposition(step: OnboardingStep): FormHTMLAttributes<HTMLFormElement> {
  const composing = useRef<EventTarget | null>(null);
  useLayoutEffect(() => { composing.current = null; }, [step]);
  function end(event: SyntheticEvent<HTMLFormElement>) {
    if (composing.current === event.target) composing.current = null;
  }
  return {
    onCompositionStartCapture: (event) => { composing.current = event.target; },
    onCompositionEndCapture: end,
    onBlurCapture: end,
    onKeyDownCapture: (event) => {
      if (event.key !== 'Enter' ||
          (event.target !== composing.current && !event.nativeEvent.isComposing && event.keyCode !== 229)) return;
      event.preventDefault();
      event.stopPropagation();
    },
    onSubmitCapture: (event) => {
      const source = composing.current;
      if (source instanceof Node && event.currentTarget.contains(source)) {
        event.preventDefault();
        event.stopPropagation();
      }
    },
  };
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
  const formComposition = useSetupFormComposition(step);
  const [providerId, setProviderId] = useState<string | null>(null);
  const [modelId, setModelId] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [changing, setChanging] = useState(false);
  const [showKey, setShowKey] = useState(false);
  const [workspace, setWorkspace] = useState('');
  const [busy, setBusy] = useState(false);
  const [browsing, setBrowsing] = useState(false);

  const [providerQuery, setProviderQuery] = useState('');
  const [providerCursor, setProviderCursor] = useState<SetupProvider | null>(null);
  const [showAllProviders, setShowAllProviders] = useState(false);
  const [modelQuery, setModelQuery] = useState('');

  const [customDraft, setCustomDraft] = useState<CustomProviderDraft>(EMPTY_CUSTOM_PROVIDER_DRAFT);
  const [customErrors, setCustomErrors] = useState<CustomProviderErrors>({});
  const [customInput, setCustomInput] = useState<CustomProviderInput | null>(null);
  const [customActive, setCustomActive] = useState(false);
  const [customKeyCleared, setCustomKeyCleared] = useState(false);
  const [discoveryFormat, setDiscoveryFormat] = useState<DiscoveryRequest['format']>('openai');
  const [review, setReview] = useState<GatewayReview | null>(null);
  const [replacement, setReplacement] = useState<{ change: GatewayReplacement; approved: boolean } | null>(null);
  const returnToModels = useRef(false);
  // A typed replacement request is valid only for this immutable form and
  // setup snapshot. Back navigation or any edit requires another review.
  useLayoutEffect(() => setReplacement(null), [customInput, info, step, workspace]);

  const [keyError, setKeyError] = useState<string | null>(null);
  const [modelError, setModelError] = useState<string | null>(null);
  const [workspaceError, setWorkspaceError] = useState<string | null>(null);
  const [submitError, setSubmitError] = useState<string | null>(null);

  const headingRef = useRef<HTMLHeadingElement>(null);
  const keyInputRef = useRef<HTMLInputElement>(null);
  const workspaceInputRef = useRef<HTMLInputElement>(null);
  const customIdRef = useRef<HTMLInputElement>(null);
  const customUrlRef = useRef<HTMLInputElement>(null);
  const customPathRef = useRef<HTMLInputElement>(null);
  const customModelsRef = useRef<HTMLTextAreaElement>(null);
  const customContextRef = useRef<HTMLInputElement>(null);
  const providerSearchRef = useRef<HTMLInputElement>(null);
  const providerReturn = useRef<'custom' | Parameters<HTMLInputElement['setSelectionRange']> | null>(null);
  const customButtonRef = useRef<HTMLButtonElement>(null);
  const composingProvider = useRef(false);
  const modelSearchRef = useRef<HTMLInputElement>(null);
  const composingModel = useRef(false);
  const owner = useRef<symbol | null>(null);
  const submitting = useRef<symbol | null>(null);

  // Initial load: fetch setup info, prefill the workspace and preselect the
  // backend-preferred provider. Retry bumps `attempt` and re-runs this effect.
  useLayoutEffect(() => {
    // Retire credentials and staged settings before the next lookup, even
    // when the native request is delayed or the same project reopens.
    const ticket = Symbol();
    owner.current = ticket;
    composingModel.current = false;
    composingProvider.current = false;
    providerReturn.current = null;
    setProviderCursor(null);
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
        setModelQuery(selected ? setupProviderMatch(selected, destination?.search)?.modelMatch?.query ?? '' : '');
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
  const reserved = !!info && reservedGateway(info, customDraft.id);
  const gatewayId = slugifyProviderId(customDraft.id);
  const existingCustom = info?.providers.find((entry) => entry.custom && entry.id.toLowerCase() === gatewayId);
  const hasProviders = info !== null && info.providers.length > 0;
  const providerForStep = customActive ? null : provider;

  function revealOption(input: HTMLInputElement | null) {
    const active = input?.getAttribute('aria-activedescendant');
    if (input && input === document.activeElement && active) {
      document.getElementById(active)?.scrollIntoView?.({ block: 'nearest' });
    }
  }

  useLayoutEffect(() => revealOption(modelSearchRef.current), [modelId, modelQuery]);

  useLayoutEffect(() => {
    const input = providerSearchRef.current;
    if (!input || step !== 'provider' || loading) return;
    const target = providerReturn.current;
    providerReturn.current = null;
    if (target === 'custom') {
      customButtonRef.current?.focus();
    } else {
      input.focus();
      if (target) input.setSelectionRange(...target);
    }
  }, [step, loading]);

  useLayoutEffect(() => revealOption(providerSearchRef.current), [providerCursor, providerQuery, step]);

  // Move focus to the step heading after navigating so keyboard and
  // screen-reader users land at the top of the new step.
  useEffect(() => {
    if (step === 'custom' && returnToModels.current && !loadError) {
      returnToModels.current = false;
      customModelsRef.current?.focus();
    } else if (step !== 'provider' || loadError) headingRef.current?.focus();
  }, [step, loadError]);

  function requireSetupReview() {
    setInfo(null);
    setApiKey('');
    setCustomInput(null);
    setCustomDraft(EMPTY_CUSTOM_PROVIDER_DRAFT);
    setReview(null);
    setShowKey(false);
    setBusy(false);
    setLoadError('Could not verify the selected provider and model. Review the provider again before saving.');
  }

  // A failed save may itself have changed the catalog or key source. Do not
  // silently rebind a staged key to the revision returned by a refresh.
  async function refreshInfo(request: CompleteSetupRequest) {
    if (!info || !provider) return;
    const ticket = owner.current;
    try {
      const next = await getSetupInfo();
      if (owner.current !== ticket) return;
      if ((!destination || setupWorkspaceKey(info) === destination.workspace) &&
          sameSetupRoute(info, next, request)) {
        setInfo(next);
        return;
      }
    } catch {
      if (owner.current !== ticket || !destination) return;
    }
    requireSetupReview();
  }

  function clearTransientErrors() {
    setKeyError(null);
    setModelError(null);
    setWorkspaceError(null);
    setSubmitError(null);
  }

  function chooseProvider(choice: ProviderChoice) {
    const next = choice.provider;
    const input = providerSearchRef.current;
    if (busy || !input || input.value !== providerQuery || !info?.providers.includes(next) ||
        info.providers.filter((provider) => provider.id === next.id).length !== 1) return;
    providerReturn.current = [input.selectionStart, input.selectionEnd, input.selectionDirection ?? 'none'];
    setProviderCursor(next);
    setProviderId(next.id);
    setModelId(initialModelFor(next, info?.configured_model ?? null));
    setModelQuery(choice.modelMatch?.query ?? '');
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
    providerReturn.current = 'custom';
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

  function continueFromConnect(choice: SetupModel | undefined) {
    if (busy || provider === null || missingEnvironment(provider) || step !== 'connect' || composingModel.current ||
        modelSearchRef.current?.value !== modelQuery) return;
    if (!choice || !filterModels(provider, modelQuery).includes(choice) ||
        provider.models.filter((model) => model.id === choice.id).length !== 1) {
      setModelError('Choose a visible model to continue.');
      modelSearchRef.current?.focus();
      return;
    }
    const keyRequired = provider.key_required !== false;
    const needsKey = keyInputNeeded(provider, changing);
    const nextKeyError = validateApiKey(apiKey, needsKey, provider.label, keyRequired);
    setModelId(choice.id);
    setKeyError(nextKeyError);
    setModelError(null);
    setSubmitError(null);
    if (nextKeyError !== null) {
      keyInputRef.current?.focus();
      return;
    }
    setStep('workspace');
  }

  function continueFromCustom() {
    if (busy || info === null || reserved) return;
    const bundledIds = info.providers.filter((entry) => !entry.custom).map((entry) => entry.id);
    const result = validateCustomProvider(customDraft, bundledIds);
    setCustomErrors(result.errors);
    setSubmitError(null);
    if (result.input === null) {
      if (result.errors.id) customIdRef.current?.focus();
      else if (result.errors.baseUrl) customUrlRef.current?.focus();
      else if (result.errors.api) customPathRef.current?.focus();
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
    if (busy || browsing) return;
    setSubmitError(null);
    setWorkspaceError(null);
    if (customActive) setCustomInput(null);
    setStep(customActive ? 'custom' : 'connect');
  }

  function editCustomRoute(api?: CustomProviderInput['api']) {
    if (busy) return;
    if (customDraft.apiKey) {
      setCustomKeyCleared(true);
      setShowKey(false);
    }
    setReview(null);
    setCustomInput(null);
    setCustomDraft((draft) => ({ ...draft, apiKey: '', api }));
    setCustomErrors((errors) => ({ ...errors, api: undefined }));
    setSubmitError(null);
  }

  function patchCustom(field: Exclude<keyof CustomProviderDraft, 'api'>, value: string) {
    // Do not silently forward a previously typed key to an edited endpoint.
    const blocked = field === 'id' && info && reservedGateway(info, value);
    const clearKey = blocked || (field === 'id' && gatewayId !== slugifyProviderId(value)) ||
      (field === 'baseUrl' && customDraft.baseUrl.trim() !== value.trim());
    if (clearKey) {
      setShowKey(false);
      if (customDraft.apiKey) setCustomKeyCleared(true);
    } else if (field === 'apiKey') {
      setCustomKeyCleared(false);
    }
    setCustomInput(null);
    setReview((current) => blocked ? null : editGatewayReview(current, field, value));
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

  function includeSavedModels(ids: string[]) {
    if (busy || browsing) return;
    if (step === 'workspace') {
      returnToModels.current = true;
      backFromWorkspace();
    } else {
      customModelsRef.current?.focus();
    }
    patchCustom('modelIdsText', ids.join('\n'));
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    // A second native submit can arrive before React commits disabled
    // controls. A late response must not unlock a newer setup owner.
    const ticket = owner.current;
    if (!ticket || submitting.current === ticket) return;
    submitting.current = ticket;
    try {
      await saveSetup();
    } finally {
      if (submitting.current === ticket) submitting.current = null;
    }
  }

  async function saveSetup() {
    if (busy || browsing || !info || step !== 'workspace' || !owner.current || (customActive && reserved)) return;
    if (replacement && (!replacement.approved || replacement.change.provider !== customInput?.id)) return;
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
      request = buildCustomSetupRequest(replacement
        ? { ...customInput, confirmReplace: replacement.change.review }
        : customInput, workspace);
    } else {
      if (provider === null || missingEnvironment(provider)) return;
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
    const routeRevision = setupRouteRevision(info, request);
    if (routeRevision !== undefined || customActive || request.apiKey || (provider && environmentOnly(provider))) {
      const fresh = await getSetupInfo().catch(() => null);
      if (owner.current !== ticket) return;
      if (!fresh) {
        setSubmitError('Setup failed. Could not verify the provider. Check the provider details and try again.');
        setBusy(false);
        return;
      }
      if (routeRevision === null || !sameSetupRoute(info, fresh, request)) {
        requireSetupReview();
        return;
      }
    }
    try {
      const snapshot = await completeSetup({ ...request, routeRevision });
      if (owner.current === ticket) onReady(snapshot);
    } catch (reason) {
      if (owner.current !== ticket) return;
      if (request.customProvider && reason && typeof reason === 'object' && !(reason instanceof Error)) {
        const change = gatewayReplacement(reason, existingCustom);
        if (!change) {
          requireSetupReview();
          return;
        }
        setReplacement({ change, approved: false });
        setBusy(false);
        return;
      }
      setReplacement(null);
      const message = describeError(reason);
      setSubmitError(request.apiKey && message.includes(request.apiKey)
        ? 'Setup failed. Check the provider details and try again.'
        : message);
      if (!customActive) await refreshInfo(request);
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
    const groups = [{
      title: searching ? 'Providers' : POPULAR_HEADING,
      id: searching ? 'onboarding-search-results' : 'onboarding-popular-title',
      choices: browser.popular,
    }];
    if (showAllProviders && browser.others.length) {
      groups.push({ title: 'More providers', id: 'onboarding-more-title', choices: browser.others });
    }
    const visible = groups.flatMap((group) => group.choices);
    const cursor = visible.find((choice) => choice.provider === providerCursor);
    // Enter can accept a single match or an exact ID. Do not silently
    // choose between providers with the same friendly name.
    const active = cursor ?? browser.exact ?? (searching && visible.length === 1 ? visible[0] : undefined);
    const optionId = (index: number) => 'onboarding-provider-option-' + index;
    const labels = new Map<string, number>();
    for (const item of info.providers) {
      const label = item.label.normalize();
      labels.set(label, (labels.get(label) ?? 0) + 1);
    }
    const updateProviderQuery = (value: string) => {
      setProviderQuery(value);
      setProviderCursor(null);
      setShowAllProviders(false);
    };
    const clearProviders = () => {
      updateProviderQuery('');
      providerSearchRef.current?.focus();
    };
    return (
      <div className="onboarding-view onboarding-provider-view">
        <header className="onboarding-head">
          <span className="onboarding-eyebrow">
            {reconfigure ? 'MODEL & PROVIDER 1/3' : PROVIDER_STEP_EYEBROW}
          </span>
          <h2>{reconfigure ? 'Update your provider' : 'Welcome to TruongCode'}</h2>
          <p className="onboarding-subtitle">
            {fromProject
              ? <>Opened from <bdi className="mono" title={fromProject}>{fromProject}</bdi>. Saving sets your default provider and model across projects.</>
              : reconfigure ? 'Update a key or choose your global default model.' : 'Choose a provider.'}
          </p>
        </header>

        <div className="onboarding-provider-toolbar">
          <div className="onboarding-search-field">
            <Search size={15} aria-hidden="true" className="onboarding-search-icon" />
            <input
              ref={providerSearchRef}
              id="onboarding-provider-search"
              type="search"
              role="combobox"
              aria-expanded={visible.length > 0}
              aria-autocomplete="list"
              aria-controls={visible.length ? 'onboarding-provider-results' : undefined}
              aria-activedescendant={active && optionId(visible.indexOf(active))}
              aria-description="Use Up and Down to highlight a provider. Enter opens that provider."
              className="text-input onboarding-provider-search"
              placeholder="Search providers or models…"
              aria-label="Search providers"
              value={providerQuery}
              onChange={(event) => updateProviderQuery(event.target.value)}
              onCompositionStart={() => { composingProvider.current = true; }}
              onCompositionEnd={() => { composingProvider.current = false; }}
              onBlur={() => { composingProvider.current = false; }}
              onFocus={(event) => revealOption(event.currentTarget)}
              onKeyDown={(event) => {
                if (busy || composingProvider.current || event.nativeEvent.isComposing || event.keyCode === 229 ||
                    event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
                    event.currentTarget.value !== providerQuery) return;
                if (event.key === 'Escape' && providerQuery) {
                  event.preventDefault();
                  event.stopPropagation();
                  clearProviders();
                } else if (visible.length && (event.key === 'ArrowUp' || event.key === 'ArrowDown')) {
                  event.preventDefault();
                  event.stopPropagation();
                  const index = cursor ? visible.indexOf(cursor) : -1;
                  const next = event.key === 'ArrowDown'
                    ? (index + 1) % visible.length
                    : (Math.max(0, index) + visible.length - 1) % visible.length;
                  setProviderCursor(visible[next].provider);
                } else if (event.key === 'Enter') {
                  event.preventDefault();
                  event.stopPropagation();
                  if (active && !event.repeat) chooseProvider(active);
                }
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
                onClick={clearProviders}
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

        {searching && !visible.length ? (
          <div className="card onboarding-provider-empty" role="status">
            <div className="card-body stack-sm">
              <div className="onboarding-provider-empty-title">No providers match this search.</div>
              <p className="muted">Try a provider name, model or custom endpoint.</p>
              <div><button type="button" className="button" onClick={clearProviders}>Clear search</button></div>
            </div>
          </div>
        ) : (
          <div id="onboarding-provider-results" className="onboarding-provider-results" role="listbox" aria-label="Providers">
            {groups.filter((group) => group.choices.length > 0).map(({ title, id, choices }) => (
              <section key={id} className="onboarding-provider-section" role="group" aria-labelledby={id}>
                <div className="onboarding-section-label" id={id}>
                  {title} {searching && <span className="muted">({visible.length})</span>}
                </div>
                <div className="onboarding-provider-grid">
                  {choices.map((choice, index) => (
                    <ProviderRow
                      key={index + '-' + choice.provider.id}
                      choice={choice}
                      optionId={optionId(index + (choices === browser.others ? browser.popular.length : 0))}
                      active={choice === active}
                      duplicate={labels.get(choice.provider.label.normalize()) !== 1}
                      onChoose={() => chooseProvider(choice)}
                    />
                  ))}
                </div>
              </section>
            ))}
          </div>
        )}

        {!searching && browser.others.length > 0 && (
          <div className="onboarding-show-all-row">
            <button
              type="button"
              className="button onboarding-show-all"
              aria-expanded={showAllProviders}
              aria-controls="onboarding-provider-results"
              onClick={() => {
                setProviderCursor(null);
                setShowAllProviders((shown) => !shown);
              }}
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
          ref={customButtonRef}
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
    const saved = missingGatewayModels(existingCustom, validation.modelIds);
    // A pasted local ID and the same discovery result can now coexist. Show
    // conflicts immediately and recompute them when the provider ID changes.
    const modelError = customErrors.modelIds || saved?.aliases.length ? validation.errors.modelIds : undefined;
    const defaultContext = Number(customDraft.contextWindowText.trim() || '128000');
    const reviewRows = validation.errors.contextWindow ? [] : gatewayRows(review, validation.modelIds, defaultContext);
    const reviewContext = existingCustom && !customDraft.contextWindowText.trim() ? undefined : defaultContext;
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
          {...formComposition}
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
                aria-invalid={reserved || customErrors.id ? 'true' : undefined}
                aria-describedby="onboarding-custom-id-hint"
              />
              <p id="onboarding-custom-id-hint" className="muted onboarding-hint">
                Built-in IDs are reserved.
                {normalizedId && normalizedId !== customDraft.id.trim() && (
                  <> Saved as <code>{normalizedId}</code>.</>
                )}{' '}
                {reserved ? (
                  <strong role="alert">This provider only uses the environment. Choose a different ID.</strong>
                ) : 'Use a new ID for a different gateway.'}
                {!reserved && existingCustom && (
                  <> <strong>This updates your existing custom provider `{normalizedId}`.</strong></>
                )}
              </p>
              {customErrors.id && (
                <p className="onboarding-field-error" role="alert">
                  {customErrors.id}
                </p>
              )}
            </section>

            {!reserved && <>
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
              <GatewayRoute draft={customDraft} disabled={busy} existing={!!existingCustom}
                error={customErrors.api && validation.errors.api}
                pathRef={customPathRef} onEdit={editCustomRoute} />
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
                  placeholder={existingCustom ? 'Optional replacement key' : 'Leave blank for local servers'}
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
                {existingCustom
                  ? 'Leave blank to keep the key setting for an unchanged route.'
                  : 'Leave blank for local servers. Setup uses a placeholder when no key is required.'}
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
                aria-invalid={modelError ? 'true' : undefined}
                aria-describedby={modelError ? 'onboarding-custom-models-hint onboarding-models-error' : 'onboarding-custom-models-hint'}
              />
              <p id="onboarding-custom-models-hint" className="muted onboarding-hint">
                One per line or comma-separated. The first becomes your global default model.
                {existingCustom && <> <strong>This replaces the saved model list. Include every model you want to keep.</strong></>}
              </p>
              {modelError && (
                <p className="onboarding-field-error" role="alert" id="onboarding-models-error">
                  {modelError}
                </p>
              )}
              {saved && <SavedGatewayModels saved={saved} onInclude={includeSavedModels} />}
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
                placeholder={existingCustom ? 'Saved or default context' : '128000'}
                autoComplete="off"
                disabled={busy}
                aria-invalid={customErrors.contextWindow ? 'true' : undefined}
                aria-describedby="onboarding-custom-context-hint"
              />
              <p id="onboarding-custom-context-hint" className="muted onboarding-hint">
                {existingCustom
                  ? <>Leave blank to keep matching model limits on the same route. New models default to <code>128000</code>.</>
                  : <>Defaults to <code>128000</code>.</>}
              </p>
              {customErrors.contextWindow && (
                <p className="onboarding-field-error" role="alert">
                  {customErrors.contextWindow}
                </p>
              )}
            </section>

            {review && reviewRows.length > 0 && (
              <CustomModelReview review={review} rows={reviewRows} context={reviewContext} existing={!!existingCustom}
                onChoose={(selected) => setReview({ ...review, selected })} />
            )}
            </>}

            <div className="onboarding-actions">
              <span className="onboarding-actions-spacer" />
              <button type="submit" className="button button-primary onboarding-start" disabled={busy || reserved}>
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
    const selectedIndex = modelResults.findIndex((model) => model.id === modelId);
    const activeIndex = Math.max(0, selectedIndex);
    const count = modelResults.length;
    // Filtering never changes the chosen model. Only the search field's
    // explicit Enter action may pick the first of several unselected rows.
    const visibleChoice = count === 1 ? modelResults[0] : modelResults[selectedIndex];
    const optionId = (index: number) => 'onboarding-model-option-' + index;
    const clearSearch = () => {
      setModelQuery('');
      setModelError(null);
      modelSearchRef.current?.focus();
    };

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
          <p className="onboarding-subtitle">
            {needsKey || missingEnvironment(selected)
              ? <>{connectSubtitleFor(selected)}{reconfigure && ' Saving sets your global default model.'}</>
              : reconfigure ? 'Choose your global default model. Projects can override it.' : 'Pick a model for this workspace.'}
          </p>
        </header>

        <form
          {...formComposition}
          className="card onboarding-card"
          onSubmit={(event) => {
            event.preventDefault();
            continueFromConnect(visibleChoice);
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

              {keyStatus.kind === 'environment-missing' && (
                <div className="error-banner onboarding-key-banner" role="status">
                  <CircleAlert size={14} aria-hidden="true" />
                  <span className="provider-environment">{keyStatus.message}</span>
                </div>
              )}
              {keyStatus.kind === 'environment' && (
                <>
                  <div className="ok-banner onboarding-key-banner" role="status">
                    <Check size={14} aria-hidden="true" />
                    <span className="provider-environment">{keyStatus.message}</span>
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
                  ref={modelSearchRef}
                  type="search"
                  role="combobox"
                  aria-expanded={count > 0}
                  aria-controls={count ? 'onboarding-model-results' : undefined}
                  aria-autocomplete="list"
                  aria-activedescendant={count ? optionId(activeIndex) : undefined}
                  aria-description="Use Up and Down to choose. Enter continues with the highlighted model."
                  className="text-input onboarding-model-search"
                  placeholder="Search models…"
                  aria-label="Search models"
                  value={modelQuery}
                  onChange={(event) => {
                    setModelQuery(event.target.value);
                    if (modelError !== null) setModelError(null);
                  }}
                  onCompositionStart={() => { composingModel.current = true; }}
                  onCompositionEnd={() => { composingModel.current = false; }}
                  onBlur={() => { composingModel.current = false; }}
                  onFocus={(event) => revealOption(event.currentTarget)}
                  onKeyDown={(event) => {
                    if (composingModel.current || event.nativeEvent.isComposing || event.keyCode === 229) return;
                    // A search input can submit its surrounding form even on a
                    // modified Enter or if there are no visible matches.
                    if (event.key === 'Enter') {
                      event.preventDefault();
                      event.stopPropagation();
                    }
                    if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey || busy ||
                        event.currentTarget.value !== modelQuery) return;
                    if (event.key === 'Escape' && modelQuery) {
                      event.preventDefault();
                      event.stopPropagation();
                      clearSearch();
                    } else if (count && (event.key === 'ArrowUp' || event.key === 'ArrowDown')) {
                      event.preventDefault();
                      event.stopPropagation();
                      const next = event.key === 'ArrowDown'
                        ? (selectedIndex + 1) % count
                        : (activeIndex + count - 1) % count;
                      setModelId(modelResults[next].id);
                      setModelError(null);
                    } else if (event.key === 'Enter' && count && !event.repeat) {
                      continueFromConnect(visibleChoice ?? modelResults[0]);
                    }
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
                    onClick={clearSearch}
                    aria-label="Clear model search"
                    title="Clear model search"
                    disabled={busy}
                  >
                    <X size={14} aria-hidden="true" />
                  </button>
                )}
              </div>
              {modelResults.length === 0 ? (
                <div className="onboarding-model-empty" role="status">
                  <p className="muted">
                    {selected.models.length ? 'No models match this search.' : 'No models available. Choose another provider.'}
                  </p>
                  {selected.models.length > 0 && (
                    <button type="button" className="button" onClick={clearSearch}>Clear search</button>
                  )}
                </div>
              ) : (
                <div
                  className="onboarding-model-list"
                  role="listbox"
                  aria-label="Models"
                  id="onboarding-model-results"
                >
                  {modelResults.map((model, index) => (
                    <ModelOption
                      key={index + '-' + model.id}
                      optionId={optionId(index)}
                      active={index === activeIndex}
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
                disabled={busy || !visibleChoice || missingEnvironment(selected)}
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
  const retained = replacement?.change.endpointChanged ? undefined : existingCustom;
  const summary = customActive && customInput ? customSetupSummary(customInput, retained) : null;
  const summaryModelMeta = summary?.model ?? (() => {
    const found = workspaceProvider!.models.find((model) => model.id === modelId);
    if (found === null || found === undefined) return modelId;
    const label = found.label.normalize();
    const duplicate = workspaceProvider!.models.some((model) => model !== found && model.label.normalize() === label);
    const name = duplicate ? `${found.label} (${found.id})` : found.label;
    return modelOptionLabel(found, name) + (found.reasoning ? ' · Reasoning' : '');
  })();
  const summaryKey = summary?.key ?? keySummaryFor(workspaceProvider!, apiKey, changing);

  return (
    <div className="onboarding-view onboarding-workspace-view">
      <button
        type="button"
        className="button button-quiet onboarding-back"
        onClick={backFromWorkspace}
        disabled={busy || browsing}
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
            <div className="onboarding-summary-model" title={summaryModelMeta} data-custom={customActive || undefined}>
              {summaryModelMeta}
            </div>
          </div>
          <span className="onboarding-summary-key muted">
            <KeyRound size={12} aria-hidden="true" />
            {summaryKey}
          </span>
        </div>
        {customActive && customInput?.api && (
          <div className="onboarding-hint gateway-route-summary">
            {customInput.api.protocol === 'responses' ? 'Responses' : 'Chat Completions'}
            <bdi className="gateway-destination mono" dir="ltr">{gatewayDestination(customInput)}</bdi>
          </div>
        )}
        {customActive && retained && !customInput?.api && (
          <div className="onboarding-hint gateway-route-summary">
            Keeps any saved route for this address. Matching models on that route keep settings you leave blank.
          </div>
        )}
        {customActive && review && customInput?.modelSettings && (
          <CustomModelSummary source={review.source} rows={customInput.modelSettings} existing={!!retained}
            context={customInput.contextWindow ?? (retained ? undefined : 128_000)} />
        )}
      </div>

      <form
        {...formComposition}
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
                aria-describedby="onboarding-workspace-hint onboarding-default-scope"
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

          {replacement && existingCustom && customInput && (
            <GatewayReplacementReview change={replacement.change} provider={existingCustom} ids={customInput.modelIds}
              approved={replacement.approved} disabled={busy || browsing} onInclude={includeSavedModels}
              onApprove={(approved) => setReplacement({ ...replacement, approved })} />
          )}
          {submitError !== null && (
            <div className="error-banner onboarding-submit-error" role="alert">
              <CircleAlert size={15} aria-hidden="true" />
              <span>{submitError}</span>
            </div>
          )}

          <p id="onboarding-default-scope" className="muted onboarding-hint">
            This model becomes your global default for new chats. Project settings can override it.
          </p>
          <div className="onboarding-actions">
            <span className="onboarding-actions-spacer" />
            <button
              type="submit"
              className="button button-primary onboarding-start"
              aria-describedby={replacement ? 'gateway-change-impact onboarding-default-scope' : 'onboarding-default-scope'}
              disabled={busy || browsing || (!!replacement && !replacement.approved)}
            >
              {busy ? (
                <Spinner size={14} />
              ) : (
                <Sparkles size={14} aria-hidden="true" />
              )}
              {busy ? START_BUSY_LABEL : replacement ? 'Replace and start' : START_LABEL}
              {!busy && <ArrowRight size={14} aria-hidden="true" />}
            </button>
          </div>
        </div>
      </form>

      <Footer startupError={startupError} onOpenSettings={onOpenSettings} onCancel={onCancel} />
    </div>
  );
}
