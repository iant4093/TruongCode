import { SETTINGS_TABS, type SettingsTabId } from './settings';
import { foldSearchText, literalAccents } from './textSearch';
import type { InterfaceLayout } from './preferences';
import { detectMacPlatform } from './keymap';
import { isWindowsPlatform, trayAvailable } from './tray';
import { providerLabel } from './view';

// Only static labels are searchable. Never include the DOM contents, user
// configuration, project names or values from the Secrets panel in the index.
type Section = readonly [label: string, keywords: string];
// Only the shipped catalog. The live provider list can include private names.
const bundled = new Map([
  ['anthropic', 'claude'], ['opencode', 'open code'], ['openai', 'open ai gpt'], ['google', 'gemini'],
  ['openrouter', 'open router'], ['meta', 'muse'], ['deepseek', 'deep seek'], ['xai', 'grok'],
  ['groq', ''], ['mistral', 'ai'], ['togetherai', ''], ['fireworks', ''], ['cerebras', ''], ['vercel', ''],
].map(([id, aliases]) => [providerLabel(id), { id, aliases }]));
const sections: Record<SettingsTabId, readonly Section[]> = {
  preferences: [
    ['Interface layout', 'side tabs top tabs inbox navigation'],
    ['Sidebar', 'visible toggle navigation'],
    ['Needs attention', 'inbox only approvals permissions questions requests unread messages chats recent working pinned'],
    ['Close to tray', 'windows minimize hide background taskbar notification area'],
    ['Snooze tabs', 'temporarily close return later wake tomorrow morning snoozed tabs'],
    ['Default external editor', 'open in automatic IDE VS Code vscode cursor zed sublime text'],
    ['Remember panels per chat', 'shared side panel right dock files review separate sessions tabs restore'],
    ['Follow-up behavior', 'composer steer queue follow up messages'],
    ['Review queued prompt with Enter', 'empty composer steer follow up return keyboard confirm'],
    ['Kept drafts', 'saved text retained copies composer local storage restore recovery previous chat free slots remove'],
    ['Submit question answers with', 'enter keyboard return shortcut'],
    ['Spellcheck', 'spelling editor'],
    ['Language server navigation', 'lsp tool language servers editor files outline symbols go to definition source project trusted routes extensions'],
    ['Format on edit', 'formatter auto format after changes rustfmt prettier gofmt ruff black biome clang-format shfmt stylua zig oxfmt mix ktlint dart htmlbeautifier ocamlformat terraform latexindent gleam nixfmt ormolu cljfmt dfmt'],
    ['OpenAI classifications', 'decisions gpt-6 luna classify tool billed permission'],
    ['Google classifications', 'google_decisions Gemini Decision 2 1 classify tool billed permission subagent'],
    ['Anthropic thinking titles', 'adaptive thinking progress summaries reasoning effort beta messages'],
    ['Claude progress updates', 'anthropic_thinking_updates direct adaptive effort summaries notes messages beta Fable 5 5.1 5.2 Mythos Opus 5.5 5.6 Sonnet'],
    ['OpenAI Responses WebSocket', 'direct connection reuse transport streaming gateway HTTP'],
    ['Concise OpenAI responses', 'openai_concise_responses shorter answers text verbosity length brevity direct GPT'],
    ['MCP App previews', 'mcp apps app views trusted server desktop resources sandbox tools network'],
    ['Chat handoffs', 'session control desktop agent chats workspace prompt steer interrupt rename move chat worker history reset title changes confirmation managed worktrees list create creation remove removal checkout branch Git'],
    ['Local artifacts', 'agent versioned files saved outputs library creation storage'],
    ['Auto-accept permissions by default', 'approval access allow edits'],
    ['Background shells', 'auto resume when command finishes bash'],
    ['Web search', 'tavily exa api key default provider keyless'],
    ['Test search', 'query check latency fallback web'],
    ['Sources', 'web pages search results opened webfetch links citations agent reply transcript'],
    ['Terminal shell', 'zsh bash git bash gitbash wsl linux distribution windows command prompt pwsh powershell executable path'],
    ['Command marks', 'terminal windows shell integration powershell pwsh cmd git bash gitbash wsl linux prompt navigation jump status duration osc 133'],
    ['Terminal font size', 'text zoom'],
    ['Font family', 'terminal typography typeface'],
    ['Line height', 'terminal spacing'],
    ['Cursor style', 'terminal block bar underline'],
    ['Cursor blink', 'terminal blinking'],
    ['Option as Meta', 'terminal macos alt shell keyboard layout accents symbols dead keys'],
    ['Paste with Ctrl+V', 'terminal clipboard windows control v shell quoted insert shortcut'],
    ['Color palette', 'terminal colours theme contrast'],
    ['Workspace', 'folder directory change setup open workspace'],
  ],
  timeline: [
    ['Timeline detail', 'everything detailed compact quiet messages only shell commands edits reasoning subagents tools notices progress grouped hidden collapsed output'],
    ['Timeline width', 'transcript chat column size narrow focused comfortable wide reading composer'],
    ['High readability', 'transcript chat larger text font spacing line length legibility typography prose numerals tables'],
    ['Turn tokens', 'usage per reply steps cache hit cached input output total counts'],
    ['Wrap code blocks', 'lines horizontal scroll long line wrapping snippets markdown'],
    ['Wrap file lines', 'source viewer editor files horizontal scrolling long text word wrapping'],
    ['Wrap prose lines', 'markdown md mdx text txt readme document prose wrapping paragraphs rst asciidoc adoc'],
    ['Collapse long messages', 'fold user prompts requests read more expand show less'],
    ['Find previews', 'in session search match snippets hover transcript timeline'],
    ['Scroll to bottom on send', 'auto scroll submit jump latest follow stay in place'],
    ['Remember reading position', 'scroll history resume restore reopen transcript restart launch conversation'],
  ],
  appearance: [
    ['Color scheme', 'dark light system colour'],
    ['Theme preset', 'contrast colors colours dark light'],
    ['UI Font', 'interface typeface family'],
    ['Code Font', 'editor monospace typeface family'],
    ['Text rendering', 'display font smoothing macos kerning ligatures legibility geometric precision'],
    ['Zoom', 'size scale interface'],
    ['Pinch and wheel zoom', 'gesture ctrl control scroll trackpad touchpad magnify'],
    ['Reduce motion', 'animation accessibility'],
    ['Screen reader', 'accessibility voiceover narrator NVDA keyboard navigation spoken activity announcements'],
  ],
  notifications: [
    ['Desktop notifications', 'agent questions permissions errors system alerts'],
    ['Sound pack', 'chime audio interface preview'],
    ['Volume', 'chime audio mute sound'],
  ],
  shortcuts: [
    ['Shortcuts', 'keyboard keybindings chords remap reset hotkeys find by key filter'],
    ['Terminal leader', 'prefix shortcut key shell terminal sequence keyboard'],
  ],
  providers: [
    ['Providers', 'connect credentials api key setup switch saved accounts profiles environment override'],
    ['Find models', 'add model public catalog discovery gateway available connected search'],
    ['Custom provider', 'add custom model openai compatible server endpoint gateway litellm base url'],
    ['Change setup', 'choose set default model change provider api key'],
    ['Search providers', 'search provider models'],
    ...Array.from(bundled, ([label, { id, aliases }]) => [label, id + ' ' + aliases] as const),
  ],
  models: [
    ['Models', 'visibility hide show all model picker'],
    ['Choose OpenCode config', 'import open code settings global model preferences JSON JSONC compaction summaries default agent build plan'],
    ['Title generation model', 'automatic rename sessions global project override'],
    ['Conversation summaries', 'compaction summary model automatic background reserve buffer keep tokens context window threshold native OpenAI xAI Grok Responses'],
    ['Explore subagent model', 'read only research global project override'],
    ['General subagent model', 'build edit delegation global project override'],
    ['Custom agents', 'definitions roles'],
  ],
  commands: [['Commands', 'custom slash prompt templates markdown']],
  agents: [
    ['Agents', 'project global custom definitions tools temperature steps primary subagent roles'],
    ['Default agent for new chats', 'build plan read only global primary starting mode default_agent'],
  ],
  skills: [
    ['Skills', 'custom instructions markdown skill.md'],
    ['Compatible project skills', 'read only .agents/skills .claude/skills .opencode/skills nested standalone'],
  ],
  projects: [['Projects', 'folder recent workspace open remove directory edit rename display name label']],
  worktrees: [
    ['Worktrees', 'git branches checkout remove current last used new chats default destination'],
    ['New worktree', 'create git branch'],
    ['Startup script', 'setup commands worktree initialization'],
  ],
  about: [
    ['About', "version release license github what's new whats new changelog release notes highlights"],
    ['Updates', 'check for updates at startup install upgrade updater automatic launch github releases'],
    ['Diagnostics', 'inspect open save copy offline capture tcdiag troubleshooting runtime provider check key source'],
  ],
  server: [['Server', 'connection local runtime status remote control pairing keep screen active awake display sleep']],
  permissions: [
    ['Permissions', 'allow deny ask approval rules replace global patterns glob read edit bash shell webfetch browser mcp'],
    ['Saved project approvals', 'review forget remove revoke reset always allow remembered paid classifications'],
  ],
  mcp: [['MCP servers', 'model context protocol remote local stdio oauth resources tools import']],
  secrets: [['Secrets', 'api keys environment variables tokens global project workspace']],
};

