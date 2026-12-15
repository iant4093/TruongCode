// Settings pages added for OpenCode parity (T9): Preferences, Appearance,
// Models, Projects, Providers and About. They sit inside the T8 vertical
// Settings layout and reuse the template's quiet card/row language. Every
// control is real: UI prefs persist in localStorage, model visibility filters
// the composer picker, Projects reads the live Home overview, Providers reads
// get_setup_info and opens the existing guided setup, About hosts the existing
// Updates card and external links.
import { useMemo, useState } from 'react';
import { ExternalLink, Folder, KeyRound, Plus, RefreshCw, Search, X } from 'lucide-react';
import type { HomeOverview, ModelDto, SetupInfo, SetupProvider } from '../contract';
import type { WorkbenchState } from '../lib/workbench';
import type { ShellPhase } from './Sidebar';
import { Badge, SectionTitle, SegmentedControl, Spinner } from './ui';
import { UpdateSettingsCard } from './UpdateSettingsCard';
import { versionLabel } from '../lib/update';
import type { UpdateState } from '../lib/update';
import { modeLabel, modelDisplayName } from '../lib/format';
import { modelDisplayLabel, providerLabel } from '../lib/view';
import { sameProjectPath } from '../lib/projects';
import { openExternalUrl } from '../lib/tauri';
import {
  CODE_FONT_OPTIONS,
  COLOR_SCHEME_NOTE,
  COLOR_SCHEME_OPTIONS,
  REDUCE_MOTION_OPTIONS,
  UI_FONT_OPTIONS,
  ZOOM_OPTIONS,
  modelVisibilityCounts,
  providerVisibilitySummary,
  reduceMotionDescription,
  type CodeFontId,
  type UiFontId,
  type UiPreferences,
  type ZoomPercent,
} from '../lib/preferences';
import { SOUND_TOGGLES } from '../lib/sounds';
import {
  filterSetupProviders,
  groupModelsByProvider,
  providerKeySourceLabel,
  providerModelCount,
  splitProvidersByConnection,
} from '../lib/settings';

const REPO_URL = 'https://github.com/iant4093/TruongCode';
const RELEASES_URL = 'https://github.com/iant4093/TruongCode/releases';
const README_URL = 'https://github.com/iant4093/TruongCode/blob/main/README.md';
const LICENSE_URL = 'https://github.com/iant4093/TruongCode/blob/main/LICENSE';

export function ToggleSwitch({
  checked,
  onChange,
  label,
  disabled = false,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  /** Accessible name for the switch. */
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      className={`toggle-switch${checked ? ' is-on' : ''}`}
      disabled={disabled}
      onClick={() => onChange(!checked)}
    >
      <span className="toggle-switch-thumb" aria-hidden="true" />
    </button>
  );
}

function Row({
  title,
  description,
  children,
  className = '',
}: {
  title: string;
  description: string;
  children: React.ReactNode;
  className?: string;
}) {
  return (
    <div className={`settings-pref-row${className ? ` ${className}` : ''}`}>
      <div className="settings-pref-copy">
        <div className="settings-pref-title">{title}</div>
        <p className="muted settings-pref-desc">{description}</p>
      </div>
      <div className="settings-pref-control">{children}</div>
    </div>
  );
}

