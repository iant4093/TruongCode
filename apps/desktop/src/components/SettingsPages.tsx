// Settings pages added for OpenCode parity (T9): Preferences, Appearance,
// Models, Projects, Providers and About. They sit inside the T8 vertical
// Settings layout and reuse the template's quiet card/row language. Every
// control is real: UI prefs persist in localStorage, model visibility filters
// the composer picker, Projects reads the live Home overview, Providers reads
// get_setup_info and opens the existing guided setup, About hosts the existing
// Updates card and external links.
import { KeptDrafts, type KeptDraftControls } from './KeptDrafts';
import { ProjectIcon } from './ProjectIcon';
import { ProviderProfiles } from './ProviderProfiles';
import { providerRowTab, PublicProviderModels } from './ProviderModels';
import { publicCatalogOrigin, type ProviderModelControl } from '../lib/providerModels';
import { FormatterStatusPanel } from './FormatterStatus';
import { memo, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { PROVIDER_SEARCH_LIMIT, providerBlurb, type ProviderAction } from '../lib/onboarding';
import { environmentOnly, missingEnvironment } from '../lib/setupValidation';
import type { ProjectNames } from '../lib/projectNames';
import { ChevronLeft, ChevronRight, ExternalLink, Folder, KeyRound, MoreHorizontal, Play, Plus, RefreshCw, RotateCcw, Search, X } from 'lucide-react';
import type {
  CustomAgentSetting,
  HomeOverview,
  ModelDto,
  SetupInfo,
  SetupProvider,
  WebsearchProviderId,
} from '../contract';
import { WebSearchSettings } from './WebSearchSettings';
import { TOOL_OPT_INS, hasOptInState, type GoogleDecisionControls, type LocalFeatureControls } from '../lib/localFeatures';
import type { LanguageServerControls } from '../lib/languageServers';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { pointFromElement } from '../lib/fieldEdit';
import type { WorkbenchState } from '../lib/workbench';
import type { ShellPhase } from './Sidebar';
import { Badge, SectionTitle, SegmentedControl, Spinner } from './ui';
import { UpdateSettingsCard } from './UpdateSettingsCard';
import { InstalledHighlights } from './InstalledHighlights';
import { useStartupCheckPreference } from '../lib/appVersionCheck';
import { useHighlightPreference } from '../lib/installedNotice';
import type { EditorPreference } from '../lib/editorPreference';
import { automaticEditor, editorLabel, EDITOR_NAMES, isExternalEditor, SYSTEM_EDITOR_ID } from '../lib/openIn';
import { versionLabel } from '../lib/update';
import type { UpdateState } from '../lib/update';
import { modelName } from '../lib/modelLabel';
import { agentModelBadge, agentModelIndex } from '../lib/agents';
import { modelCost } from '../lib/modelPicker';
import { modelDisplayLabel, providerLabel } from '../lib/view';
import { sameProjectPath } from '../lib/projects';
import { openExternalUrl } from '../lib/tauri';
import type { DisplayPrefs } from '../lib/settingsWindow';
import { activePreset, DETAIL_FIELDS, DETAIL_KEYS, DETAIL_PRESETS, placementLabel, validPlacement } from '../lib/timelineDetail';
import { isWindowsPlatform, trayAvailable } from '../lib/tray';
import {
  CODE_FONT_OPTIONS,
  COLOR_SCHEME_NOTE,
  FOLLOW_UP_BEHAVIOR_NOTE,
  FOLLOW_UP_BEHAVIOR_OPTIONS,
  INTERFACE_LAYOUT_OPTIONS,
  INTERFACE_LAYOUT_NOTE,
  TIMELINE_WIDTH_OPTIONS,
  questionSubmitKeyNote,
  questionSubmitKeyOptions,
  COLOR_SCHEME_OPTIONS,
  REDUCE_MOTION_OPTIONS,
  SCREEN_READER_OPTIONS,
  UI_FONT_OPTIONS,
  ZOOM_OPTIONS,
  providerVisibilitySummary,
  reduceMotionDescription,
  type CodeFontId,
  type FollowUpBehavior,
  type InterfaceLayout,
  type QuestionSubmitKey,
  type UiFontId,
  type UiPreferences,
  type ZoomPercent,
} from '../lib/preferences';
import { composerKeyHints } from '../lib/composerKeys';
import { detectMacPlatform, effectiveKeymap, isComposerAction } from '../lib/keymap';
import {
  SOUND_CHOICE_OPTIONS,
  SOUND_EVENT_ROWS,
  SOUND_INTERFACE_ROW,
  SOUND_PACKS,
  clampSoundVolume,
  normalizeSoundChoice,
  playUiSound,
  previewSoundForEvent,
  soundChoiceLabel,
  soundPackFor,
  soundVolumeLabel,
  type SoundPackId,
  type SoundEventKind,
} from '../lib/sounds';
import { currentResolvedScheme, currentThemePreset } from '../lib/themes';
import { ThemePresets } from './ThemePreview';
import type { EffectiveKeymap } from '../lib/keymap';
import { resolveTextRendering, textRenderingOptions } from '../lib/textRendering';
import {
  TERMINAL_FONT_SIZE_DEFAULT,
  TERMINAL_FONT_SIZE_MAX,
  TERMINAL_FONT_SIZE_MIN,
  TERMINAL_FONT_SIZE_NOTE,
  TERMINAL_FONT_SIZE_OPTIONS,
  TERMINAL_SHELL_NOTE,
  clampTerminalFontSize,
  defaultShellSummary,
  normalizeTerminalShell,
  stepTerminalFontSize,
  terminalFontSizeLabel,
  terminalShellFallbackNote,
  terminalShellOptionLabel,
} from '../lib/terminalSettings';
import {
  TERMINAL_APPEARANCE_RESET,
  TERMINAL_APPEARANCE_RESET_NOTE,
  TERMINAL_CURSOR_BLINK_NOTE,
  TERMINAL_CURSOR_STYLE_NOTE,
  TERMINAL_CURSOR_STYLE_OPTIONS,
  TERMINAL_FONT_FAMILY_NOTE,
  TERMINAL_FONT_FAMILY_OPTIONS,
  TERMINAL_LINE_HEIGHT_NOTE,
  TERMINAL_LINE_HEIGHT_OPTIONS,
  normalizeTerminalCursorBlink,
  normalizeTerminalCursorStyle,
  normalizeTerminalFontFamily,
  normalizeTerminalLineHeight,
  readTerminalSystemMono,
  terminalAppearanceIsDefault,
  terminalCursorStyleLabel,
  terminalFontFamilyLabel,
  terminalFontStack,
  terminalLineHeightLabel,
} from '../lib/terminalAppearance';
import {
  TERMINAL_PALETTE_OPTIONS,
  TERMINAL_PALETTE_NOTE,
  normalizeTerminalPalette,
  terminalPaletteSummary,
  terminalPaletteSwatches,
  terminalPaletteTheme,
} from '../lib/terminalPalette';
import { useTerminalShells } from '../lib/useTerminalShells';
import {
  setupProviderResults,
  groupModelsByProvider,
  type ModelGroup,
  type ModelGroupReview,
  type ModelPriceFilter,
  type projectModelOverrides,
  providerKeySourceLabel,
  type ProviderProfileControl,
  providerModelCount,
  splitProvidersByConnection,
  validateGeneralModel,
  validateSubagentModel,
} from '../lib/settings';

const REPO_URL = 'https://github.com/iant4093/TruongCode';
const RELEASES_URL = 'https://github.com/iant4093/TruongCode/releases';
const README_URL = 'https://github.com/iant4093/TruongCode/blob/main/README.md';
const LICENSE_URL = 'https://github.com/iant4093/TruongCode/blob/main/LICENSE';

export function ToggleSwitch({
  checked,
  onChange,
  label,
  descriptionId,
  disabled = false,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  /** Accessible name for the switch. */
  label: string;
  descriptionId?: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      aria-describedby={descriptionId}
      className={`toggle-switch${checked ? ' is-on' : ''}`}
      disabled={disabled}
      onClick={() => onChange(!checked)}
    >
      <span className="toggle-switch-thumb" aria-hidden="true" />
    </button>
  );
}

export function useSwitchFocusRestore(pending: boolean, locked: boolean) {
  const restore = useRef<HTMLButtonElement | null>(null);
  // Native disabled buttons can lose keyboard focus until the save settles.
  // Restore that one switch only if the user hasn't moved on in the meantime.
  useLayoutEffect(() => {
    const button = restore.current;
    if (!button) return;
    if (!pending) {
      restore.current = null;
      if (!locked && button.isConnected && !button.disabled &&
          document.activeElement === document.body && !document.querySelector('[aria-modal="true"]')) {
        button.focus({ preventScroll: true });
      }
      return;
    }
    const moved = () => { restore.current = null; };
    const events = ['focusin', 'keydown', 'pointerdown'];
    for (const event of events) document.addEventListener(event, moved, true);
    return () => {
      for (const event of events) document.removeEventListener(event, moved, true);
    };
  }, [pending, locked]);
  return (descriptionId: string) => {
    const active = document.activeElement;
    restore.current = active instanceof HTMLButtonElement &&
      active.getAttribute('aria-describedby') === descriptionId ? active : null;
  };
}

const LOCAL_FEATURE_ROWS = [
  ['anthropic_thinking_titles',
    'Replace thinking summaries with brief titles in direct Anthropic chats with adaptive thinking and a selected effort. Titles still apply on other eligible models when progress updates are on. This beta may be unavailable on your account.'],
  ['anthropic_thinking_updates',
    'Show progress notes instead of thinking summaries in direct Anthropic chats with adaptive thinking and a selected effort. This beta takes priority over titles on Claude Fable 5/5.1/5.2, Mythos 5.1/5.2, Opus 5.5/5.6 and Sonnet 5.5/5.6. Availability depends on your account.'],
  ['openai_responses_websocket',
    'Reuse a WebSocket for eligible requests to the OpenAI Responses API. Custom gateways use HTTP. Saving reloads the provider while chats are idle.'],
  ['openai_concise_responses',
    'Ask supported GPT models for shorter answers through the direct OpenAI Responses API. Reasoning effort stays the same. Custom gateways keep their defaults.'],
  ['mcp_app_views',
    'Let trusted MCP servers offer app previews on desktop. Open a preview to load it from the same server. Previews have no tools or network access.'],
] as const;

function LocalFeatureRows({ controls, locked }: { controls: LocalFeatureControls; locked: boolean }) {
  const { overview, pending, error, onSet } = controls;
  const remember = useSwitchFocusRestore(pending, locked);
  return (
    <>
      {LOCAL_FEATURE_ROWS.map(([key, note]) => {
        const { label, veto } = TOOL_OPT_INS[key];
        const available = hasOptInState(overview, key);
        const blocked = overview?.[key] === true && overview[veto] === true;
        const status = !available && key === 'anthropic_thinking_updates'
          ? ' This option is unavailable. Refresh Settings or update TruongCode.'
          : blocked ? ' Enabled globally but disabled in this project.' : ' Applies across projects unless a project opts out.';
        const descriptionId = key + '-note';
        return (
          <Row
            key={key}
            title={label}
            descriptionId={descriptionId}
            description={note + status}
          >
            <ToggleSwitch
              label={label}
              descriptionId={descriptionId}
              checked={overview?.[key] === true}
              disabled={locked || pending || !available}
              onChange={(enabled) => {
                remember(descriptionId);
                onSet(key, enabled);
              }}
            />
          </Row>
        );
      })}
      {error && <div className="error-banner settings-error-row" role="alert"><span>{error}</span></div>}
    </>
  );
}

function Row({
  title,
  description,
  descriptionId,
  children,
  className = '',
}: {
  title: string;
  description: string;
  descriptionId?: string;
  children: React.ReactNode;
  className?: string;
}) {
  return (
    <div className={`settings-pref-row${className ? ` ${className}` : ''}`}>
      <div className="settings-pref-copy">
        <div className="settings-pref-title">{title}</div>
        <p className="muted settings-pref-desc" id={descriptionId}
          role={descriptionId ? 'status' : undefined}>{description}</p>
      </div>
      <div className="settings-pref-control">{children}</div>
    </div>
  );
}

function LanguageServers({ controls, locked }: { controls: LanguageServerControls; locked: boolean }) {
  const { enabled, blocked, servers, pending, busy, onSet, error } = controls;
  const { label } = TOOL_OPT_INS.lsp_navigation;
  const [expanded, setExpanded] = useState(false);
  const disabled = locked || controls.disabled || controls.locked || busy;
  const remember = useSwitchFocusRestore(pending, disabled);
  const descriptionId = 'language-navigation-note';
  const availability = !blocked ? '' : servers.some((row) => !row.disabled)
    ? ' This project blocks navigation.' : ' No language servers are enabled for this project.';
  const policy = controls.locked ? ' Your global configuration controls this setting.'
    : busy ? ' Finish running chats to change this setting.' : '';
  return (
    <>
      <Row
        className="settings-language-switch"
        title={label}
        descriptionId={descriptionId}
        description={'Enable Outline, Go to definition and the agent’s lsp tool across projects. ' +
          'Local servers can start and read project files. Use only with trusted projects and servers. ' +
          'Reopen files after changing this setting.' + availability + policy}
      >
        <ToggleSwitch label={label} descriptionId={descriptionId} checked={enabled} disabled={disabled || pending}
          onChange={(next) => {
            remember(descriptionId);
            onSet(next);
          }} />
      </Row>
      {error && <div className="error-banner settings-error-row" role="alert"><span>{error}</span></div>}
      <details className="settings-language-servers" onToggle={(event) => setExpanded(event.currentTarget.open)}>
        <summary>Language servers for this project ({servers.length})</summary>
        {expanded && (
          <>
            <p className="muted">These file types come from your configuration. This list does not start servers or check installation.</p>
            {servers.length > 0 && (
              <ul>
                {servers.map(({ id, disabled, extensions }) => (
                  <li key={id}>
                    <bdi>{id}</bdi>
                    <span>{disabled ? 'Disabled' : 'Configured'}</span>
                    <span className="muted">{extensions.length
                      ? extensions.map((ext) => '.' + ext).join(', ') : 'No file types assigned'}</span>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}
      </details>
    </>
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

/**
 * T96 + T109 — Preferences → Terminal: curated shell choice (loaded from the
 * host, unavailable options disabled, stale preferences fall back to Default
 * for new tabs), a live 11–20 px terminal font-size control, and the T109
 * appearance group (curated installed-font stacks, line height, cursor style +
 * blink) with a live `Aa 0123` preview, plus the T114 Colors group (curated
 * terminal palette select with a live `Aa` + ANSI swatch preview) and a Reset
 * appearance button that resets the T109 fields + T114 palette. Every control
 * saves immediately through the shared preferences handler; the reset never
 * touches the shell or font size.
 */
function TerminalPreferencesCard({
  preferences,
  onChangePreferences,
}: {
  preferences: UiPreferences;
  onChangePreferences: (patch: Partial<UiPreferences>) => void;
}) {
  const { shells, loading, error, retry } = useTerminalShells();
  const shell = normalizeTerminalShell(preferences.terminalShell);
  const fontSize = clampTerminalFontSize(preferences.terminalFontSize);
  const fontFamily = normalizeTerminalFontFamily(preferences.terminalFontFamily);
  const lineHeight = normalizeTerminalLineHeight(preferences.terminalLineHeight);
  const cursorStyle = normalizeTerminalCursorStyle(preferences.terminalCursorStyle);
  const cursorBlink = normalizeTerminalCursorBlink(preferences.terminalCursorBlink);
  const palettePreference = normalizeTerminalPalette(preferences.terminalPalette);
  const resolvedScheme = currentResolvedScheme();
  const previewTheme = terminalPaletteTheme(
    palettePreference,
    resolvedScheme,
    currentThemePreset(),
  );
  const paletteSwatches = terminalPaletteSwatches(palettePreference, resolvedScheme);
  const paletteSummary = terminalPaletteSummary(palettePreference, resolvedScheme);
  // `system` follows the live app mono stack (`--font-mono`); curated families
  // use their fixed installed-font stack. Never user-controlled CSS.
  const fontStack = terminalFontStack(fontFamily, readTerminalSystemMono());
  const appearanceIsDefault = terminalAppearanceIsDefault(preferences);
  const loaded = shells !== null;
  const known = loaded && shells.some((row) => row.id === shell);
  const options = loaded
    ? known
      ? shells
      : [
          ...shells,
          {
            id: shell,
            label: shell,
            available: false,
            path: null,
          },
        ]
    : [];
  const fallbackNote = terminalShellFallbackNote(shell, shells);
  const summary = loaded && error === null ? defaultShellSummary(shells) : null;
  const selectDisabled = loading || error !== null || !loaded;
  const setShell = (value: string) =>
    onChangePreferences({ terminalShell: normalizeTerminalShell(value) });
  const setFont = (value: number) =>
    onChangePreferences({ terminalFontSize: clampTerminalFontSize(value) });
  const setFontFamily = (value: string) =>
    onChangePreferences({ terminalFontFamily: normalizeTerminalFontFamily(value) });
  const setLineHeight = (value: number) =>
    onChangePreferences({ terminalLineHeight: normalizeTerminalLineHeight(value) });
  const setCursorStyle = (value: string) =>
    onChangePreferences({ terminalCursorStyle: normalizeTerminalCursorStyle(value) });
  const setCursorBlink = (value: boolean) =>
    onChangePreferences({ terminalCursorBlink: normalizeTerminalCursorBlink(value) });
  const setPalette = (value: string) =>
    onChangePreferences({ terminalPalette: normalizeTerminalPalette(value) });
  const resetAppearance = () => onChangePreferences({ ...TERMINAL_APPEARANCE_RESET });

  return (
    <div
      className="card settings-pref-card"
      role="group"
      aria-label="Terminal preferences"
      data-testid="settings-terminal-card"
    >
      <Row title="Terminal shell" description={TERMINAL_SHELL_NOTE}>
        <div className="terminal-shell-control">
          {loading && (
            <span
              className="terminal-shell-loading"
              role="status"
              data-testid="terminal-shells-loading"
            >
              <Spinner size={12} />
              Loading shells…
            </span>
          )}
          <select
            className="settings-select terminal-shell-select"
            aria-label="Terminal shell"
            data-testid="terminal-shell-select"
            value={shell}
            disabled={selectDisabled}
            aria-busy={loading || undefined}
            onChange={(event) => setShell(event.target.value)}
          >
            {!loaded && (
              <option value={shell}>
                {loading ? 'Loading shells…' : 'Shell list unavailable'}
              </option>
            )}
            {options.map((row) => (
              <option key={row.id} value={row.id} disabled={!row.available}>
                {terminalShellOptionLabel(row)}
              </option>
            ))}
          </select>
        </div>
      </Row>
      <div className="settings-terminal-detail" data-testid="terminal-shell-detail">
        {error !== null && (
          <div
            className="error-banner settings-error-row"
            role="alert"
            data-testid="terminal-shells-error"
          >
            <span>{error}</span>
            <button
              type="button"
              className="button button-quiet settings-retry"
              data-testid="terminal-shells-retry"
              onClick={retry}
            >
              <RefreshCw size={13} aria-hidden="true" />
              Retry
            </button>
          </div>
        )}
        {error === null && summary !== null && (
          <p
            className="muted settings-terminal-detail-copy"
            data-testid="terminal-shell-default"
          >
            {summary}
          </p>
        )}
        {shell === 'wsl' && loaded && !error && !fallbackNote && isWindowsPlatform() && (
          <p className="muted settings-terminal-detail-copy">
            Opens your default WSL distribution in this folder. Requires an installed distribution and a local drive.
          </p>
        )}
        {error === null && fallbackNote !== null && (
          <p
            className="muted settings-terminal-detail-copy terminal-shell-fallback"
            data-testid="terminal-shell-fallback-note"
          >
            {fallbackNote}
          </p>
        )}
      </div>
      {detectMacPlatform() && (
        <Row title="Option as Meta"
          description="Send Option shortcuts to the shell as Meta. Turn this off to type accents and symbols with your keyboard layout.">
          <ToggleSwitch
            checked={preferences.terminalOptionMeta !== false}
            onChange={terminalOptionMeta => onChangePreferences({ terminalOptionMeta })}
            label="Option as Meta"
          />
        </Row>
      )}
      {isWindowsPlatform() && (
        <Row title="Paste with Ctrl+V"
          description="Use Ctrl+V to paste in the terminal. Leave this off to send Ctrl+V to the shell. You can still paste with Ctrl+Shift+V.">
          <ToggleSwitch
            checked={preferences.terminalCtrlVPaste === true}
            onChange={terminalCtrlVPaste => onChangePreferences({ terminalCtrlVPaste })}
            label="Paste with Ctrl+V"
          />
        </Row>
      )}
      {isWindowsPlatform() && (
        <Row title="Command marks" className="terminal-command-marks-row"
          descriptionId="terminal-command-marks-note"
          description="Jump between prompts in new tabs. PowerShell and Bash can also show status and duration. Leave off for shells that already send marks. Your profiles stay unchanged.">
          <div className="terminal-command-marks" role="group" aria-label="Command marks">
            {([
              ['terminalPwshMarks', 'PowerShell 7'],
              ['terminalPowerShellMarks', 'Windows PowerShell'],
              ['terminalCmdMarks', 'Command Prompt'],
              ['terminalGitBashMarks', 'Git Bash'],
              ['terminalWslMarks', 'WSL (Bash)'],
            ] as const).map(([key, label]) => (
              <label key={key}>
                <span>{label}</span>
                <ToggleSwitch
                  label={label + ' command marks'}
                  descriptionId="terminal-command-marks-note"
                  checked={preferences[key] === true}
                  onChange={enabled => onChangePreferences({ [key]: enabled })}
                />
              </label>
            ))}
          </div>
        </Row>
      )}
      <Row title="Terminal font size" description={TERMINAL_FONT_SIZE_NOTE}>
        <div
          className="terminal-font-control"
          role="group"
          aria-label="Terminal font size"
        >
          <button
            type="button"
            className="button terminal-font-step"
            aria-label="Decrease terminal font size"
            data-testid="terminal-font-decrease"
            disabled={fontSize <= TERMINAL_FONT_SIZE_MIN}
            onClick={() => setFont(stepTerminalFontSize(fontSize, -1))}
          >
            A−
          </button>
          <select
            className="settings-select terminal-font-select"
            aria-label="Terminal font size"
            data-testid="terminal-font-select"
            value={String(fontSize)}
            onChange={(event) => setFont(Number(event.target.value))}
          >
            {TERMINAL_FONT_SIZE_OPTIONS.map((option) => (
              <option key={option} value={option}>
                {option} px
              </option>
            ))}
          </select>
          <button
            type="button"
            className="button terminal-font-step"
            aria-label="Increase terminal font size"
            data-testid="terminal-font-increase"
            disabled={fontSize >= TERMINAL_FONT_SIZE_MAX}
            onClick={() => setFont(stepTerminalFontSize(fontSize, 1))}
          >
            A+
          </button>
        </div>
      </Row>
      <div
        className="terminal-appearance-group"
        role="group"
        aria-label="Terminal appearance"
        data-testid="terminal-appearance-group"
      >
        <div
          className="terminal-appearance-heading"
          data-testid="terminal-appearance-heading"
        >
          Appearance
        </div>
        <Row title="Font family" description={TERMINAL_FONT_FAMILY_NOTE}>
          <select
            className="settings-select terminal-appearance-select"
            aria-label="Terminal font family"
            data-testid="terminal-font-family-select"
            value={fontFamily}
            onChange={(event) => setFontFamily(event.target.value)}
          >
            {TERMINAL_FONT_FAMILY_OPTIONS.map(([id, label]) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
          </select>
        </Row>
        <Row title="Line height" description={TERMINAL_LINE_HEIGHT_NOTE}>
          <div
            className="terminal-lineheight-control"
            role="group"
            aria-label="Terminal line height"
          >
            <select
              className="settings-select terminal-lineheight-select"
              aria-label="Terminal line height"
              data-testid="terminal-line-height-select"
              value={lineHeight.toFixed(1)}
              onChange={(event) => setLineHeight(Number(event.target.value))}
            >
              {TERMINAL_LINE_HEIGHT_OPTIONS.map((option) => (
                <option key={option} value={option.toFixed(1)}>
                  {option.toFixed(1)}
                </option>
              ))}
            </select>
            <span
              className="terminal-appearance-value"
              data-testid="terminal-line-height-value"
              aria-hidden="true"
            >
              {terminalLineHeightLabel(lineHeight)}
            </span>
          </div>
        </Row>
        <Row title="Cursor style" description={TERMINAL_CURSOR_STYLE_NOTE}>
          <select
            className="settings-select terminal-appearance-select terminal-cursor-select"
            aria-label="Terminal cursor style"
            data-testid="terminal-cursor-style-select"
            value={cursorStyle}
            onChange={(event) => setCursorStyle(event.target.value)}
          >
            {TERMINAL_CURSOR_STYLE_OPTIONS.map(([id, label]) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
          </select>
        </Row>
        <Row title="Cursor blink" description={TERMINAL_CURSOR_BLINK_NOTE}>
          <div data-testid="terminal-cursor-blink-control">
            <ToggleSwitch
              checked={cursorBlink}
              onChange={setCursorBlink}
              label="Cursor blink"
            />
          </div>
        </Row>
      </div>
      <div
        className="terminal-appearance-group terminal-colors-group"
        role="group"
        aria-label="Terminal colors"
        data-testid="terminal-colors-group"
      >
        <div
          className="terminal-appearance-heading"
          data-testid="terminal-colors-heading"
        >
          Colors
        </div>
        <Row title="Color palette" description={TERMINAL_PALETTE_NOTE}>
          <select
            className="settings-select terminal-appearance-select terminal-palette-select"
            aria-label="Terminal color palette"
            data-testid="terminal-palette-select"
            value={palettePreference}
            onChange={(event) => setPalette(event.target.value)}
          >
            {TERMINAL_PALETTE_OPTIONS.map(([id, label]) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
          </select>
        </Row>
        <div
          className="terminal-palette-preview-row"
          data-testid="terminal-palette-preview-row"
        >
          <div
            className="terminal-palette-preview"
            data-testid="terminal-palette-preview"
            data-palette={palettePreference}
            aria-hidden="true"
            style={
              {
                '--palette-bg': previewTheme.background ?? '#0d0d0d',
                '--palette-fg': previewTheme.foreground ?? '#e8e8e8',
              } as CSSProperties
            }
          >
            <span className="terminal-palette-preview-aa">Aa</span>
            <span
              className="terminal-palette-preview-dots"
              data-testid="terminal-palette-swatches"
            >
              {paletteSwatches.map((color, index) => (
                <span
                  key={`${color}-${index}`}
                  className="terminal-palette-swatch"
                  data-testid="terminal-palette-swatch"
                  data-color={color}
                  style={{ background: color }}
                />
              ))}
            </span>
          </div>
          <span
            className="muted settings-terminal-preview-copy"
            data-testid="terminal-palette-summary"
            aria-live="polite"
          >
            {paletteSummary}
          </span>
        </div>
      </div>
      <div className="settings-terminal-preview-row" data-testid="terminal-appearance-preview-row">
        <span
          className="terminal-font-preview"
          data-testid="terminal-font-preview"
          aria-hidden="true"
          data-font-family={fontFamily}
          style={{
            fontSize: `${fontSize}px`,
            fontFamily: fontStack,
            lineHeight: String(lineHeight),
          }}
        >
          Aa 0123
        </span>
        <span
          className="muted settings-terminal-preview-copy"
          data-testid="terminal-appearance-summary"
        >
          Sample size · {terminalFontSizeLabel(fontSize)} ·{' '}
          {terminalFontFamilyLabel(fontFamily)} · line height{' '}
          {terminalLineHeightLabel(lineHeight)} · {terminalCursorStyleLabel(cursorStyle)} cursor
          {cursorBlink ? ' · blink on' : ' · blink off'}
        </span>
        <button
          type="button"
          className="button button-quiet terminal-font-reset"
          aria-label="Reset terminal font size"
          data-testid="terminal-font-reset"
          disabled={fontSize === TERMINAL_FONT_SIZE_DEFAULT}
          onClick={() => setFont(TERMINAL_FONT_SIZE_DEFAULT)}
        >
          Reset
        </button>
      </div>
      <div className="settings-terminal-appearance-foot" data-testid="terminal-appearance-foot">
        <span className="muted settings-terminal-appearance-note">
          {TERMINAL_APPEARANCE_RESET_NOTE}
        </span>
        <button
          type="button"
          className="button button-quiet terminal-appearance-reset"
          aria-label="Reset terminal appearance"
          data-testid="terminal-appearance-reset"
          disabled={appearanceIsDefault}
          onClick={resetAppearance}
        >
          <RotateCcw size={12} strokeWidth={2} aria-hidden="true" />
          Reset appearance
        </button>
      </div>
    </div>
  );
}

type DisplayPanelProps = {
  preferences: DisplayPrefs;
  onChangePreferences: (patch: Partial<DisplayPrefs>) => void;
};

export function LayoutOptions({
  preferences, onChangePreferences, sidebarShortcut, children, locked = false,
}: DisplayPanelProps & { sidebarShortcut?: string; children?: React.ReactNode; locked?: boolean }) {
  return (
    <div className="card settings-pref-card" role="group" aria-label="Interface layout">
      <Row title="Interface layout" description={INTERFACE_LAYOUT_NOTE}>
        <SegmentedControl
          label="Interface layout"
          value={preferences.interfaceLayout}
          options={INTERFACE_LAYOUT_OPTIONS}
          onChange={(next) =>
            onChangePreferences({ interfaceLayout: next as InterfaceLayout })
          }
        />
      </Row>
      {preferences.interfaceLayout === 'side' && (
        <Row
          title="Sidebar"
          description={
            sidebarShortcut ? `Toggle with ${sidebarShortcut}.` : 'Toggle the sidebar.'
          }
        >
          <ToggleSwitch
            checked={preferences.sidebarVisible}
            onChange={(next) => onChangePreferences({ sidebarVisible: next })}
            label="Show sidebar"
          />
        </Row>
      )}
      {preferences.interfaceLayout === 'inbox' && (
        <Row
          title="Sidebar"
          description="Inbox always keeps the sidebar open. Top tabs are hidden while Inbox is active; your open tabs are kept for switching back."
        >
          <span data-testid="inbox-layout-note">
            <Badge tone="muted">Always on</Badge>
          </span>
        </Row>
      )}
      <Row title="Needs attention" descriptionId="inbox-attention-note"
        description={preferences.interfaceLayout === 'inbox'
          ? 'Show only approvals and questions here. Unread chats keep their dots in other groups.'
          : 'Choose Inbox to limit this group to approvals and questions.'}>
        <ToggleSwitch
          label="Only approvals and questions in Needs attention"
          descriptionId="inbox-attention-note"
          checked={preferences.inboxNeedsAttentionOnly}
          disabled={locked || preferences.interfaceLayout !== 'inbox'}
          onChange={(inboxNeedsAttentionOnly) => onChangePreferences({ inboxNeedsAttentionOnly })}
        />
      </Row>
      {children}
      <Row title="Remember panels per chat"
        description="Restore Files or Review when returning to a chat. Leave off to share the side panel.">
        <ToggleSwitch
          label="Remember panels per chat"
          checked={preferences.rememberChatPanels}
          onChange={(rememberChatPanels) => onChangePreferences({ rememberChatPanels })}
        />
      </Row>
    </div>
  );
}

function ExternalEditorRow({ choice, locked }: { choice: EditorPreference; locked: boolean }) {
  const { editors, selected, onChange } = choice;
  const installed = editors.filter(({ id, available }) => available && isExternalEditor(id));
  const fallback = automaticEditor(editors);
  const automatic = fallback === SYSTEM_EDITOR_ID ? 'the system default app' : editorLabel(editors, fallback);
  const missing = selected && !installed.some(({ id }) => id === selected) ? selected : null;
  return (
    <Row title="Default external editor" className="settings-external-editor"
      descriptionId="external-editor-note" description={missing
        ? `${EDITOR_NAMES[missing]} is unavailable here. “Open in editor” uses ${automatic} for now.`
        : `For Files and Quick Open on this device. Automatic uses ${automatic}.`}>
      <select className="settings-select" aria-label="Default external editor"
        aria-describedby="external-editor-note" value={selected ?? 'auto'}
        disabled={locked || (!selected && !installed.length)}
        onChange={(event) => onChange(event.currentTarget.value)}>
        <option value="auto">Automatic</option>
        {missing && <option value={missing} disabled>{EDITOR_NAMES[missing]} (unavailable)</option>}
        {installed.map(({ id, label }) => <option key={id} value={id}>{label}</option>)}
      </select>
    </Row>
  );
}

export function PreferencesPanel({
  phase,
  board,
  locked,
  preferences,
  onChangePreferences,
  onOpenWorkspace,
  onOpenSetup,
  canChangeSetup,
  sidebarShortcut = '',
  externalEditor,
  autoResume,
  autoResumeReady,
  autoResumePending,
  autoResumeError,
  onSetAutoResume,
  formatOnEdit,
  formatterCount,
  formatPending,
  onSetFormatOnEdit,
  localArtifacts,
  artifactsPending,
  artifactsError,
  openaiDecisions,
  decisionsBlocked,
  decisionsPending,
  decisionsError,
  onSetOpenaiDecisions,
  googleDecisions,
  localFeatures,
  languageServers,
  sessionControl,
  sessionControlBlocked,
  sessionControlPending,
  sessionControlError,
  onSetSessionControl,
  keptDrafts,
  onSetLocalArtifacts,
  websearchProvider = 'auto',
  websearchProviderReady = true,
  websearchProviderPending = false,
  websearchProviderError = null,
  tavilyKeySet = false,
  exaKeySet = false,
  onSetWebsearchProvider = () => undefined,
}: {
  phase: ShellPhase;
  board: WorkbenchState;
  locked: boolean;
  preferences: UiPreferences;
  onChangePreferences: (patch: Partial<UiPreferences>) => void;
  onOpenWorkspace: () => void;
  onOpenSetup: () => void;
  canChangeSetup: boolean;
  externalEditor?: EditorPreference;
  /** T50: effective toggle-sidebar hint (`''` when unbound). */
  sidebarShortcut?: string;
  /** T90: saved `auto_resume` preference (default on). */
  autoResume: boolean;
  /** False until the settings overview has loaded the saved preference. */
  autoResumeReady: boolean;
  /** True while `set_auto_resume` is in flight. */
  autoResumePending: boolean;
  autoResumeError: string | null;
  onSetAutoResume: (enabled: boolean) => void;
  formatOnEdit?: boolean;
  formatterCount?: number;
  formatPending?: boolean;
  onSetFormatOnEdit?: (enabled: boolean) => void;
  localArtifacts?: boolean;
  artifactsPending?: boolean;
  artifactsError?: string | null;
  openaiDecisions?: boolean;
  decisionsBlocked?: boolean;
  decisionsPending?: boolean;
  decisionsError?: string | null;
  onSetOpenaiDecisions?: (enabled: boolean) => void;
  googleDecisions?: GoogleDecisionControls;
  localFeatures?: LocalFeatureControls;
  languageServers?: LanguageServerControls;
  sessionControl?: boolean;
  sessionControlBlocked?: boolean;
  sessionControlPending?: boolean;
  sessionControlError?: string | null;
  onSetSessionControl?: (enabled: boolean) => void;
  keptDrafts?: KeptDraftControls;
  onSetLocalArtifacts?: (enabled: boolean) => void;
  /** T116: saved/optimistic default web-search provider preference. */
  websearchProvider?: WebsearchProviderId;
  /** False until the settings overview has loaded provider/key presence. */
  websearchProviderReady?: boolean;
  /** True while `set_websearch_provider` is in flight. */
  websearchProviderPending?: boolean;
  websearchProviderError?: string | null;
  /** Presence-only key statuses from the host (values never reach the UI). */
  tavilyKeySet?: boolean;
  exaKeySet?: boolean;
  onSetWebsearchProvider?: (provider: WebsearchProviderId) => void;
}) {
  const rememberClassification = useSwitchFocusRestore(!!decisionsPending, locked || board.busy);
  const activeModel = board.models.find((model) => model.id === board.modelId) ?? null;
  const provider = activeModel === null ? null : providerLabel(activeModel.provider);
  const modelLabel = board.modelId ? modelDisplayLabel(board.models, board.modelId) : null;
  const inFlight = locked;
  // T69: the OpenCode option label is the chord (`⌘Enter` on macOS, `Ctrl+Enter`
  // elsewhere); resolved per render so platform-specific tests can mock the UA.
  const isMac =
    typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent || '');
  const overrides = preferences.keymapOverrides ?? {};
  const followupNote = Object.keys(overrides).some(isComposerAction)
    ? composerKeyHints(effectiveKeymap(overrides, isMac), preferences.followUpBehavior !== 'queue').busy ||
      'Follow-up shortcuts are unbound. Use the composer controls.'
    : FOLLOW_UP_BEHAVIOR_NOTE;
  return (
    <section aria-labelledby="settings-preferences-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-preferences-title" className="settings-page-title">
            Preferences
          </h3>
        </div>
      </div>

      <SectionTitle>Interface</SectionTitle>
      <LayoutOptions preferences={preferences} onChangePreferences={onChangePreferences}
        sidebarShortcut={sidebarShortcut} locked={locked || phase !== 'ready'}>
        {externalEditor && <ExternalEditorRow choice={externalEditor} locked={locked || !board.workspacePath} />}
        <Row title="Snooze tabs" description={preferences.snoozedTabs.length
          ? 'Turning this off cancels all scheduled returns. Those tabs stay closed.'
          : 'Right-click a chat tab to close it temporarily. Tabs return while this window is in focus, without switching chats.'}>
          <ToggleSwitch label="Snooze tabs" checked={preferences.snoozeTabs} disabled={locked}
            onChange={(snoozeTabs) => onChangePreferences({ snoozeTabs })} />
        </Row>
        {trayAvailable() && (
          <Row
            title="Close to tray"
            description="Keep running chats and terminals open when you close the window. Use the TruongCode tray icon to reopen or quit. If the tray is unavailable, the window minimizes."
          >
            <ToggleSwitch
              label="Close to tray"
              checked={preferences.closeToTray}
              disabled={locked}
              onChange={(closeToTray) => onChangePreferences({ closeToTray })}
            />
          </Row>
        )}
      </LayoutOptions>

      <div className="card settings-pref-card" role="group" aria-label="Composer and permission preferences">
        <Row title="Follow-up behavior" description={followupNote}>
          <SegmentedControl
            label="Follow-up behavior"
            value={preferences.followUpBehavior}
            options={FOLLOW_UP_BEHAVIOR_OPTIONS}
            onChange={(next) =>
              onChangePreferences({ followUpBehavior: next as FollowUpBehavior })
            }
          />
        </Row>
        <Row title="Review queued prompt with Enter"
          description="While a turn runs, press Enter in an empty composer to review the first queued prompt if it can steer this turn. Sending requires confirmation.">
          <ToggleSwitch label="Review queued prompt with Enter" checked={preferences.reviewQueuedOnEnter}
            disabled={locked} onChange={(reviewQueuedOnEnter) => onChangePreferences({ reviewQueuedOnEnter })} />
        </Row>
        {keptDrafts && <KeptDrafts key={board.workspacePath} controls={keptDrafts} />}
        <Row
          title="Submit question answers with"
          description={questionSubmitKeyNote(preferences.questionSubmitKey, isMac)}
        >
          <SegmentedControl
            label="Submit question answers with"
            value={preferences.questionSubmitKey}
            options={questionSubmitKeyOptions(isMac)}
            onChange={(next) =>
              onChangePreferences({ questionSubmitKey: next as QuestionSubmitKey })
            }
          />
        </Row>
        <Row
          title="Spellcheck"
          description="Underline misspellings."
        >
          <ToggleSwitch
            checked={preferences.spellcheck}
            onChange={(next) => onChangePreferences({ spellcheck: next })}
            label="Spellcheck"
          />
        </Row>
        <Row
          title="Format on edit"
          description={formatOnEdit && formatterCount === 0
            ? 'Enabled globally. No formatting rules are active in this project.'
            : 'Use installed formatters on files the agent changes. Formatting runs on a temporary copy and follows shell permissions.'}
        >
          <ToggleSwitch
            checked={formatOnEdit ?? false}
            label="Format on edit"
            disabled={locked || board.busy || formatPending || formatOnEdit === undefined || !onSetFormatOnEdit}
            onChange={(enabled) => onSetFormatOnEdit?.(enabled)}
          />
        </Row>
        {formatOnEdit && formatterCount !== undefined && formatterCount > 0 &&
          board.workspacePath && !formatPending && !locked && (
            <FormatterStatusPanel
              key={JSON.stringify([board.workspacePath, formatterCount])}
              workspace={board.workspacePath}
              count={formatterCount}
            />
          )}
        {languageServers && <LanguageServers key={languageServers.workspace} controls={languageServers} locked={locked} />}
        <Row
          className="settings-classification"
          title="OpenAI classifications"
          descriptionId="openai-classifications-note"
          description={
            'Let direct OpenAI chats use their OpenAI key to send text or JSON to GPT-6 Luna for separately billed classifications. ' +
            'Off by default across projects. Subagents permission applies. Accept all can approve these requests automatically.' +
            (openaiDecisions === undefined ? ' Unavailable until this project’s settings load.'
              : openaiDecisions && decisionsBlocked ? ' This project has disabled classifications.' : '')
          }
        >
          <ToggleSwitch
            checked={openaiDecisions === true}
            label="OpenAI classifications"
            descriptionId="openai-classifications-note"
            disabled={locked || board.busy || decisionsPending || typeof openaiDecisions !== 'boolean' || !onSetOpenaiDecisions}
            onChange={(enabled) => {
              rememberClassification('openai-classifications-note');
              onSetOpenaiDecisions?.(enabled);
            }}
          />
        </Row>
        {decisionsError && (
          <div className="error-banner settings-error-row" role="alert"><span>{decisionsError}</span></div>
        )}
        {googleDecisions && (
          <Row
            className="settings-classification"
            title={TOOL_OPT_INS.google_decisions.label}
            descriptionId="google-classifications-note"
            description={
              'Let direct Google chats use their Google key for separately billed classifications of text or JSON only. ' +
              'Gemini Decision 2 is the default. Gemini Decision 1 is optional. Requests never fall back to another provider. ' +
              'Off by default across projects. Subagents permission applies. Accept all can approve these requests automatically.' +
              (googleDecisions.unsupported ? ' Update the desktop app to use Google classifications.'
                : googleDecisions.enabled === undefined ? ' Unavailable until this project’s settings load.'
                : googleDecisions.blocked ? ' Enabled globally but disabled in this project.' : '') +
              (googleDecisions.busy ? ' Finish running chats before changing this setting.' : '')
            }
          >
            <ToggleSwitch
              label={TOOL_OPT_INS.google_decisions.label}
              descriptionId="google-classifications-note"
              checked={googleDecisions.enabled === true}
              disabled={locked || board.busy || decisionsPending || googleDecisions.busy || googleDecisions.locked ||
                googleDecisions.unsupported || typeof googleDecisions.enabled !== 'boolean'}
              onChange={(enabled) => {
                rememberClassification('google-classifications-note');
                googleDecisions.onSet(enabled);
              }}
            />
          </Row>
        )}
        {googleDecisions?.error && (
          <div className="error-banner settings-error-row" role="alert"><span>{googleDecisions.error}</span></div>
        )}
        {localFeatures && <LocalFeatureRows controls={localFeatures} locked={locked || board.busy} />}
        <Row
          title="Chat handoffs"
          descriptionId="chat-handoffs-note"
          description={
            'Enable across projects. Agents can request actions only in desktop chats in the same workspace. ' +
            'You confirm each new chat, prompt, steering message or interruption, even with Accept all. ' +
            'Chat renames also require your approval after you review both titles. ' +
            'Moves to managed worktrees require desktop approval for the chat, workers and history reset. ' +
            'Prompts may incur model charges. Interruptions can stop running jobs. ' +
            'You review each managed worktree list before sharing it with the agent and each worktree before creation. ' +
            'Creation keeps your chat open and skips hooks and startup scripts. Removal stays manual. ' +
            'You confirm each removal of a clean, unused checkout. Your branch and commits stay.' +
            (sessionControl && sessionControlBlocked ? ' This project has disabled chat handoffs.' : '')
          }
        >
          <ToggleSwitch
            label="Chat handoffs"
            descriptionId="chat-handoffs-note"
            checked={sessionControl === true}
            disabled={locked || board.busy || sessionControlPending ||
              typeof sessionControl !== 'boolean' || typeof sessionControlBlocked !== 'boolean' || !onSetSessionControl}
            onChange={(enabled) => onSetSessionControl?.(enabled)}
          />
        </Row>
        {sessionControlError && (
          <div className="error-banner settings-error-row" role="alert"><span>{sessionControlError}</span></div>
        )}
        <Row
          title="Local artifacts"
          description="Let the agent in Build mode read and create versioned text files stored with each chat on this device. Turning this off keeps your existing artifacts available to you."
        >
          <ToggleSwitch
            checked={localArtifacts === true}
            label="Local artifacts"
            disabled={locked || board.busy || artifactsPending || localArtifacts === undefined || !onSetLocalArtifacts}
            onChange={(enabled) => onSetLocalArtifacts?.(enabled)}
          />
        </Row>
        {artifactsError && (
          <div className="error-banner settings-error-row" role="alert"><span>{artifactsError}</span></div>
        )}
        <Row
          title="Auto-accept permissions by default"
          description="Chats follow this setting unless the chat or open workspace has its own choice. Deny rules and one-time approvals still apply."
        >
          <ToggleSwitch
            checked={preferences.autoAcceptPermissions}
            onChange={(next) => onChangePreferences({ autoAcceptPermissions: next })}
            label="Auto-accept permissions"
          />
        </Row>
      </div>

      <SectionTitle>Background shells</SectionTitle>
      <div
        className="card settings-pref-card"
        role="group"
        aria-label="Background shell preferences"
      >
        <Row
          title="Auto-resume when a background shell finishes"
          description="When a background command finishes while its chat is idle, start a new turn that delivers the result automatically (the same as OpenCode). Shells finishing together share one resume turn, oldest first. Inline bash_wait/bash_kill results never trigger a resume; with this off, results wait for your next message. CLI runs never auto-resume."
        >
          <ToggleSwitch
            checked={autoResume}
            onChange={onSetAutoResume}
            label="Auto-resume when a background shell finishes"
            disabled={!autoResumeReady || autoResumePending || locked}
          />
        </Row>
        {autoResumeError && (
          <div className="error-banner settings-error-row" role="alert">
            <span>{autoResumeError}</span>
          </div>
        )}
      </div>

      <WebSearchSettings
        provider={websearchProvider}
        ready={websearchProviderReady}
        pending={websearchProviderPending}
        providerError={websearchProviderError}
        tavilyKeySet={tavilyKeySet}
        exaKeySet={exaKeySet}
        locked={locked}
        onSetProvider={onSetWebsearchProvider}
      />
      <div className="card settings-pref-card" role="group" aria-label="Web sources">
        <Row title="Sources"
          description="Review searches, page requests and their results under each finished reply. Sites load only when you choose to open them.">
          <ToggleSwitch
            label="Sources"
            checked={preferences.showSources}
            onChange={(showSources) => onChangePreferences({ showSources })}
          />
        </Row>
      </div>

      <SectionTitle>Terminal</SectionTitle>
      <TerminalPreferencesCard
        preferences={preferences}
        onChangePreferences={onChangePreferences}
      />

      <SectionTitle>Workspace</SectionTitle>
      <div className="card">
        <div className="card-body stack-md">
          <div className="row-between settings-workspace-row">
            <div>
              <div className="settings-card-title">Current workspace</div>
              <p className="muted settings-card-description">
                Sessions and snapshots stay here.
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
// Timeline
// ---------------------------------------------------------------------------

export function TimelinePanel({ preferences, onChangePreferences }: DisplayPanelProps) {
  const preset = activePreset(preferences);
  return (
    <section aria-labelledby="settings-timeline-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-timeline-title" className="settings-page-title">Timeline</h3>
          <p className="muted settings-page-sub">These reading preferences apply to all chats on this device.</p>
        </div>
      </div>
      <div className="card settings-pref-card settings-timeline" role="group" aria-label="Timeline">
        <Row title="Timeline detail" className="settings-timeline-detail"
          description="Choose how much activity to show alongside replies. Running tasks and errors stay visible.">
          <select className="settings-select" aria-label="Timeline detail" value={preset}
            onChange={(event) => {
              const match = DETAIL_PRESETS.find(p => p.name === event.currentTarget.value);
              if (match) onChangePreferences({ ...match.values });
            }}>
            {DETAIL_PRESETS.map(p => <option key={p.name} value={p.name}>{p.title}</option>)}
            {preset === 'custom' && <option value="custom">Custom</option>}
          </select>
        </Row>
        <details className="settings-activity-options">
          <summary>Customize activity</summary>
          <p className="muted settings-pref-desc">Hidden items can be revealed on each turn. Copy and export keep the original messages.</p>
          {DETAIL_KEYS.map(key => {
            const { title, options } = DETAIL_FIELDS[key];
            return (
              <label key={key} className="settings-activity-row">
                <span>{title}</span>
                <select className="settings-select" aria-label={title} value={preferences[key]}
                  onChange={(event) => {
                    const value = event.currentTarget.value;
                    if (validPlacement(key, value)) onChangePreferences({ [key]: value });
                  }}>
                  {options.map(value => <option key={value} value={value}>{placementLabel(key, value)}</option>)}
                </select>
              </label>
            );
          })}
        </details>
        <Row title="Turn tokens" className="settings-timeline-detail"
          description="Show token counts beneath finished replies. Detailed adds a breakdown by model step.">
          <select className="settings-select" aria-label="Turn tokens" value={preferences.turnTokens}
            onChange={(event) => {
              const turnTokens = event.currentTarget.value;
              if (turnTokens === 'off' || turnTokens === 'summary' || turnTokens === 'detailed') {
                onChangePreferences({ turnTokens });
              }
            }}>
            <option value="off">Off</option>
            <option value="summary">Summary</option>
            <option value="detailed">Detailed</option>
          </select>
        </Row>
        <Row title="Timeline width" className="settings-timeline-width"
          description="Set the maximum width of messages and the composer.">
          <SegmentedControl
            label="Timeline width"
            value={preferences.timelineWidth}
            options={TIMELINE_WIDTH_OPTIONS}
            onChange={(timelineWidth) => onChangePreferences({ timelineWidth })}
          />
        </Row>
        <Row title="High readability" descriptionId="timeline-readability-note"
          description="Use larger text and shorter lines in chat. Code blocks keep the selected timeline width.">
          <ToggleSwitch
            label="High readability" descriptionId="timeline-readability-note"
            checked={preferences.highReadability}
            onChange={(highReadability) => onChangePreferences({ highReadability })}
          />
        </Row>
        <Row title="Wrap code blocks" description="Wrap long lines of code to fit the chat.">
          <ToggleSwitch
            label="Wrap code blocks"
            checked={preferences.wrapCodeBlocks}
            onChange={(wrapCodeBlocks) => onChangePreferences({ wrapCodeBlocks })}
          />
        </Row>
        <Row title="Wrap file lines" description="Fit long lines of code to the viewer or dock.">
          <ToggleSwitch
            label="Wrap file lines"
            checked={preferences.wrapFileLines}
            onChange={(wrapFileLines) => onChangePreferences({ wrapFileLines })}
          />
        </Row>
        <Row title="Wrap prose lines" description="Wrap plain text, Markdown and other prose when viewing the source.">
          <ToggleSwitch
            label="Wrap prose lines"
            checked={preferences.wrapProseLines}
            onChange={(wrapProseLines) => onChangePreferences({ wrapProseLines })}
          />
        </Row>
        <Row title="Collapse long messages" description="Show the first eight lines of your messages over 12 lines.">
          <ToggleSwitch
            label="Collapse long messages"
            checked={preferences.foldUserMessages}
            onChange={(foldUserMessages) => onChangePreferences({ foldUserMessages })}
          />
        </Row>
        <Row title="Scroll to bottom on send"
          description="Jump to the latest message when you send while reading earlier replies.">
          <ToggleSwitch
            label="Scroll to bottom on send"
            checked={preferences.scrollToBottomOnSubmit}
            onChange={(scrollToBottomOnSubmit) => onChangePreferences({ scrollToBottomOnSubmit })}
          />
        </Row>
        <Row title="Remember reading position"
          description="Return to your place in main chats after restarting. Turning this off clears saved positions on this device.">
          <ToggleSwitch
            label="Remember reading position"
            checked={preferences.rememberTranscriptPosition}
            onChange={(rememberTranscriptPosition) => onChangePreferences({ rememberTranscriptPosition })}
          />
        </Row>
        <Row title="Find previews"
          description="Hover or click the match count in Find to preview nearby results. Use ↑ and ↓ to browse, then Enter to jump.">
          <ToggleSwitch
            label="Find previews"
            checked={preferences.findPreviews}
            onChange={(findPreviews) => onChangePreferences({ findPreviews })}
          />
        </Row>
      </div>
    </section>
  );
}

// ---------------------------------------------------------------------------
// Appearance
// ---------------------------------------------------------------------------

export function AppearancePanel({
  preferences, onChangePreferences, pickerKeymap, previewOwner = 'display', previewDisabled = false,
}: DisplayPanelProps & { pickerKeymap?: EffectiveKeymap; previewOwner?: string; previewDisabled?: boolean }) {
  const zoomSegments = ZOOM_OPTIONS.map(([value, label]) => [String(value), label] as const);
  const renderers = textRenderingOptions();
  const { current, next } = resolveTextRendering(preferences.textRendering, renderers);
  const renderingNote = current.id !== preferences.textRendering
    ? 'The saved option is unavailable here. Using Default.'
    : !next ? 'Only Default is supported on this device.' : current.note;
  return (
    <section aria-labelledby="settings-appearance-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-appearance-title" className="settings-page-title">
            Appearance
          </h3>
          <p className="muted settings-page-sub">
            Theme, scale and motion. Your choices are saved on this device.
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
        <ThemePresets pickerKeymap={pickerKeymap} saved={preferences.themePreset} owner={previewOwner} disabled={previewDisabled}
          onApply={themePreset => onChangePreferences({ themePreset })} />
        <Row
          title="UI Font"
          description="Interface font."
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
          description="Code and path font."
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
          title="Text rendering"
          description={renderingNote}
          descriptionId="text-rendering-note"
          className="text-rendering-row"
        >
          <select
            className="settings-select"
            aria-label="Text rendering"
            aria-describedby="text-rendering-note"
            value={current.id}
            disabled={!next}
            onChange={(event) => {
              const selected = renderers.find((option) => option.id === event.target.value);
              if (selected?.available) onChangePreferences({ textRendering: selected.id });
            }}
          >
            {renderers.map(({ id, label, available }) => (
              <option key={id} value={id} disabled={!available}>
                {label}{!available && ' (unavailable)'}
              </option>
            ))}
          </select>
          <button className="button button-quiet" type="button" aria-label="Reset text rendering"
            disabled={preferences.textRendering === 'default'}
            onClick={() => onChangePreferences({ textRendering: 'default' })}>
            Reset
          </button>
        </Row>
        <Row
          title="Zoom"
          description="Scales the interface."
        >
          <SegmentedControl
            label="Zoom"
            value={String(preferences.zoom)}
            options={zoomSegments}
            onChange={(next) => onChangePreferences({ zoom: Number(next) as ZoomPercent })}
          />
        </Row>
        <Row
          title="Pinch and wheel zoom"
          description="Pinch or hold Ctrl while scrolling to zoom the workbench and Settings. Keyboard shortcuts always work."
        >
          <ToggleSwitch
            label="Pinch and wheel zoom"
            checked={preferences.pinchZoom}
            onChange={(pinchZoom) => onChangePreferences({ pinchZoom })}
          />
        </Row>
        <Row
          title="Screen reader"
          description={preferences.screenReader === 'on'
            ? 'Announce turn progress and keep typing shortcuts out of the transcript.'
            : preferences.screenReader === 'off'
              ? 'Skip extra turn announcements and allow typing to focus the prompt.'
              : 'Announce turn progress. Choose On if reading shortcuts move focus to the prompt.'}
        >
          <SegmentedControl
            label="Screen reader"
            value={preferences.screenReader}
            options={SCREEN_READER_OPTIONS}
            onChange={(screenReader) => onChangePreferences({ screenReader })}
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
    </section>
  );
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

// The same full catalog appears in several selects. Typing in the model
// search should only rebuild the filtered results below those controls.
export const CatalogModelOptions = memo(function CatalogModelOptions({
  groups, validate,
}: { groups: readonly ModelGroup[]; validate?: (id: string) => string | null }) {
  return groups.map((group) => (
    <optgroup key={group.providerId} label={group.providerLabel}>
      {group.models.map((entry) => {
        const issue = validate?.(entry.id);
        return (
          <option key={entry.id} title={issue ?? entry.id} value={entry.id} disabled={!!issue}>
            {modelName(entry, 'route')}{issue && ' — ' + issue}
          </option>
        );
      })}
    </optgroup>
  ));
});

/**
 * One model-preference card in Settings → Models (T19 title generation, T41
 * Explore subagent model, T47 General subagent model). Every select offers
 * **Automatic** plus every catalog model grouped by provider, ignores the
 * hidden-models preference and the model search, shows a pending spinner,
 * inline error and busy/locked hints, and is disabled while the saved overview
 * is unavailable. `kind` picks the DOM ids/classes (`settings-title-model-*` /
 * `settings-subagent-model-*` / `settings-general-model-*`).
 */
function ModelOverrideCard({
  kind,
  label,
  description,
  projectOverride,
  model,
  groups,
  ready,
  pending,
  error,
  disabled,
  busy,
  locked,
  notReadyHint,
  busyHint,
  lockedHint,
  idleHint,
  onSelect,
}: {
  kind: 'title' | 'subagent' | 'general';
  label: string;
  description: ReactNode;
  projectOverride?: boolean;
  /** Current global preference (null = Automatic). */
  model: string | null;
  groups: readonly ModelGroup[];
  /** False until the settings overview has loaded the saved preference. */
  ready: boolean;
  /** True while this preference's IPC command is in flight. */
  pending: boolean;
  error: string | null;
  /** True while the other model-preference change is in flight. */
  disabled: boolean;
  /** True while a chat turn is running (model preference changes are refused then). */
  busy: boolean;
  /** True while an app update is installing. */
  locked: boolean;
  notReadyHint: string;
  busyHint: string;
  lockedHint: string;
  idleHint: ReactNode;
  onSelect: (model: string | null) => void;
}) {
  const id = `settings-${kind}-model`;
  const controlsDisabled = !ready || pending || disabled || busy || locked;
  const missingFromCatalog = model !== null &&
    !groups.some((group) => group.models.some((entry) => entry.id === model));
  return (
    <div className={`card settings-${kind}-model-card`}>
      <div className={`settings-${kind}-model-row`}>
        <div className={`settings-${kind}-model-copy`}>
          <label htmlFor={id} className="settings-card-title">
            {label}
          </label>
          <p id={id + '-scope'} className="muted settings-card-description">
            {description}
            {projectOverride ? <strong> This project’s own setting takes precedence.</strong>
              : projectOverride === undefined && ' Projects can override this default.'}
          </p>
        </div>
        <div className={`settings-${kind}-model-control`}>
          <select
            id={id}
            className={`text-input settings-${kind}-model-select`}
            aria-label={label}
            aria-describedby={id + '-scope'}
            value={model ?? ''}
            title={model ?? undefined}
            onChange={(event) => onSelect(event.target.value === '' ? null : event.target.value)}
            disabled={controlsDisabled}
            aria-busy={pending || undefined}
          >
            <option value="">Automatic</option>
            <CatalogModelOptions groups={groups}
              validate={kind === 'subagent' ? validateSubagentModel : kind === 'general' ? validateGeneralModel : undefined} />
            {missingFromCatalog && model !== null && (
              <option value={model}>{modelName(model)} (not in catalog)</option>
            )}
          </select>
          {pending && <Spinner size={14} />}
        </div>
      </div>
      {error !== null && (
        <div className={`error-banner settings-${kind}-model-error`} role="alert">
          {error}
        </div>
      )}
      {!ready ? (
        <p className={`muted settings-${kind}-model-hint`}>{notReadyHint}</p>
      ) : busy ? (
        <p className={`settings-${kind}-model-hint is-warn`} role="status">
          {busyHint}
        </p>
      ) : locked ? (
        <p className={`settings-${kind}-model-hint is-warn`} role="status">
          {lockedHint}
        </p>
      ) : (
        <p className={`muted settings-${kind}-model-hint`}>{idleHint}</p>
      )}
    </div>
  );
}

/** Human badge label for an OpenCode agent mode. */
function agentModeLabel(mode: string): string {
  switch (mode) {
    case 'primary':
      return 'Primary';
    case 'subagent':
      return 'Subagent';
    default:
      return 'All';
  }
}

/**
 * Read-only **Custom agents** list (T52/T65). Definitions are Markdown files
 * in `.opencode/agents/<name>.md` (project, which overrides global) or the
 * global `agents/` folder; the list is the effective loaded set and refreshes
 * with the settings overview on save/rebuild/workspace switch. `primary`/`all`
 * agents are selectable as the main chat agent from the composer picker and
 * `@` popup; `subagent`/`all` agents can be called through the `subagent`
 * tool. There is no editor here — the files are the source of truth and the
 * prompt body never leaves the backend.
 */
function CustomAgentsCard({
  models,
  customAgents,
  notices,
  onManageAgents,
}: {
  models: readonly ModelDto[];
  customAgents: readonly CustomAgentSetting[];
  notices: readonly string[];
  /** T82: deep-link to the full Settings → Agents manager. */
  onManageAgents?: () => void;
}) {
  const routes = useMemo(() => customAgents.length ? agentModelIndex(models) : models, [models, customAgents.length]);
  return (
    <section
      className="card settings-custom-agents"
      aria-labelledby="settings-custom-agents-title"
      data-testid="settings-custom-agents"
    >
      <div className="settings-custom-agents-head">
        <div className="settings-custom-agents-copy">
          <h4 id="settings-custom-agents-title" className="settings-card-title">
            Custom agents
          </h4>
          <p className="muted settings-card-description">
            Markdown definitions from <code>.opencode/agents/&lt;name&gt;.md</code> and your global{' '}
            <code>agents/</code> folder. <code>primary</code>/<code>all</code> agents appear in the
            composer agent picker; <code>subagent</code>/<code>all</code> agents can be called by the{' '}
            <code>subagent</code> tool.
          </p>
        </div>
        <span className="settings-custom-agents-count muted" aria-live="polite">
          {customAgents.length} loaded
        </span>
        {onManageAgents !== undefined && (
          <button
            type="button"
            className="button button-quiet settings-custom-agents-manage"
            onClick={onManageAgents}
            title="Open the Agents manager to create, edit or delete custom agents"
          >
            Manage agents…
          </button>
        )}
      </div>
      {customAgents.length === 0 ? (
        <p className="muted settings-custom-agents-empty">
          Add <code>.opencode/agents/&lt;name&gt;.md</code>.
        </p>
      ) : (
        <ul className="settings-custom-agents-list" aria-label="Loaded custom agents">
          {customAgents.map((agent) => (
            <li
              key={agent.name}
              className="settings-custom-agent"
              data-custom-agent={agent.name}
              data-custom-agent-mode={agent.mode}
            >
              <div className="settings-custom-agent-head">
                <code className="settings-custom-agent-name">{agent.name}</code>
                <span className={`settings-custom-agent-mode is-${agent.mode}`}>
                  {agentModeLabel(agent.mode)}
                </span>
                <span className={`settings-custom-agent-scope is-${agent.scope}`}>
                  {agent.scope === 'project' ? 'Project' : 'Global'}
                </span>
              </div>
              <p className="settings-custom-agent-description">{agent.description}</p>
              <div className="settings-custom-agent-meta muted">
                <span>
                  Model: {agentModelBadge(agent, routes, 'compact')}
                </span>
                <span aria-hidden="true">·</span>
                <span>Tools: {agent.tools}</span>
              </div>
            </li>
          ))}
        </ul>
      )}
      {notices.length > 0 && (
        <ul className="settings-custom-agents-notices" aria-label="Custom agent notices">
          {notices.map((notice, index) => (
            <li key={`${index}-${notice}`}>{notice}</li>
          ))}
        </ul>
      )}
    </section>
  );
}

const MODELS_PER_PAGE = 64;
const COST_LABEL = { priced: 'Priced', free: 'Free', unknown: 'Unknown price' };

type ProviderView = { folded: boolean; page: number };

interface ModelVisibilityActions {
  onToggleModel: (modelId: string, providerId: string, visible: boolean) => void;
  onSetProviderVisibility: (providerId: string, visible: boolean, review: ModelGroupReview) => void;
}

// Keep every route reachable through normal tab order without building a
// switch for every entry in large gateway catalogs. Search covers all pages.
function ProviderModels({
  group, label, total, query, price, hidden, view, onView, disabled, onToggleModel, onSetProviderVisibility,
  returnLink,
}: ModelVisibilityActions & {
  group: ModelGroup;
  label: string;
  total: number;
  query: string;
  price: ModelPriceFilter;
  hidden: ReadonlySet<string>;
  view?: ProviderView;
  returnLink?: ReactNode;
  onView: (next: ProviderView) => void;
  disabled: boolean;
}) {
  const id = useId();
  const pageSelect = useRef<HTMLSelectElement>(null);
  const { folded, page } = view ?? { folded: false, page: 0 };
  const { providerId, models } = group;
  const ids = useMemo(() => models.map((model) => model.id), [models]);
  const pages = Math.ceil(models.length / MODELS_PER_PAGE);
  const current = Math.min(page, pages - 1);
  const first = current * MODELS_PER_PAGE;
  const setPage = (next: number) => onView({ folded, page: next });
  const onFold = () => onView({ folded: !folded, page: current });
  const summary = providerVisibilitySummary(models, hidden);
  const partial = total !== summary.total;
  const action = summary.allVisible ? 'Hide' : 'Show';
  const matchLabel = summary.total === 1 ? 'match' : 'matches';
  const target = partial
    ? `${summary.total} matching ${label} ${summary.total === 1 ? 'model' : 'models'}`
    : 'all ' + label + ' models';
  const control = id + '-models';
  return (
    <section className="card settings-model-group" aria-labelledby={id}>
      {returnLink}
      <div className="settings-model-group-head">
        <h4 className="settings-model-group-title" id={id}>
          <button
            type="button"
            className="settings-model-group-heading"
            data-model-provider={providerId}
            aria-expanded={!folded}
            aria-controls={control}
            aria-label={label + ' models'}
            aria-describedby={id + '-count'}
            onClick={onFold}
            onKeyDown={(event) => {
              if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.nativeEvent.isComposing) return;
              if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
              event.preventDefault();
              if (folded === (event.key === 'ArrowRight')) onFold();
            }}
          >
            <ChevronRight size={13} aria-hidden="true" />
            <span>{label}</span>
            <span id={id + '-count'} className="settings-model-group-count muted">
              {summary.visible}/{summary.total} {partial && matchLabel + ' '}visible
            </span>
          </button>
        </h4>
        <div className="settings-model-group-actions">
          <span className="settings-model-group-toggle-label muted" aria-hidden="true">
            {summary.allVisible ? 'All shown' : partial ? 'Show ' + matchLabel : 'Show all'}
          </span>
          <ToggleSwitch
            checked={summary.allVisible}
            disabled={disabled}
            onChange={(visible) => onSetProviderVisibility(providerId, visible, { ids, query, price })}
            label={action + ' ' + target}
            descriptionId={id + '-count'}
          />
        </div>
      </div>
      <div id={control} hidden={folded}>
        {!folded && <>
          {pages > 1 && (
            <div className="settings-model-pages">
              <button
                type="button" className="icon-button" aria-label={'Previous page of ' + label + ' models'}
                aria-disabled={current === 0} onClick={() => current > 0 && setPage(current - 1)}
              ><ChevronLeft size={14} aria-hidden="true" /></button>
              <select
                ref={pageSelect} className="settings-select" aria-label={'Page of ' + label + ' models'}
                value={current} onChange={(event) => setPage(Number(event.target.value))}
              >
                {Array.from({ length: pages }, (_, index) => (
                  <option value={index} key={index}>
                    {index * MODELS_PER_PAGE + 1}–{Math.min((index + 1) * MODELS_PER_PAGE, models.length)} of {models.length}
                  </option>
                ))}
              </select>
              <button
                type="button" className="icon-button" aria-label={'Next page of ' + label + ' models'}
                aria-disabled={current + 1 === pages} onClick={() => current + 1 < pages && setPage(current + 1)}
              ><ChevronRight size={14} aria-hidden="true" /></button>
            </div>
          )}
          <div className="settings-model-list">
            {models.slice(first, first + MODELS_PER_PAGE).map((model, index) => {
              const modelId = model.id;
              const visible = !hidden.has(modelId);
              const name = label + ' / ' + modelName(model);
              const choice = label + ' / ' + modelName(model, 'route');
              const cost = control + '-' + index;
              return (
                <div key={modelId} className={`settings-model-row${visible ? '' : ' is-hidden'}`} data-model={modelId}>
                  <div className="settings-model-copy">
                    <div className="settings-model-name" title={name}>{name}</div>
                    <div className="muted settings-model-id mono" id={cost + '-route'} title={modelId}>{modelId}</div>
                  </div>
                  <span className="muted settings-model-cost" id={cost}>{COST_LABEL[modelCost(model)]}</span>
                  <ToggleSwitch
                    checked={visible}
                    disabled={disabled}
                    descriptionId={choice.includes(modelId) ? cost : cost + '-route ' + cost}
                    onChange={(next) => onToggleModel(modelId, providerId, next)}
                    label={`Show ${choice} in the model picker`}
                  />
                </div>
              );
            })}
          </div>
          {current + 1 < pages && (
            <button type="button" className="button button-quiet settings-next-models" onClick={() => {
              setPage(current + 1);
              pageSelect.current?.focus();
              pageSelect.current?.scrollIntoView({ block: 'center' });
            }}>
              More {label} models
              <ChevronRight size={14} aria-hidden="true" />
            </button>
          )}
        </>}
      </div>
    </section>
  );
}

export function ModelsPanel({
  providerOrigin,
  models,
  preferences,
  onToggleModel,
  onShowAllModels,
  onSetProviderVisibility,
  importSettings,
  summaries,
  summaryPending = false,
  projectOverrides,
  titleModel,
  titleModelReady,
  titleModelPending,
  titleModelError,
  subagentModel,
  subagentModelReady,
  subagentModelPending,
  subagentModelError,
  generalModel,
  generalModelReady,
  generalModelPending,
  generalModelError,
  modelBusy,
  locked,
  onSetTitleModel,
  onSetSubagentModel,
  onSetGeneralModel,
  customAgents,
  customAgentNotices,
  onManageAgents,
}: ModelVisibilityActions & {
  providerOrigin?: { id: string; hiddenModel?: string; disabled: boolean; onBack: () => void };
  models: readonly ModelDto[];
  preferences: UiPreferences;
  onShowAllModels: () => void;
  importSettings?: ReactNode;
  summaries?: ReactNode;
  summaryPending?: boolean;
  projectOverrides?: ReturnType<typeof projectModelOverrides>;
  /** Current global `title_model` (null = Automatic). */
  titleModel: string | null;
  /** False until the settings overview has loaded the saved `title_model`. */
  titleModelReady: boolean;
  /** True while `set_title_model` is in flight. */
  titleModelPending: boolean;
  titleModelError: string | null;
  /** Current global `[agents.explore] model` (null = Automatic). */
  subagentModel: string | null;
  /** False until the settings overview has loaded the saved subagent model. */
  subagentModelReady: boolean;
  /** True while `set_subagent_model` is in flight. */
  subagentModelPending: boolean;
  subagentModelError: string | null;
  /** Current global `[agents.general] model` (null = Automatic, T47). */
  generalModel: string | null;
  /** False until the settings overview has loaded the saved general model. */
  generalModelReady: boolean;
  /** True while `set_general_model` is in flight. */
  generalModelPending: boolean;
  generalModelError: string | null;
  /** True while a chat turn is running (model preference changes are refused then). */
  modelBusy: boolean;
  /** True while an app update is installing. */
  locked: boolean;
  onSetTitleModel: (model: string | null) => void;
  onSetSubagentModel: (model: string | null) => void;
  onSetGeneralModel: (model: string | null) => void;
  /** T52/T65: loaded custom agent definitions (read-only list, all modes). */
  customAgents: readonly CustomAgentSetting[];
  /** T52/T65: non-fatal loader notices (skipped/ignored definitions). */
  customAgentNotices: readonly string[];
  /** T82: open the full Settings → Agents manager (optional; hidden when omitted). */
  onManageAgents?: () => void;
}) {
  // A hidden addition is one reviewed route, even when other names match
  // its text. The first user edit returns to ordinary catalog filtering.
  const [exact, setExact] = useState(() => providerOrigin?.hiddenModel
    ? { provider: providerOrigin.id, id: providerOrigin.hiddenModel } : null);
  const [query, setQuery] = useState(exact?.id ?? '');
  const [price, setPrice] = useState<ModelPriceFilter>('all');
  // A temporary search exposes every matching group without changing the
  // user's browsing page and folds. Clearing both filters restores them.
  const [browse, setBrowse] = useState(() => new Map<string, ProviderView>());
  const [results, setResults] = useState(() => new Map<string, ProviderView>());
  const search = useRef<HTMLInputElement>(null);
  const catalog = useMemo(() => groupModelsByProvider(models, ''), [models]);
  const filtering = query.trim().length > 0 || price !== 'all';
  const grouping = useMemo(() => {
    if (!exact) return filtering ? groupModelsByProvider(models, query, price) : catalog;
    const group = catalog.groups.find(row => row.providerId === exact.provider);
    const match = group?.models.find(row => row.id === exact.id);
    return { total: catalog.total, matching: match ? 1 : 0, groups: group && match ? [{ ...group, models: [match] }] : [] };
  }, [catalog, exact, filtering, models, price, query]);
  const disabled = locked || modelBusy || summaryPending || titleModelPending || subagentModelPending || generalModelPending;
  const { totals, labels } = useMemo(() => {
    const totals = new Map<string, number>();
    const labels = new Map<string, number>();
    for (const group of catalog.groups) {
      totals.set(group.providerId, group.models.length);
      labels.set(group.providerLabel, (labels.get(group.providerLabel) ?? 0) + 1);
    }
    return { totals, labels };
  }, [catalog]);
  const { hidden, visible } = useMemo(() => {
    const hidden = new Set(preferences.hiddenModels);
    const visible = catalog.groups.reduce((n, group) => n + providerVisibilitySummary(group.models, hidden).visible, 0);
    return { hidden, visible };
  }, [catalog, preferences.hiddenModels]);
  function filter(text: string, cost: ModelPriceFilter) {
    setExact(null);
    setQuery(text);
    setPrice(cost);
    setResults(new Map());
  }
  const views = filtering ? results : browse;
  const setViews = filtering ? setResults : setBrowse;
  const returnLink = providerOrigin && (
    <button
      type="button" className="button button-quiet settings-provider-return"
      onClick={providerOrigin.onBack} disabled={providerOrigin.disabled}
    >
      <ChevronLeft size={14} aria-hidden="true" />
      Back to providers
    </button>
  );
  return (
    <section aria-labelledby="settings-models-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-models-title" className="settings-page-title">
            Models
          </h3>
        </div>
        <div className="settings-page-actions settings-model-actions">
          {importSettings}
          {!filtering && visible < catalog.total && (
            <button type="button" className="button button-quiet" disabled={disabled} onClick={onShowAllModels}>
              Show all models ({catalog.total - visible} hidden)
            </button>
          )}
        </div>
      </div>

      <ModelOverrideCard
        kind="title"
        label="Title generation model"
        projectOverride={projectOverrides?.title}
        description={
          <>
            Global default for titles after the first reply. <strong>Automatic</strong> follows the Explore or
            chat model.
          </>
        }
        model={titleModel}
        groups={catalog.groups}
        ready={titleModelReady}
        pending={titleModelPending}
        error={titleModelError}
        disabled={subagentModelPending || generalModelPending || summaryPending}
        busy={modelBusy}
        locked={locked}
        notReadyHint="The saved title-generation setting isn’t available yet — retry after the global config loads."
        busyHint="A turn is running — stop it or wait for it to finish before changing the title-generation model."
        lockedHint="An update is installing — title generation is locked until it finishes."
        idleHint="If the chosen model’s provider isn’t connected, titles fall back to Automatic. A title failure always falls back to the first prompt, never to an error."
        onSelect={onSetTitleModel}
      />

      <ModelOverrideCard
        kind="subagent"
        label="Explore subagent model"
        projectOverride={projectOverrides?.explore}
        description={
          <>
            Global default for <strong>Explore</strong> subagents. <strong>Automatic</strong> follows the chat
            model.
          </>
        }
        model={subagentModel}
        groups={catalog.groups}
        ready={subagentModelReady}
        pending={subagentModelPending}
        error={subagentModelError}
        disabled={titleModelPending || generalModelPending || summaryPending}
        busy={modelBusy}
        locked={locked}
        notReadyHint="The saved Explore subagent setting isn’t available yet — retry after the global config loads."
        busyHint="A turn is running — stop it or wait for it to finish before changing the Explore subagent model."
        lockedHint="An update is installing — the Explore subagent model is locked until it finishes."
        idleHint="If the chosen model’s provider isn’t connected, Explore falls back to the chat model."
        onSelect={onSetSubagentModel}
      />

      <ModelOverrideCard
        kind="general"
        label="General subagent model"
        projectOverride={projectOverrides?.general}
        description={
          <>
            Global default for <strong>General</strong> subagents that can edit files. <strong>Automatic</strong>{' '}
            follows the chat model.
          </>
        }
        model={generalModel}
        groups={catalog.groups}
        ready={generalModelReady}
        pending={generalModelPending}
        error={generalModelError}
        disabled={titleModelPending || subagentModelPending || summaryPending}
        busy={modelBusy}
        locked={locked}
        notReadyHint="The saved General subagent setting isn’t available yet — retry after the global config loads."
        busyHint="A turn is running — stop it or wait for it to finish before changing the general subagent model."
        lockedHint="An update is installing — the General subagent model is locked until it finishes."
        idleHint="If the chosen model’s provider isn’t connected, General falls back to the chat model."
        onSelect={onSetGeneralModel}
      />

      {summaries}

      <CustomAgentsCard
        models={models}
        customAgents={customAgents}
        notices={customAgentNotices}
        onManageAgents={onManageAgents}
      />

      <div className="settings-models-toolbar">
        <div className="settings-search-field">
          <Search size={15} aria-hidden="true" className="settings-search-icon" />
          <input
            type="search"
            className="text-input settings-search-input"
            placeholder="Search models…"
            aria-label="Search models"
            ref={search}
            value={query}
            onChange={(event) => filter(event.target.value, price)}
            autoComplete="off"
            spellCheck={false}
          />
          {query.length > 0 && (
            <button
              type="button"
              className="icon-button settings-search-clear"
              onClick={() => { filter('', price); search.current?.focus(); }}
              aria-label="Clear model search"
              title="Clear model search"
            >
              <X size={14} aria-hidden="true" />
            </button>
          )}
        </div>
        <select
          className="settings-select settings-model-price" aria-label="Filter models by cost"
          value={price} onChange={(event) => filter(query, event.target.value as ModelPriceFilter)}
        >
          <option value="all">All prices</option>
          <option value="free">Free</option>
          <option value="priced">Priced</option>
          <option value="unknown">Unknown price</option>
        </select>
        <span className="settings-models-count muted" aria-live="polite">
          {visible} of {catalog.total} models visible
          {filtering ? ` · ${grouping.matching} matching` : ''}
        </span>
      </div>

      {providerOrigin && !grouping.groups.some((group) => group.providerId === providerOrigin.id) && returnLink}
      {grouping.groups.length === 0 ? (
        <div className="card settings-models-empty">
          <div className="card-body stack-sm">
            <div className="settings-card-title">
              {!filtering ? 'No models available' : query.trim() ? 'No models match “' + query.trim() + '”' : 'No matching prices'}
            </div>
            <p className="muted settings-card-description">
              {filtering ? 'Try another model name, version, provider or price.' : 'Connect a provider to load models.'}
            </p>
            {filtering && (
              <div>
                <button type="button" className="button" onClick={() => { filter('', 'all'); search.current?.focus(); }}>
                  Clear filters
                </button>
              </div>
            )}
          </div>
        </div>
      ) : (
        <div className="settings-model-groups">
          {grouping.groups.map((group) => (
            <ProviderModels
              key={group.providerId}
              group={group}
              label={labels.get(group.providerLabel) === 1 ? group.providerLabel : group.providerLabel + ' · ' + group.providerId}
              total={totals.get(group.providerId) ?? group.models.length}
              query={query}
              price={price}
              hidden={hidden}
              returnLink={providerOrigin?.id === group.providerId && returnLink}
              view={views.get(group.providerId)}
              onView={(view) => setViews((old) => new Map(old).set(group.providerId, view))}
              disabled={disabled}
              onToggleModel={onToggleModel}
              onSetProviderVisibility={exact
                ? (provider, shown) => onToggleModel(exact.id, provider, shown)
                : onSetProviderVisibility}
            />
          ))}
        </div>
      )}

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
  onProjectMenu,
  projectNames,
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
  /** T27: right-click a project row for Open project + Copy path. */
  projectNames?: ProjectNames;
  onProjectMenu?: (
    project: { name: string; path: string },
    anchor: HTMLElement,
    point: ContextMenuPoint,
  ) => void;
}) {
  const [query, setQuery] = useState('');
  const projects = overview?.projects ?? [];
  const current =
    currentWorkspacePath.trim().length > 0 ? currentWorkspacePath : (overview?.workspace_path ?? '');
  const needle = query.trim().toLowerCase();
  const filtered = needle.length === 0
    ? projects
    : projects.filter((project) => [project.name, project.path, projectNames?.get(project.path)]
      .join(' ').toLowerCase().includes(needle));
  const initialLoading = loading && overview === null;
  return (
    <section aria-labelledby="settings-projects-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-projects-title" className="settings-page-title">
            Projects
          </h3>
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
                ? 'Add a project or send a prompt.'
                : 'Try a name or path.'}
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
              const displayName = projectNames?.get(project.path) ?? project.name;
              const isCurrent = sameProjectPath(project.path, current);
              return (
                <li key={project.path}>
                  <button
                    type="button"
                    className={`settings-project-row${isCurrent ? ' is-current' : ''}`}
                    onClick={() => onOpenProject(project.path)}
                    onContextMenu={
                      onProjectMenu
                        ? (event) => {
                            event.preventDefault();
                            event.stopPropagation();
                            onProjectMenu(
                              { name: project.name, path: project.path },
                              event.currentTarget,
                              { x: event.clientX, y: event.clientY },
                            );
                          }
                        : undefined
                    }
                    onKeyDown={(event) => {
                      if (
                        onProjectMenu &&
                        (event.key === 'ContextMenu' ||
                          (event.shiftKey && event.key === 'F10'))
                      ) {
                        event.preventDefault();
                        event.stopPropagation();
                        onProjectMenu(
                          { name: project.name, path: project.path },
                          event.currentTarget,
                          pointFromElement(event.currentTarget),
                        );
                      }
                    }}
                    disabled={disabled || adding}
                    title={`${project.path} · ${project.session_count} session${
                      project.session_count === 1 ? '' : 's'
                    }`}
                    aria-current={isCurrent ? 'true' : undefined}
                    data-project={project.name}
                    data-project-path={project.path}
                  >
                    <span className="settings-project-icon" aria-hidden="true">
                      <ProjectIcon path={project.path} size={15} />
                    </span>
                    <span className="settings-project-copy">
                      <span className="settings-project-name-line">
                        <span className="settings-project-name">{displayName}</span>
                        {isCurrent && <span className="settings-project-current">Current</span>}
                      </span>
                      <span className="settings-project-path mono">{project.path}</span>
                    </span>
                    <span className="settings-project-meta muted">
                      {project.session_count} session{project.session_count === 1 ? '' : 's'}
                    </span>
                  </button>
                  {onProjectMenu && <button type="button" className="icon-button settings-project-actions"
                    aria-label={'Project actions for ' + displayName + ' in ' + project.path}
                    title="Project actions" aria-haspopup="menu" data-project-path={project.path}
                    disabled={disabled || adding}
                    onClick={(event) => onProjectMenu({ name: project.name, path: project.path },
                      event.currentTarget, pointFromElement(event.currentTarget))}>
                    <MoreHorizontal size={15} aria-hidden="true" />
                  </button>}
                </li>
              );
            })}
          </ul>
        </div>
      )}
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
  profiles,
  publicModels,
  modelLinks,
  onViewModels,
  initialSearch = '',
  phase,
  info,
  loading,
  error,
  onRetry,
  onOpenSetup,
  canChangeSetup,
}: {
  modelLinks?: ReadonlyMap<string, readonly string[]>;
  profiles?: ProviderProfileControl;
  publicModels?: ProviderModelControl;
  onViewModels?: (id: string, search: string, hiddenModel?: string) => void;
  initialSearch?: string;
  phase: ShellPhase;
  info: SetupInfo | null;
  loading: boolean;
  error: string | null;
  onRetry: () => void;
  onOpenSetup: (action?: ProviderAction, search?: string) => void;
  canChangeSetup: boolean;
}) {
  // The refreshed provider may arrive after the panel. Any typing (even
  // clearing the field) takes precedence over the pending return filter.
  const [edited, setQuery] = useState<string>();
  const [reviewing, setReviewing] = useState<SetupProvider>();
  const query = edited ?? initialSearch;
  const search = useRef<HTMLInputElement>(null);
  const clear = () => {
    setQuery('');
    search.current?.focus();
  };
  const providers = info?.providers ?? [];
  const linked = (id: string) => onViewModels && modelLinks?.has(id);
  // Count before filtering so an ID stays visible even when its namesake
  // is hidden by the search query or in the other connection section.
  const labels = new Map<string, number>();
  for (const { label } of providers) labels.set(label, (labels.get(label) ?? 0) + 1);
  const name = (row: SetupProvider) => (labels.get(row.label) ?? 0) > 1 ? `${row.label} (${row.id})` : row.label;
  const { providers: filtered, models } = useMemo(() => setupProviderResults(providers, query), [providers, query]);
  const sections = splitProvidersByConnection(filtered);
  const allSections = splitProvidersByConnection(providers);
  const filtering = query.trim().length > 0;
  const openProvider = (provider: SetupProvider) => {
    if (search.current?.value === query && canChangeSetup && !loading && !error && !missingEnvironment(provider)) {
      onOpenSetup(provider, filtering ? query : undefined);
    }
  };
  const modelHint = (provider: SetupProvider) => {
    const hint = models.get(provider);
    return hint && <div className="settings-provider-desc">Matches <bdi>{hint}</bdi></div>;
  };
  return (
    <section aria-labelledby="settings-providers-title" aria-busy={loading || undefined}>
      <div className="settings-page-head">
        <div>
          <h3 id="settings-providers-title" className="settings-page-title">
            Providers
          </h3>
        </div>
        <div className="settings-page-actions settings-provider-actions" onKeyDown={(event) => {
          // A held Enter that revealed this action must not start setup.
          if ((event.key === 'Enter' || event.key === ' ') &&
              (event.repeat || event.nativeEvent.isComposing || event.keyCode === 229)) event.preventDefault();
        }}>
          <button
            type="button"
            className="button"
            data-setup-start="custom"
            disabled={!canChangeSetup}
            onClick={() => onOpenSetup('custom')}
            title="Add an OpenAI-compatible server or LiteLLM gateway"
          >
            <Plus size={14} aria-hidden="true" />
            Custom provider
          </button>
          <button
            type="button"
            className="button button-primary"
            data-setup-start="browse"
            onClick={() => onOpenSetup()}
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
            <div className="settings-card-title">Runtime not ready</div>
            <p className="muted settings-card-description">
              Finish setup or wait for the runtime to start.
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
                ref={search}
                placeholder="Search providers or models…"
                aria-label="Search providers"
                disabled={!!publicModels?.pending}
                aria-description="Down and Up move to the first or last visible provider."
                maxLength={PROVIDER_SEARCH_LIMIT}
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                onKeyDown={(event) => {
                  if (event.nativeEvent.isComposing || event.keyCode === 229 || event.ctrlKey ||
                      event.metaKey || event.shiftKey || event.altKey) return;
                  if (event.key === 'Escape' && query) {
                    event.stopPropagation();
                    event.preventDefault();
                    clear();
                  } else if ((event.key === 'ArrowDown' || event.key === 'ArrowUp') && !event.repeat) {
                    const rows = event.currentTarget.closest('section')?.querySelectorAll<HTMLButtonElement>(
                      '.settings-provider-row > button:enabled, .settings-provider-links > button:first-child:enabled');
                    if (!rows?.length) return;
                    event.preventDefault();
                    event.stopPropagation();
                    rows[event.key === 'ArrowDown' ? 0 : rows.length - 1].focus();
                  }
                }}
                autoComplete="off"
                spellCheck={false}
              />
              {query.length > 0 && (
                <button
                  type="button"
                  className="icon-button settings-search-clear"
                  onClick={clear}
                  aria-label="Clear provider search"
                  disabled={!!publicModels?.pending}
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
                <div className="settings-card-title" role="status">No providers match this search.</div>
                <p className="muted settings-card-description">Try a provider or model name.</p>
                <div>
                  <button type="button" className="button" onClick={clear}>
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
              {profiles?.busy && sections.connected.some(provider => profiles.groups.has(provider.id)) && (
                <p className="settings-busy-note" role="status">
                  Wait for running chats to finish before switching accounts.
                </p>
              )}
              {sections.connected.length === 0 ? (
                <p className="muted settings-inline-empty">None connected yet.</p>
              ) : (
                <div className="card settings-provider-card" role="list" aria-label="Connected providers">
                  {sections.connected.map((provider) => (
                    <div key={provider.id} className="settings-provider-row" role="listitem" data-provider={provider.id}
                      tabIndex={-1} data-bundled-provider={provider.custom === false ? provider.id : undefined}
                      onKeyDown={providerRowTab}>
                      <ProviderMark provider={provider} />
                      <div className="settings-provider-copy">
                        <div className="settings-provider-name-line">
                          <span className="settings-provider-name">{name(provider)}</span>
                          {provider.custom && <Badge>Custom</Badge>}
                          {!provider.key_required && (
                            <Badge>
                              Key optional
                            </Badge>
                          )}
                          <Badge tone="ok">Connected</Badge>
                        </div>
                        <div className="muted settings-provider-desc">
                          {providerKeySourceLabel(provider)}
                          {!linked(provider.id) && ' · ' + providerModelCount(provider)}
                          {provider.key_required ? '' : ' · local endpoints may omit the key'}
                        </div>
                        {modelHint(provider)}
                      </div>
                      <div className="settings-provider-links">
                        <button
                          type="button"
                          className="button"
                          onClick={() => openProvider(provider)}
                          disabled={!canChangeSetup || loading || !!error}
                          aria-label={`Manage ${provider.label} (${provider.id})`}
                          title={environmentOnly(provider) ? 'Choose a model in guided setup' :
                            `Manage ${provider.label} in guided setup (rotate key / change model)`}
                        >
                          Manage
                        </button>
                        {linked(provider.id) && (
                          <button
                            type="button"
                            className="button button-quiet"
                            data-provider-models={provider.id}
                            disabled={!canChangeSetup || loading || !!error}
                            aria-label={`View ${providerModelCount(provider)} for ${provider.label} (${provider.id})`}
                            onClick={() => onViewModels?.(provider.id, query)}
                          >
                            {providerModelCount(provider)}
                            <ChevronRight size={13} aria-hidden="true" />
                          </button>
                        )}
                      </div>
                      {publicModels && linked(provider.id) && publicCatalogOrigin(provider) && (
                        <PublicProviderModels
                          provider={provider}
                          control={publicModels}
                          active={reviewing?.id === provider.id}
                          activate={() => setReviewing(provider)}
                          onHidden={model => onViewModels?.(provider.id, query, model.id)}
                          visible={() => search.current?.value === query}
                        />
                      )}
                      {!environmentOnly(provider) && profiles?.groups.has(provider.id) && (
                        <ProviderProfiles control={profiles} provider={provider} name={name(provider)}
                          visible={() => search.current?.value === query}
                          onRefresh={() => {
                            search.current?.focus();
                            profiles.refresh();
                          }} />
                      )}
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
                    <div key={provider.id} className="settings-provider-row" role="listitem" data-provider={provider.id}
                      tabIndex={-1} data-bundled-provider={provider.custom === false ? provider.id : undefined}
                      onKeyDown={providerRowTab}>
                      <ProviderMark provider={provider} />
                      <div className="settings-provider-copy">
                        <div className="settings-provider-name-line">
                          <span className="settings-provider-name">{name(provider)}</span>
                          {provider.custom && <Badge>Custom</Badge>}
                        </div>
                        <div className="muted settings-provider-desc">
                          {providerBlurb(provider)} · {providerModelCount(provider)}
                        </div>
                        {modelHint(provider)}
                        {(!provider.key_required || missingEnvironment(provider)) && (
                          <div className="muted settings-provider-desc">
                            {providerKeySourceLabel(provider)}
                          </div>
                        )}
                      </div>
                      {!missingEnvironment(provider) && <button
                        type="button"
                        className="button"
                        onClick={() => openProvider(provider)}
                        disabled={!canChangeSetup || loading || !!error}
                        aria-label={`Connect ${provider.label} (${provider.id})`}
                        title={`Connect ${provider.label} in guided setup`}
                      >
                        <Plus size={13} aria-hidden="true" />
                        Connect
                      </button>}
                    </div>
                  ))}
                </div>
              )}
            </>
          )}
          <p className="settings-footnote">Keys are never shown.</p>
        </>
      )}
    </section>
  );
}

// ---------------------------------------------------------------------------
// Notifications (T10)
// ---------------------------------------------------------------------------

const NOTIFICATION_ROWS: ReadonlyArray<{
  key: 'notifyAgent' | 'notifyPermissions' | 'notifyQuestions' | 'notifyErrors';
  label: string;
  description: string;
}> = [
  {
    key: 'notifyAgent',
    label: 'Agent',
    description: 'When the agent finishes or needs attention.',
  },
  {
    key: 'notifyPermissions',
    label: 'Permissions',
    description: 'When permission is required.',
  },
  {
    key: 'notifyQuestions',
    label: 'Questions',
    description: 'When the agent asks a question.',
  },
  {
    key: 'notifyErrors',
    label: 'Errors',
    description: 'When an error occurs.',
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
  const pack = soundPackFor(preferences.soundPack);
  const volume = clampSoundVolume(preferences.soundVolume);
  const muted = volume === 0;
  // Pack Preview is an explicit audition of the master pack's Agent motif: it
  // ignores the per-event choices (so a pack can be heard even when Agent pins
  // another sound or None) but respects volume — at 0 the button is disabled
  // because playUiSound is a true mute.
  function previewSound() {
    playUiSound('agent', undefined, { pack: preferences.soundPack, volume });
  }
  // T99: per-row Preview auditions the event's currently selected motif
  // (master pack for “Use sound pack”, the pinned pack otherwise); None and
  // volume 0 are disabled because playback would be a true mute.
  function previewEvent(kind: SoundEventKind) {
    previewSoundForEvent(kind, preferences);
  }
  function changeSoundChoice(kind: SoundEventKind, value: string) {
    onChangePreferences({
      soundByEvent: { ...preferences.soundByEvent, [kind]: normalizeSoundChoice(value) },
    });
  }
  return (
    <section aria-labelledby="settings-notifications-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-notifications-title" className="settings-page-title">
            Notifications
          </h3>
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
            <strong>Notifications are blocked.</strong> Allow them in system settings, then retry.
            In-app sounds still work.
          </div>
          <button type="button" className="button" onClick={onRequestPermission}>
            Retry permission
          </button>
        </div>
      ) : permission === 'unsupported' ? (
        <div className="settings-notify-status is-warn" role="status">
          <div className="settings-notify-status-copy">
            <strong>Notifications aren&apos;t available here.</strong> Toggles still save;
            in-app sounds work.
          </div>
        </div>
      ) : permission === 'granted' ? (
        <div className="settings-notify-status is-ok" role="status">
          <div className="settings-notify-status-copy">
            <strong>Permission granted.</strong> Shown only when unfocused or hidden; app name,
            event and a short title or tool label — never prompts or keys.
          </div>
        </div>
      ) : (
        <div className="settings-notify-status" role="status">
          <div className="settings-notify-status-copy">
            <strong>Permission is requested when enabled.</strong> Shown only when unfocused or
            hidden; never prompts or keys.
          </div>
        </div>
      )}

      <h4 className="settings-section-heading">Sound effects</h4>
      <p className="muted sound-events-note" id="sound-events-note">
        Choose a chime for each event. “Use sound pack” follows the Sound pack below (currently{' '}
        {pack.label}).
      </p>
      <div
        className="card settings-pref-card"
        role="group"
        aria-label="Sound effects"
        aria-describedby="sound-events-note"
      >
        {SOUND_EVENT_ROWS.map((row) => {
          const choice = normalizeSoundChoice(preferences.soundByEvent[row.kind]);
          const silent = choice === 'none';
          return (
            <Row key={row.kind} title={row.label} description={row.description}>
              <div className="sound-event-control" data-sound-kind={row.kind}>
                <select
                  className="settings-select sound-event-select"
                  aria-label={`Sound for ${row.label}`}
                  value={choice}
                  onChange={(event) => changeSoundChoice(row.kind, event.target.value)}
                >
                  {SOUND_CHOICE_OPTIONS.map((option) => (
                    <option key={option.id} value={option.id}>
                      {soundChoiceLabel(option.id, preferences.soundPack)}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  className="button sound-preview-button sound-event-preview"
                  onClick={() => previewEvent(row.kind)}
                  disabled={silent || muted}
                  aria-label={`Preview ${row.label} sound`}
                  aria-describedby="sound-events-hint"
                  title={
                    silent
                      ? `${row.label} is set to None — choose a chime to preview.`
                      : muted
                        ? 'Volume is 0 — raise it to preview.'
                        : `Preview the ${row.label} chime for this event.`
                  }
                >
                  <Play size={11} aria-hidden="true" />
                  Preview
                </button>
              </div>
            </Row>
          );
        })}
        <Row title={SOUND_INTERFACE_ROW.label} description={SOUND_INTERFACE_ROW.description}>
          <ToggleSwitch
            checked={preferences.soundInterface}
            onChange={(next) => onChangePreferences({ soundInterface: next })}
            label={`Sound effect: ${SOUND_INTERFACE_ROW.label}`}
          />
        </Row>
      </div>
      <p className="muted sound-events-hint" id="sound-events-hint">
        Preview is off for None or at 0 volume. Interface chimes follow the master pack.
      </p>

      <h4 className="settings-section-heading">Sound pack</h4>
      <div className="card settings-pref-card" role="group" aria-label="Sound pack and volume">
        <Row title="Sound pack" description={pack.description}>
          <select
            className="settings-select"
            aria-label="Sound pack"
            value={preferences.soundPack}
            onChange={(event) =>
              onChangePreferences({ soundPack: event.target.value as SoundPackId })
            }
          >
            {SOUND_PACKS.map((entry) => (
              <option key={entry.id} value={entry.id}>
                {entry.label}
              </option>
            ))}
          </select>
        </Row>
        <Row title="Volume" description="Master level for all chimes. 0 mutes.">
          <div className="sound-volume-control">
            <input
              type="range"
              className="sound-volume-slider"
              min={0}
              max={100}
              step={5}
              value={volume}
              aria-label="Sound volume"
              aria-valuetext={soundVolumeLabel(volume)}
              onChange={(event) =>
                onChangePreferences({ soundVolume: clampSoundVolume(Number(event.target.value)) })
              }
            />
            <span className="sound-volume-value" aria-hidden="true">
              {soundVolumeLabel(volume)}
            </span>
            <button
              type="button"
              className="button sound-preview-button"
              onClick={previewSound}
              disabled={volume === 0}
              aria-label="Preview sound pack"
              title="Preview the Agent chime with this pack and volume."
            >
              <Play size={11} aria-hidden="true" />
              Preview
            </button>
          </div>
        </Row>
      </div>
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
  onInspectDiagnostics,
  onRequestInstall,
  onCancelInstall,
  onConfirmInstall,
}: {
  appVersion: string | null;
  update: UpdateState;
  busy: boolean;
  locked: boolean;
  onCheckUpdates: () => void;
  onInspectDiagnostics: (anchor: HTMLElement) => void;
  onRequestInstall: () => void;
  onCancelInstall: () => void;
  onConfirmInstall: (acknowledged: boolean) => void;
}) {
  const version = versionLabel(appVersion);
  const startup = useStartupCheckPreference();
  const highlights = useHighlightPreference(appVersion);
  const highlightHint = useId();
  const highlightLabel = 'Show what’s new after updates';
  const startupHint = useId();
  const startupLabel = 'Check for updates at startup';
  const links = [
    { label: 'GitHub', url: REPO_URL },
    { label: 'Releases', url: RELEASES_URL },
    { label: 'README', url: README_URL },
    { label: 'MIT License', url: LICENSE_URL },
  ];
  return (
    <section aria-labelledby="settings-about-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-about-title" className="settings-page-title">
            About
          </h3>
        </div>
      </div>

      <div className="card settings-about-card">
        <div className="card-body stack-md">
          <div className="settings-about-brand">
            <img src="/app-icon.png" width={38} height={38} alt="" className="settings-about-icon" />
            <div>
              <div className="settings-about-name">TruongCode</div>
              <div className="muted settings-about-tagline">
                Local-first coding workbench.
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
        </div>
      </div>

      <InstalledHighlights version={appVersion} />

      <SectionTitle>Updates</SectionTitle>
      <UpdateSettingsCard
        appVersion={appVersion}
        update={update}
        busy={busy}
        onCheck={onCheckUpdates}
        onRequestInstall={onRequestInstall}
        onCancelInstall={onCancelInstall}
        onConfirmInstall={onConfirmInstall}
      >
        {startup.supported && (
          <Row title={startupLabel} descriptionId={startupHint}
            description="Check GitHub Releases once when TruongCode opens on this device. You choose when to download and install.">
            <ToggleSwitch checked={startup.enabled} disabled={locked} onChange={startup.change}
              label={startupLabel} descriptionId={startupHint} />
          </Row>
        )}
        {highlights.supported && (
          <Row title={highlightLabel} descriptionId={highlightHint}
            description="Offer a link to the installed release notes once after an upgrade. Works offline.">
            <ToggleSwitch checked={highlights.enabled} disabled={locked} onChange={highlights.change}
              label={highlightLabel} descriptionId={highlightHint} />
          </Row>
        )}
        {(startup.error || highlights.error) && <div role="alert" className="error-banner update-banner">
          Could not save this choice. Check that app storage is available and try again.
        </div>}
      </UpdateSettingsCard>
      {locked && (
        <p className="muted settings-footnote">
          Update installing — locked until relaunch.
        </p>
      )}
      <SectionTitle>Diagnostics</SectionTitle>
      <div className="card">
        <Row title="Local capture"
          description="Inspect, copy or save a snapshot of runtime counts and capabilities. Open a saved capture here to review it offline.">
          <button type="button" className="button" disabled={locked}
            onClick={(event) => onInspectDiagnostics(event.currentTarget)}>
            Inspect diagnostics
          </button>
        </Row>
      </div>
    </section>
  );
}