function normalize(value: string, accents: boolean) {
  return foldSearchText(value, accents).replace(/[^\p{L}\p{N}\p{M}]+/gu, ' ').trim();
}

export interface SettingHit {
  tab: SettingsTabId;
  group: string;
  label: string;
}

// Display settings has its own three panels and no permission to open or
// inspect other sections. Only index labels rendered in that window.
const layoutLabels = new Set(['Interface layout', 'Sidebar', 'Needs attention', 'Remember panels per chat']);
const buildCatalog = (accents: boolean, display = false) => SETTINGS_TABS.flatMap(({ id, label: title }) => {
  const group = display && id === 'preferences' ? 'Layout' : title;
  const rows = !display || id === 'appearance' || id === 'timeline' ? sections[id]
    : id === 'preferences' ? sections[id].filter(([label]) => layoutLabels.has(label)) : [];
  return rows.map(([label, keywords]) => {
    const route = id === 'providers' ? bundled.get(label)?.id : undefined;
    const provider = route ? normalize(label + ' ' + keywords, accents) : '';
    const gateway = route === 'openrouter' || route === 'vercel';
    return {
      hit: { tab: id, group, label },
      fields: normalize([group, label, keywords, provider && 'connect api key models',
        gateway ? 'find add public catalog' : ''].join(' '), accents),
      name: normalize(label, accents),
      provider,
    };
  });
});