function EndpointRetry({
  error,
  onRetry,
  label,
}: {
  error: string;
  onRetry: () => void;
  label: string;
}) {
  return (
    <div className="error-banner settings-error-row" role="alert">
      <span>
        {label}: {error}
      </span>
      <button type="button" className="button button-quiet settings-retry" onClick={onRetry}>
        <RefreshCw size={13} aria-hidden="true" />
        Retry
      </button>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Preferences
// ---------------------------------------------------------------------------

export function PreferencesPanel({
  phase,
  board,
  locked,
  preferences,
  onChangePreferences,
  onOpenWorkspace,
  onOpenSetup,
  canChangeSetup,
}: {
  phase: ShellPhase;
  board: WorkbenchState;
  locked: boolean;
  preferences: UiPreferences;
  onChangePreferences: (patch: Partial<UiPreferences>) => void;
  onOpenWorkspace: () => void;
  onOpenSetup: () => void;
  canChangeSetup: boolean;
}) {
  const activeModel = board.models.find((model) => model.id === board.modelId) ?? null;
  const provider = activeModel === null ? null : providerLabel(activeModel.provider);
  const modelLabel = board.modelId ? modelDisplayLabel(board.models, board.modelId) : null;
  const inFlight = locked;
  return (
    <section aria-labelledby="settings-preferences-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-preferences-title" className="settings-page-title">
            Preferences
          </h3>
          <p className="muted settings-page-sub">
            General behavior for the composer and permissions. Changes apply immediately and are
            saved on this device.
          </p>
        </div>
      </div>

      <div className="card settings-pref-card" role="group" aria-label="Composer and permission preferences">
        <Row
          title="Show agent"
          description="Show a compact Build / Plan dropdown in the composer toolbar. Off keeps the composer minimal — Plan mode still shows a quiet Plan pill."
        >
          <ToggleSwitch
            checked={preferences.showAgent}
            onChange={(next) => onChangePreferences({ showAgent: next })}
            label="Show agent"
          />
        </Row>
        <Row
          title="Spellcheck"
          description="Underline misspelled words while typing in the composer."
        >
          <ToggleSwitch
            checked={preferences.spellcheck}
            onChange={(next) => onChangePreferences({ spellcheck: next })}
            label="Spellcheck"
          />
        </Row>
        <Row
          title="Auto-accept permissions"
          description="Approve incoming permission requests automatically (allow once) without showing the dialog. Global Deny rules still apply. Off shows every prompt."
        >
          <ToggleSwitch
            checked={preferences.autoAcceptPermissions}
            onChange={(next) => onChangePreferences({ autoAcceptPermissions: next })}
            label="Auto-accept permissions"
          />
        </Row>
      </div>

      <SectionTitle>Workspace</SectionTitle>
      <div className="card">
        <div className="card-body stack-md">
          <div className="row-between settings-workspace-row">
            <div>
              <div className="settings-card-title">Current workspace</div>
              <p className="muted settings-card-description">
                Sessions, snapshots and agent files stay local to this folder. Provider, key and
                model management live under Providers.
              </p>
            </div>
            <div className="settings-workspace-actions">
              <button
                type="button"
                className="button"
                onClick={onOpenWorkspace}
                disabled={inFlight || phase === 'loading'}
                title={
                  inFlight
                    ? 'An update is installing — the app will relaunch when it finishes'
                    : phase === 'loading'
                      ? 'The runtime is still starting'
                      : 'Open another workspace'
                }
              >
                <Folder size={14} aria-hidden="true" />
                Open workspace
              </button>
              <button
                type="button"
                className="button"
                onClick={onOpenSetup}
                disabled={!canChangeSetup}
                title={
                  phase !== 'ready'
                    ? 'Finish first-run setup before changing the provider'
                    : board.busy
                      ? 'Cancel or finish the active turn before changing setup'
                      : inFlight
                        ? 'An update is installing — the app will relaunch when it finishes'
                        : 'Open guided setup to change provider, API key or default model'
                }
              >
                <KeyRound size={14} aria-hidden="true" />
                Change setup
              </button>
            </div>
          </div>
          <div
            className="workspace-path-box mono"
            title={board.workspacePath || 'No workspace selected'}
          >
            {board.workspacePath || 'No workspace selected'}
          </div>
          <div className="row row-wrap settings-meta">
            <Badge tone={phase === 'ready' ? 'ok' : phase === 'setup' ? 'warn' : 'muted'}>
              {phase === 'ready' ? 'Connected' : phase === 'setup' ? 'Get started' : 'Starting…'}
            </Badge>
            {phase === 'ready' && <Badge>{modeLabel(board.mode)} mode</Badge>}
            {provider !== null && <Badge>{provider}</Badge>}
            {modelLabel !== null && <Badge title={board.modelId}>{modelLabel}</Badge>}
            {phase === 'ready' && (
              <Badge>
                {board.sessions.length} {board.sessions.length === 1 ? 'session' : 'sessions'}
              </Badge>
            )}
          </div>
        </div>
      </div>
    </section>
  );
}

// ---------------------------------------------------------------------------
// Appearance
// ---------------------------------------------------------------------------

export function AppearancePanel({
  preferences,
  onChangePreferences,
}: {
  preferences: UiPreferences;
  onChangePreferences: (patch: Partial<UiPreferences>) => void;
}) {
  const zoomSegments = ZOOM_OPTIONS.map(([value, label]) => [String(value), label] as const);
  return (
    <section aria-labelledby="settings-appearance-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-appearance-title" className="settings-page-title">
            Appearance
          </h3>
          <p className="muted settings-page-sub">
            Theme, scale and motion. Everything applies immediately and is saved on this device.
          </p>
        </div>
      </div>

      <div className="card settings-pref-card" role="group" aria-label="Appearance">
        <Row
          title="Color scheme"
          description={COLOR_SCHEME_NOTE}
        >
          <SegmentedControl
            label="Color scheme"
            value={preferences.colorScheme}
            options={COLOR_SCHEME_OPTIONS}
            onChange={(next) => onChangePreferences({ colorScheme: next })}
          />
        </Row>
        <Row
          title="Theme"
          description="TruongCode — the bundled Codex-style surface. Dark and Light follow the color scheme above; other theme presets are not available in this build."
        >
          <span className="settings-static-value">TruongCode Dark / Light</span>
        </Row>
        <Row
          title="UI Font"
          description="Font stack used for the interface text. Options map to fonts installed on your system; missing fonts fall back naturally."
        >
          <select
            className="settings-select"
            aria-label="UI Font"
            value={preferences.uiFont}
            onChange={(event) => onChangePreferences({ uiFont: event.target.value as UiFontId })}
          >
            {UI_FONT_OPTIONS.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </Row>
        <Row
          title="Code Font"
          description="Font stack used for code blocks, inline code and monospace paths. Falls back naturally when a font is absent."
        >
          <select
            className="settings-select"
            aria-label="Code Font"
            value={preferences.codeFont}
            onChange={(event) => onChangePreferences({ codeFont: event.target.value as CodeFontId })}
          >
            {CODE_FONT_OPTIONS.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </Row>
        <Row
          title="Zoom"
          description="Make text and controls larger or smaller across the whole app. 100% is the default."
        >
          <SegmentedControl
            label="Zoom"
            value={String(preferences.zoom)}
            options={zoomSegments}
            onChange={(next) => onChangePreferences({ zoom: Number(next) as ZoomPercent })}
          />
        </Row>
        <Row
          title="Reduce motion"
          description={reduceMotionDescription(preferences.reduceMotion)}
        >
          <SegmentedControl
            label="Reduce motion"
            value={preferences.reduceMotion}
            options={REDUCE_MOTION_OPTIONS}
            onChange={(next) => onChangePreferences({ reduceMotion: next })}
          />
        </Row>
      </div>
      <p className="settings-footnote">
        Color scheme switches the shell, sidebar, panel, workbench, Home, Settings, menus, dialogs,
        toasts, onboarding, inline code and diffs between the bundled Dark and Light palettes;
        fenced code blocks keep the dark Shiki syntax surface in both schemes. System follows your
        OS appearance live. Font choices apply immediately via the interface and mono CSS
        variables. Zoom scales the app shell (sidebar, panel, composer and inline composer popups)
        from 90% to 120%; floating menus and dialogs stay at their normal size so they always fit
        the window. Reduce motion “On” disables animations and transitions everywhere; “Off”
        allows them even when your system prefers reduced motion.
      </p>
    </section>
  );
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

export function ModelsPanel({
  models,
  preferences,
  onToggleModel,
  onShowAllModels,
  onSetProviderVisibility,
  titleModel,
  titleModelReady,
  titleModelPending,
  titleModelError,
  titleBusy,
  locked,
  onSetTitleModel,
}: {
  models: readonly ModelDto[];
  preferences: UiPreferences;
  onToggleModel: (modelId: string) => void;
  onShowAllModels: () => void;
  onSetProviderVisibility: (providerId: string, visible: boolean) => void;
  /** Current global `title_model` (null = Automatic). */
  titleModel: string | null;
  /** False until the settings overview has loaded the saved `title_model`. */
  titleModelReady: boolean;
  /** True while `set_title_model` is in flight. */
  titleModelPending: boolean;
  titleModelError: string | null;
  /** True while a chat turn is running (title changes are refused then). */
  titleBusy: boolean;
  /** True while an app update is installing. */
  locked: boolean;
  onSetTitleModel: (model: string | null) => void;
}) {
  const [query, setQuery] = useState('');
  const hidden = preferences.hiddenModels;
  const counts = modelVisibilityCounts(models, hidden);
  const grouping = useMemo(() => groupModelsByProvider(models, query), [models, query]);
  const allGrouping = useMemo(() => groupModelsByProvider(models, ''), [models]);
  const filtering = query.trim().length > 0;
  const titleControlsDisabled = !titleModelReady || titleModelPending || titleBusy || locked;
  const titleMissingFromCatalog =
    titleModel !== null && !models.some((model) => model.id === titleModel);
  return (
    <section aria-labelledby="settings-models-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-models-title" className="settings-page-title">
            Models
          </h3>
          <p className="muted settings-page-sub">
            Choose which models appear in the composer model picker. Visibility is saved on this
            device; all models remain available to the runtime.
          </p>
        </div>
        <div className="settings-page-actions">
          {counts.hidden > 0 && (
            <button type="button" className="button button-quiet" onClick={onShowAllModels}>
              Show all models ({counts.hidden} hidden)
            </button>
          )}
        </div>
      </div>

      <div className="card settings-title-model-card">
        <div className="settings-title-model-row">
          <div className="settings-title-model-copy">
            <label htmlFor="settings-title-model" className="settings-card-title">
              Title generation model
            </label>
            <p className="muted settings-card-description">
              Model used for automatic session titles after the first reply.{' '}
              <strong>Automatic</strong> follows the explore model (or the chat model). The main
              chat model and subagents are never changed.
            </p>
          </div>
          <div className="settings-title-model-control">
            <select
              id="settings-title-model"
              className="text-input settings-title-model-select"
              aria-label="Title generation model"
              value={titleModel ?? ''}
              onChange={(event) =>
                onSetTitleModel(event.target.value === '' ? null : event.target.value)
              }
              disabled={titleControlsDisabled}
              aria-busy={titleModelPending || undefined}
            >
              <option value="">Automatic</option>
              {allGrouping.groups.map((group) => (
                <optgroup key={group.providerId} label={group.providerLabel}>
                  {group.models.map((model) => (
                    <option key={model.id} value={model.id}>
                      {modelDisplayName(model.id)}
                    </option>
                  ))}
                </optgroup>
              ))}
              {titleMissingFromCatalog && titleModel !== null && (
                <option value={titleModel}>{modelDisplayName(titleModel)} (not in catalog)</option>
              )}
            </select>
            {titleModelPending && <Spinner size={14} />}
          </div>
        </div>
        {titleModelError !== null && (
          <div className="error-banner settings-title-model-error" role="alert">
            {titleModelError}
          </div>
        )}
        {!titleModelReady ? (
          <p className="muted settings-title-model-hint">
            The saved title-generation setting isn’t available yet — retry after the global config
            loads.
          </p>
        ) : titleBusy ? (
          <p className="settings-title-model-hint is-warn" role="status">
            A turn is running — stop it or wait for it to finish before changing the
            title-generation model.
          </p>
        ) : locked ? (
          <p className="settings-title-model-hint is-warn" role="status">
            An update is installing — title generation is locked until it finishes.
          </p>
        ) : (
          <p className="muted settings-title-model-hint">
            If the chosen model’s provider isn’t connected, titles fall back to Automatic. A title
            failure always falls back to the first prompt, never to an error.
          </p>
        )}
      </div>

      <div className="settings-models-toolbar">
        <div className="settings-search-field">
          <Search size={15} aria-hidden="true" className="settings-search-icon" />
          <input
            type="search"
            className="text-input settings-search-input"
            placeholder="Search models…"
            aria-label="Search models"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            autoComplete="off"
            spellCheck={false}
          />
          {query.length > 0 && (
            <button
              type="button"
              className="icon-button settings-search-clear"
              onClick={() => setQuery('')}
              aria-label="Clear model search"
              title="Clear model search"
            >
              <X size={14} aria-hidden="true" />
            </button>
          )}
        </div>
        <span className="settings-models-count muted" aria-live="polite">
          {counts.visible} of {counts.total} models visible
          {filtering ? ` · ${grouping.matching} matching` : ''}
        </span>
      </div>

      {grouping.groups.length === 0 ? (
        <div className="card settings-models-empty">
          <div className="card-body stack-sm">
            <div className="settings-card-title">
              No models match &ldquo;{query.trim()}&rdquo;
            </div>
            <p className="muted settings-card-description">
              Try a model name, raw id or provider (for example Claude, gpt, Gemini, OpenRouter).
            </p>
            <div>
              <button type="button" className="button" onClick={() => setQuery('')}>
                Clear search
              </button>
            </div>
          </div>
        </div>
      ) : (
        <div className="settings-model-groups">
          {grouping.groups.map((group) => {
            const providerModels = models.filter((model) => model.provider === group.providerId);
            const summary = providerVisibilitySummary(providerModels, hidden);
            const bulkVisible = !summary.allVisible;
            const bulkLabel = summary.allVisible
              ? `Hide all ${group.providerLabel} models`
              : `Show all ${group.providerLabel} models`;
            return (
            <section
              key={group.providerId}
              className="card settings-model-group"
              aria-labelledby={`settings-models-${group.providerId}`}
            >
              <div className="settings-model-group-head">
                <div className="settings-model-group-heading">
                  <h4
                    id={`settings-models-${group.providerId}`}
                    className="settings-model-group-title"
                  >
                    {group.providerLabel}
                  </h4>
                  <span className="settings-model-group-count muted">
                    {summary.visible}/{summary.total} visible
                    {filtering ? ` · ${group.models.length} matching` : ''}
                  </span>
                </div>
                <div className="settings-model-group-actions">
                  <span className="settings-model-group-toggle-label muted" aria-hidden="true">
                    {summary.allVisible ? 'All shown' : 'Show all'}
                  </span>
                  <ToggleSwitch
                    checked={summary.allVisible}
                    onChange={() => onSetProviderVisibility(group.providerId, bulkVisible)}
                    label={bulkLabel}
                  />
                </div>
              </div>
              <div className="settings-model-list">
                {group.models.map((model) => {
                  const visible = !hidden.includes(model.id);
                  const label = modelDisplayLabel(models, model.id);
                  return (
                    <div
                      key={model.id}
                      className={`settings-model-row${visible ? '' : ' is-hidden'}`}
                      data-model={model.id}
                    >
                      <div className="settings-model-copy">
                        <div className="settings-model-name">{label}</div>
                        <div className="muted settings-model-id mono">{model.id}</div>
                      </div>
                      <ToggleSwitch
                        checked={visible}
                        onChange={() => onToggleModel(model.id)}
                        label={`Show ${label} in the model picker`}
                      />
                    </div>
                  );
                })}
              </div>
            </section>
            );
          })}
        </div>
      )}

      <p className="settings-footnote">
        Hidden models are removed from the composer model dropdown (and therefore from{' '}
        <code>/model</code> and the palette’s “Open model menu”). The currently active model stays
        visible as the selected label if you hide it. Provider switches show or hide every model of
        that provider — even while a model search is active — and the per-provider count always
        covers the whole provider. Changing the title-generation model never changes the chat
        model.
      </p>
    </section>
  );
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

export function ProjectsPanel({
  overview,
  loading,
  error,
  currentWorkspacePath,
  adding,
  addError,
  disabled,
  onOpenProject,
  onAddProject,
  onRetry,
}: {
  overview: HomeOverview | null;
  loading: boolean;
  error: string | null;
  currentWorkspacePath: string;
  adding: boolean;
  addError: string | null;
  disabled: boolean;
  onOpenProject: (path: string) => void;
  onAddProject: () => void;
  onRetry: () => void;
}) {
  const [query, setQuery] = useState('');
  const projects = overview?.projects ?? [];
  const current =
    currentWorkspacePath.trim().length > 0 ? currentWorkspacePath : (overview?.workspace_path ?? '');
  const needle = query.trim().toLowerCase();
  const filtered = needle.length === 0
    ? projects
    : projects.filter((project) => `${project.name} ${project.path}`.toLowerCase().includes(needle));
  const initialLoading = loading && overview === null;
  return (
    <section aria-labelledby="settings-projects-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-projects-title" className="settings-page-title">
            Projects
          </h3>
          <p className="muted settings-page-sub">
            Workspaces discovered from your session history, plus the folder currently open.
            Selecting a project opens it in the workbench.
          </p>
        </div>
        <div className="settings-page-actions">
          <button
            type="button"
            className="button button-primary"
            onClick={onAddProject}
            disabled={adding || disabled}
            title="Choose a folder to open as a project"
          >
            {adding ? <Spinner size={14} /> : <Plus size={14} aria-hidden="true" />}
            {adding ? 'Opening…' : 'Add project'}
          </button>
        </div>
      </div>

      <div className="settings-search-field settings-projects-search">
        <Search size={15} aria-hidden="true" className="settings-search-icon" />
        <input
          type="search"
          className="text-input settings-search-input"
          placeholder="Search projects…"
          aria-label="Search projects"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          autoComplete="off"
          spellCheck={false}
        />
        {query.length > 0 && (
          <button
            type="button"
            className="icon-button settings-search-clear"
            onClick={() => setQuery('')}
            aria-label="Clear project search"
            title="Clear project search"
          >
            <X size={14} aria-hidden="true" />
          </button>
        )}
      </div>

      {addError !== null && (
        <div className="error-banner settings-error-row" role="alert">
          <span>Could not open the project: {addError}</span>
        </div>
      )}
      {error !== null && (
        <EndpointRetry error={error} onRetry={onRetry} label="Could not load projects" />
      )}

      {initialLoading ? (
        <div className="settings-loading" role="status">
          <Spinner size={15} />
          <span>Loading projects…</span>
        </div>
      ) : filtered.length === 0 ? (
        <div className="card settings-projects-empty">
          <div className="card-body stack-sm">
            <div className="settings-card-title">
              {projects.length === 0 ? 'No projects yet' : `No projects match “${query.trim()}”`}
            </div>
            <p className="muted settings-card-description">
              {projects.length === 0
                ? 'Add a project with the button above, or send a prompt in the workbench to create the first workspace entry.'
                : 'Try a project name or path, or clear the search.'}
            </p>
            {projects.length > 0 && (
              <div>
                <button type="button" className="button" onClick={() => setQuery('')}>
                  Clear search
                </button>
              </div>
            )}
          </div>
        </div>
      ) : (
        <div className="card settings-projects-card">
          <ul className="settings-project-list" aria-label="Projects">
            {filtered.map((project) => {
              const isCurrent = sameProjectPath(project.path, current);
              return (
                <li key={project.path}>
                  <button
                    type="button"
                    className={`settings-project-row${isCurrent ? ' is-current' : ''}`}
                    onClick={() => onOpenProject(project.path)}
                    disabled={disabled || adding}
                    title={`${project.path} · ${project.session_count} session${
                      project.session_count === 1 ? '' : 's'
                    }`}
                    aria-current={isCurrent ? 'true' : undefined}
                    data-project={project.name}
                  >
                    <span className="settings-project-icon" aria-hidden="true">
                      <Folder size={15} strokeWidth={1.7} />
                    </span>
                    <span className="settings-project-copy">
                      <span className="settings-project-name-line">
                        <span className="settings-project-name">{project.name}</span>
                        {isCurrent && <span className="settings-project-current">Current</span>}
                      </span>
                      <span className="settings-project-path mono">{project.path}</span>
                    </span>
                    <span className="settings-project-meta muted">
                      {project.session_count} session{project.session_count === 1 ? '' : 's'}
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      )}
      <p className="settings-footnote">
        Projects come from the same live overview as Home. There is no remove or rename action in
        this build — project metadata follows your session history and open folder.
      </p>
    </section>
  );
}

// ---------------------------------------------------------------------------
// Providers
// ---------------------------------------------------------------------------

function ProviderMark({ provider }: { provider: SetupProvider }) {
  const letter = (provider.label.trim()[0] ?? provider.id[0] ?? '?').toUpperCase();
  return (
    <span className="settings-provider-mark" aria-hidden="true">
      {provider.custom ? <KeyRound size={15} /> : letter}
    </span>
  );
}

export function ProvidersPanel({
  phase,
  info,
  loading,
  error,
  onRetry,
  onOpenSetup,
  canChangeSetup,
}: {
  phase: ShellPhase;
  info: SetupInfo | null;
  loading: boolean;
  error: string | null;
  onRetry: () => void;
  onOpenSetup: () => void;
  canChangeSetup: boolean;
}) {
  const [query, setQuery] = useState('');
  const providers = info?.providers ?? [];
  const filtered = filterSetupProviders(providers, query);
  const sections = splitProvidersByConnection(filtered);
  const allSections = splitProvidersByConnection(providers);
  const filtering = query.trim().length > 0;
  return (
    <section aria-labelledby="settings-providers-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-providers-title" className="settings-page-title">
            Providers
          </h3>
          <p className="muted settings-page-sub">
            Connect and manage API-key model providers. Connecting opens the existing guided
            setup; <strong>Cancel setup</strong> returns here.
          </p>
        </div>
        <div className="settings-page-actions">
          <button
            type="button"
            className="button button-primary"
            onClick={onOpenSetup}
            disabled={!canChangeSetup}
            title={
              phase !== 'ready'
                ? 'Finish setup before changing providers'
                : 'Open guided setup to connect or change a provider, API key or default model'
            }
          >
            <KeyRound size={14} aria-hidden="true" />
            Change setup
          </button>
        </div>
      </div>

      {phase !== 'ready' ? (
        <div className="card settings-unavailable">
          <div className="card-body stack-sm">
            <div className="settings-card-title">Providers are available once the runtime is ready</div>
            <p className="muted settings-card-description">
              Finish guided setup to load provider configuration, or open Settings &amp; updates
              while the runtime starts.
            </p>
          </div>
        </div>
      ) : loading && info === null ? (
        <div className="settings-loading" role="status">
          <Spinner size={15} />
          <span>Loading providers…</span>
        </div>
      ) : error !== null && info === null ? (
        <EndpointRetry error={error} onRetry={onRetry} label="Could not load providers" />
      ) : info === null ? (
        <EndpointRetry error="Providers are not available yet." onRetry={onRetry} label="Could not load providers" />
      ) : (
        <>
          <div className="settings-models-toolbar">
            <div className="settings-search-field">
              <Search size={15} aria-hidden="true" className="settings-search-icon" />
              <input
                type="search"
                className="text-input settings-search-input"
                placeholder="Search providers…"
                aria-label="Search providers"
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                autoComplete="off"
                spellCheck={false}
              />
              {query.length > 0 && (
                <button
                  type="button"
                  className="icon-button settings-search-clear"
                  onClick={() => setQuery('')}
                  aria-label="Clear provider search"
                  title="Clear provider search"
                >
                  <X size={14} aria-hidden="true" />
                </button>
              )}
            </div>
            <span className="settings-models-count muted" aria-live="polite">
              {allSections.connected.length} connected · {allSections.available.length} available
            </span>
          </div>
          {error !== null && (
            <EndpointRetry error={error} onRetry={onRetry} label="Could not refresh providers" />
          )}
          {filtering && filtered.length === 0 ? (
            <div className="card settings-projects-empty">
              <div className="card-body stack-sm">
                <div className="settings-card-title">
                  No providers match &ldquo;{query.trim()}&rdquo;
                </div>
                <p className="muted settings-card-description">
                  Try a provider name or protocol (Anthropic, OpenRouter, Gemini, Groq, custom…), or
                  clear the search.
                </p>
                <div>
                  <button type="button" className="button" onClick={() => setQuery('')}>
                    Clear search
                  </button>
                </div>
              </div>
            </div>
          ) : (
            <>
              <h4 className="settings-section-heading">
                Connected providers <span className="muted">({sections.connected.length})</span>
              </h4>
              {sections.connected.length === 0 ? (
                <p className="muted settings-inline-empty">
                  No providers connected yet. Connect one below or add a custom OpenAI-compatible
                  endpoint from guided setup.
                </p>
              ) : (
                <div className="card settings-provider-card" role="list" aria-label="Connected providers">
                  {sections.connected.map((provider) => (
                    <div key={provider.id} className="settings-provider-row" role="listitem" data-provider={provider.id}>
                      <ProviderMark provider={provider} />
                      <div className="settings-provider-copy">
                        <div className="settings-provider-name-line">
                          <span className="settings-provider-name">{provider.label}</span>
                          {provider.custom && <Badge>Custom</Badge>}
                          {!provider.key_required && (
                            <Badge>
                              {provider.id === 'opencode' ? 'Free models' : 'Key optional'}
                            </Badge>
                          )}
                          <Badge tone="ok">Connected</Badge>
                        </div>
                        <div className="muted settings-provider-desc">
                          {providerKeySourceLabel(provider)} · {providerModelCount(provider)}
                          {provider.key_required ? '' : ' · local endpoints may omit the key'}
                        </div>
                      </div>
                      <button
                        type="button"
                        className="button"
                        onClick={onOpenSetup}
                        disabled={!canChangeSetup}
                        title={`Manage ${provider.label} in guided setup (rotate key / change model)`}
                      >
                        Manage
                      </button>
                    </div>
                  ))}
                </div>
              )}

              <h4 className="settings-section-heading">
                Available providers <span className="muted">({sections.available.length})</span>
              </h4>
              {sections.available.length === 0 ? (
                <p className="muted settings-inline-empty">
                  {allSections.available.length === 0
                    ? 'Every catalog provider is connected.'
                    : 'No available providers match this search.'}
                </p>
              ) : (
                <div className="card settings-provider-card" role="list" aria-label="Available providers">
                  {sections.available.map((provider) => (
                    <div key={provider.id} className="settings-provider-row" role="listitem" data-provider={provider.id}>
                      <ProviderMark provider={provider} />
                      <div className="settings-provider-copy">
                        <div className="settings-provider-name-line">
                          <span className="settings-provider-name">{provider.label}</span>
                          {provider.custom && <Badge>Custom</Badge>}
                        </div>
                        <div className="muted settings-provider-desc">
                          {provider.description} · {providerModelCount(provider)}
                        </div>
                        {!provider.key_required && (
                          <div className="muted settings-provider-desc">
                            {providerKeySourceLabel(provider)}
                          </div>
                        )}
                      </div>
                      <button
                        type="button"
                        className="button"
                        onClick={onOpenSetup}
                        disabled={!canChangeSetup}
                        title={`Connect ${provider.label} in guided setup`}
                      >
                        <Plus size={13} aria-hidden="true" />
                        Connect
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </>
          )}
          <p className="settings-footnote">
            API-key providers only — OAuth and subscription sign-in (Claude Agent, GitHub Copilot)
            are not available in this build. Custom OpenAI-compatible endpoints are added from
            guided setup and then appear here. Keys are never shown on this page, only whether a
            key is present.
          </p>
        </>
      )}
    </section>
  );
}

// ---------------------------------------------------------------------------
// Notifications (T10)
// ---------------------------------------------------------------------------

const NOTIFICATION_ROWS: ReadonlyArray<{
  key: 'notifyAgent' | 'notifyPermissions' | 'notifyErrors';
  label: string;
  description: string;
}> = [
  {
    key: 'notifyAgent',
    label: 'Agent',
    description: 'Show a system notification when the agent is complete or needs attention.',
  },
  {
    key: 'notifyPermissions',
    label: 'Permissions',
    description: 'Show a system notification when a permission is required.',
  },
  {
    key: 'notifyErrors',
    label: 'Errors',
    description: 'Show a system notification when an error occurs.',
  },
];

export function NotificationsPanel({
  preferences,
  onChangePreferences,
  permission,
  onRequestPermission,
}: {
  preferences: UiPreferences;
  onChangePreferences: (patch: Partial<UiPreferences>) => void;
  permission: 'unknown' | 'granted' | 'denied' | 'unsupported';
  onRequestPermission: () => void;
}) {
  return (
    <section aria-labelledby="settings-notifications-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-notifications-title" className="settings-page-title">
            Notifications
          </h3>
          <p className="muted settings-page-sub">
            Choose when to receive desktop notifications and hear sounds. Desktop notifications
            only fire while TruongCode is unfocused or hidden — never for a turn you are watching.
          </p>
        </div>
      </div>

      <h4 className="settings-section-heading settings-group-first">Desktop notifications</h4>
      <div className="card settings-pref-card" role="group" aria-label="Desktop notifications">
        {NOTIFICATION_ROWS.map((row) => (
          <Row key={row.key} title={row.label} description={row.description}>
            <ToggleSwitch
              checked={preferences[row.key]}
              onChange={(next) => onChangePreferences({ [row.key]: next })}
              label={`Desktop notification: ${row.label}`}
            />
          </Row>
        ))}
      </div>

      {permission === 'denied' ? (
        <div className="settings-notify-status is-warn" role="status">
          <div className="settings-notify-status-copy">
            <strong>Desktop notifications are blocked.</strong> Allow notifications for TruongCode
            in your system notification settings, then retry. Until then, no OS notifications are
            sent; in-app sounds and the permission dialog keep working.
          </div>
          <button type="button" className="button" onClick={onRequestPermission}>
            Retry permission
          </button>
        </div>
      ) : permission === 'unsupported' ? (
        <div className="settings-notify-status is-warn" role="status">
          <div className="settings-notify-status-copy">
            <strong>Desktop notifications aren&apos;t available in this environment.</strong> The
            operating system or browser did not provide a notification API; the toggles are saved
            and will apply where notifications are supported. In-app sounds still work.
          </div>
        </div>
      ) : permission === 'granted' ? (
        <div className="settings-notify-status is-ok" role="status">
          <div className="settings-notify-status-copy">
            <strong>OS permission granted.</strong> Notifications appear when the app is unfocused
            or hidden. They include only the app name, event type and a short sanitized session
            title or tool label — never prompts, arguments or credentials.
          </div>
        </div>
      ) : (
        <div className="settings-notify-status" role="status">
          <div className="settings-notify-status-copy">
            <strong>OS permission is requested when you enable a desktop notification.</strong>{' '}
            Desktop notifications only fire while TruongCode is unfocused or hidden, and only for
            the event types enabled above. They include only the app name, event type and a short
            sanitized session title or tool label — never prompts, arguments or credentials.
          </div>
        </div>
      )}

      <h4 className="settings-section-heading">Sound effects</h4>
      <div className="card settings-pref-card" role="group" aria-label="Sound effects">
        {SOUND_TOGGLES.map((row) => (
          <Row key={row.kind} title={row.label} description={row.description}>
            <ToggleSwitch
              checked={preferences[row.key]}
              onChange={(next) => onChangePreferences({ [row.key]: next })}
              label={`Sound effect: ${row.label}`}
            />
          </Row>
        ))}
      </div>
      <p className="settings-footnote">
        Sounds are short, quiet chimes synthesized in-app with the Web Audio API (no sound packs
        or files). Notification and sound toggles persist on this device. Questions notifications
        are not shown — there is no questions surface in this build.
      </p>
    </section>
  );
}

// ---------------------------------------------------------------------------
// About
// ---------------------------------------------------------------------------

export function AboutPanel({
  appVersion,
  update,
  busy,
  locked,
  onCheckUpdates,
  onRequestInstall,
  onCancelInstall,
  onConfirmInstall,
}: {
  appVersion: string | null;
  update: UpdateState;
  busy: boolean;
  locked: boolean;
  onCheckUpdates: () => void;
  onRequestInstall: () => void;
  onCancelInstall: () => void;
  onConfirmInstall: () => void;
}) {
  const version = versionLabel(appVersion);
  const links = [
    { label: 'GitHub repository', url: REPO_URL },
    { label: 'Releases', url: RELEASES_URL },
    { label: 'README', url: README_URL },
    { label: 'License (MIT)', url: LICENSE_URL },
  ];
  return (
    <section aria-labelledby="settings-about-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-about-title" className="settings-page-title">
            About
          </h3>
          <p className="muted settings-page-sub">
            Version, links and updates for TruongCode.
          </p>
        </div>
      </div>

      <div className="card settings-about-card">
        <div className="card-body stack-md">
          <div className="settings-about-brand">
            <img src="/app-icon.png" width={38} height={38} alt="" className="settings-about-icon" />
            <div>
              <div className="settings-about-name">TruongCode</div>
              <div className="muted settings-about-tagline">
                Local-first AI coding workbench — native Rust runtime, OpenCode-style desktop shell.
              </div>
            </div>
            <Badge tone={version ? 'ok' : 'muted'}>{version ? version : 'Version unavailable'}</Badge>
          </div>
          <div className="settings-about-links" role="group" aria-label="TruongCode links">
            {links.map((link) => (
              <button
                key={link.label}
                type="button"
                className="button button-quiet settings-about-link"
                onClick={() => void openExternalUrl(link.url)}
                title={link.url}
              >
                {link.label}
                <ExternalLink size={12} aria-hidden="true" />
              </button>
            ))}
          </div>
          <p className="muted settings-about-note">
            External links open in your browser. Only the TruongCode GitHub repository pages are
            allowlisted by the desktop shell. Releases are signed and verified by the in-app
            updater.
          </p>
        </div>
      </div>

      <SectionTitle>Updates</SectionTitle>
      <UpdateSettingsCard
        appVersion={appVersion}
        update={update}
        busy={busy}
        onCheck={onCheckUpdates}
        onRequestInstall={onRequestInstall}
        onCancelInstall={onCancelInstall}
        onConfirmInstall={onConfirmInstall}
      />
      {locked && (
        <p className="muted settings-footnote">
          An update is installing — navigation and setup changes are locked until the app relaunches.
        </p>
      )}
    </section>
  );
}