const folded = buildCatalog(false);
const accented = buildCatalog(true);
const displayFolded = buildCatalog(false, true);
const displayAccented = buildCatalog(true, true);

/** Keep each tab together and put exact label hits ahead of keyword hits. */
export function searchSettings(raw: string, showLanguageServers = false, displayLayout?: InterfaceLayout): SettingHit[][] {
  const accents = literalAccents(raw);
  const catalog = displayLayout ? (accents ? displayAccented : displayFolded) : (accents ? accented : folded);
  const query = normalize(raw, accents);
  if (!query) return [];
  const words = query.split(' ');
  const matches = catalog.filter(({ fields, hit, provider }) =>
    (!provider || words.some(word => word.length >= 3 && provider.includes(word))) &&
    (hit.label !== 'Sidebar' || displayLayout !== 'top') &&
    (hit.label !== 'Language server navigation' || showLanguageServers) &&
    (hit.label !== 'Option as Meta' || detectMacPlatform()) &&
    ((hit.label !== 'Paste with Ctrl+V' && hit.label !== 'Command marks') || isWindowsPlatform()) &&
    (hit.label !== 'Close to tray' || trayAvailable()) && words.every((word) => fields.includes(word)),
  );
  const rank = (name: string) => name === query ? 0 : name.startsWith(query) ? 1 : name.includes(query) ? 2 : 3;
  matches.sort((a, b) => rank(a.name) - rank(b.name));
  const groups = new Map<SettingsTabId, SettingHit[]>();
  for (const { hit } of matches) {
    const group = groups.get(hit.tab) ?? [];
    group.push(hit);
    groups.set(hit.tab, group);
  }
  return Array.from(groups.values());
}

/** The switcher offers up to five static pages or sections. Include the page
 * itself when its title matches, even if it has many individual controls. */
export function paletteSettings(raw: string, showLanguageServers = false): SettingHit[] {
  const accents = literalAccents(raw);
  const query = normalize(raw, accents).replace(/^settings /, '');
  if (!query) return [];
  const pages = SETTINGS_TABS
    .filter(({ label }) => normalize(label, accents).includes(query))
    .map(({ id, label }) => ({ tab: id, label, group: label }));
  const sections = searchSettings(query, showLanguageServers).flat().filter((section) =>
    !pages.some((page) => page.tab === section.tab && page.label === section.label));
  const rank = ({ label }: SettingHit) => {
    const name = normalize(label, accents);
    return name === query ? 0 : name.startsWith(query) ? 1 : name.includes(query) ? 2 : 3;
  };
  return [...pages, ...sections].sort((a, b) => rank(a) - rank(b)).slice(0, 5);
}

const displayTitles = new Map([
  ['Background shells', 'Auto-resume when a background shell finishes'],
  ['Workspace', 'Current workspace'],
  ['Shortcuts', 'Keyboard shortcuts'],
]);

export function providerSearchTarget(label: string) {
  return label === 'Find models' || label === 'Search providers' || bundled.has(label);
}

export function settingsTarget(panel: HTMLElement, label: string): HTMLElement {
  if (label === 'Change setup' || label === 'Custom provider') {
    const action = label === 'Custom provider' ? 'custom' : 'browse';
    const button = panel.querySelector<HTMLElement>('[data-setup-start="' + action + '"]');
    if (button) return button;
  }
  if (providerSearchTarget(label)) {
    const id = bundled.get(label)?.id;
    const row = id && panel.querySelector<HTMLElement>('[data-bundled-provider="' + id + '"]');
    const discovery = label === 'Find models' &&
      panel.querySelector<HTMLElement>('.settings-provider-models .provider-models-heading button');
    const target = row || discovery || panel.querySelector<HTMLElement>('input[aria-label="Search providers"]');
    if (target) return target;
  }
  const nodes = panel.querySelectorAll<HTMLElement>(
    '.section-title, .settings-pref-title, .settings-card-title, .settings-page-title, .settings-section-heading, [data-opencode-settings], [role="group"][aria-label], [data-shortcut-row="terminalLeader"]',
  );
  for (const node of nodes) {
    const title = (node.getAttribute('aria-label') ?? node.textContent)?.trim();
    if (title && (title === label || title === displayTitles.get(label))) {
      return node.closest<HTMLElement>('.settings-pref-row') ?? node;
    }
  }
  // Some controls depend on runtime availability, e.g. a Git workspace.
  return panel.querySelector<HTMLElement>('.settings-page-title, .section-title') ?? panel;
}
