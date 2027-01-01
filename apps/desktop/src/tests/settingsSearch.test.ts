import { expect, it } from 'vitest';
import { paletteSettings, searchSettings } from '../lib/settingsSearch';

it('finds the three global role defaults by project override and model name', () => {
  for (const label of ['Title generation model', 'Explore subagent model', 'General subagent model']) {
    const hit = { group: 'Models', tab: 'models', label };
    expect(searchSettings('project override model').flat()).toContainEqual(hit);
    expect(paletteSettings('settings global ' + label)).toEqual([hit]);
    expect(searchSettings('project override model', false, 'side')).toEqual([]);
  }
});

it('routes model and provider intent to its real control without indexing account values', () => {
  for (const [query, label] of [
    ['add model', 'Find models'], ['public catalog', 'Find models'], ['Find models', 'Find models'],
    ['custom model', 'Custom provider'], ['LiteLLM', 'Custom provider'], ['custom provider', 'Custom provider'],
    ['default model', 'Change setup'], ['change setup', 'Change setup'], ['search providers', 'Search providers'],
    ['OpenRouter', 'OpenRouter'], ['Vercel AI Gateway', 'Vercel AI Gateway'], ['vercel add model', 'Vercel AI Gateway'],
    ['OpenAI', 'OpenAI'], ['Anthropic', 'Anthropic'], ['Google', 'Google'], ['OpenCode', 'OpenCode'],
    ['DeepSeek', 'DeepSeek'], ['xAI', 'xAI'], ['Groq', 'Groq'], ['Cerebras', 'Cerebras'], ['Meta', 'Meta'],
    ['Mistral AI', 'Mistral'], ['TogetherAI', 'Together AI'], ['Fireworks AI', 'Fireworks AI'],
    ['project agents', 'Agents'], ['global agents', 'Agents'],
  ]) {
    const hit = { tab: label === 'Agents' ? 'agents' : 'providers', group: label === 'Agents' ? 'Agents' : 'Providers', label };
    expect(searchSettings(query).flat()[0], query).toEqual(hit);
    expect(paletteSettings('settings ' + query)[0], query).toEqual(hit);
    expect(searchSettings(query, false, 'side'), query).toEqual([]);
  }
  expect(paletteSettings('settings default model')).toContainEqual(expect.objectContaining({ label: 'Choose OpenCode config' }));
  for (const term of ['unknown-company-router', 'my-private-account']) {
    expect(searchSettings(term)).toEqual([]);
    expect(paletteSettings(term)).toEqual([]);
  }
});

it('finds empty Enter queue review independently from queued follow-up behavior', () => {
  const hit = { group: 'Preferences', tab: 'preferences', label: 'Review queued prompt with Enter' };
  expect(searchSettings('empty enter steer').flat()).toEqual([hit]);
  expect(paletteSettings('settings queued enter')).toContainEqual(hit);
  expect(searchSettings('follow-up behavior')[0][0].label).toBe('Follow-up behavior');
});

it('finds the Inbox attention control by request and unread terms from either settings surface', () => {
  const hit = { group: 'Preferences', tab: 'preferences', label: 'Needs attention' };
  for (const query of ['needs attention', 'inbox unread', 'approvals questions', 'permission requests']) {
    expect(searchSettings(query).flat()).toContainEqual(hit);
    expect(paletteSettings('settings ' + query)).toContainEqual(hit);
    expect(searchSettings(query, false, 'inbox').flat()).toContainEqual({ ...hit, group: 'Layout' });
  }
});

it('indexes only the three display panels and hides Sidebar in the top layout', () => {
  const display = (query: string) => searchSettings(query, false, 'side').flat();
  expect(display('layout').map(hit => [hit.group, hit.label])).toEqual([
    ['Layout', 'Interface layout'], ['Layout', 'Sidebar'], ['Layout', 'Needs attention'],
    ['Layout', 'Remember panels per chat'],
  ]);
  expect(display('timeline').map(hit => hit.label)).toEqual([
    'Timeline detail', 'Timeline width', 'High readability', 'Turn tokens', 'Wrap code blocks',
    'Wrap file lines', 'Wrap prose lines', 'Collapse long messages', 'Find previews',
    'Scroll to bottom on send', 'Remember reading position',
  ]);
  for (const term of ['high readability', 'larger text', 'prose spacing']) {
    const hit = { group: 'Timeline', tab: 'timeline', label: 'High readability' };
    expect(display(term)).toEqual([hit]);
    expect(paletteSettings(term)).toEqual([hit]);
  }
  expect(display('appearance').map(hit => hit.label)).toEqual([
    'Color scheme', 'Theme preset', 'UI Font', 'Code Font', 'Text rendering',
    'Zoom', 'Pinch and wheel zoom', 'Reduce motion', 'Screen reader',
  ]);
  expect(display('timeline width')[0].label).toBe('Timeline width');
  expect(display('Ｃｏｄｅ ｆｏｎｔ')[0].label).toBe('Code Font');
  for (const query of ['credential', 'shortcut', 'terminal', 'mcp', 'editor cursor', 'snooze', 'tray', 'secrets']) {
    expect(display(query)).toEqual([]);
  }
  expect(searchSettings('sidebar', false, 'inbox').flat()[0].group).toBe('Layout');
  expect(searchSettings('sidebar', false, 'top')).toEqual([]);
  expect(searchSettings('sidebar').flat()[0].group).toBe('Preferences');
});

it('finds installed language formatters through both settings and the command palette', () => {
  const hit = { group: 'Preferences', tab: 'preferences', label: 'Format on edit' };
  for (const program of ['clang-format', 'ktlint', 'terraform', 'ocamlformat', 'nixfmt', 'oxfmt']) {
    expect(searchSettings(program).flat()).toEqual([hit]);
    expect(paletteSettings('settings ' + program)).toContainEqual(hit);
  }
});

it('finds the remote display request from Settings and quick switch', () => {
  const server = { tab: 'server', label: 'Server', group: 'Server' };
  for (const query of ['keep screen active', 'remote control', 'pairing sleep', 'display awake']) {
    expect(searchSettings(query).flat()).toContainEqual(server);
    expect(paletteSettings('settings ' + query)).toContainEqual(server);
  }
});

it('points gesture searches to the zoom toggle in Appearance', () => {
  const item = { tab: 'appearance', group: 'Appearance', label: 'Pinch and wheel zoom' };
  for (const query of ['pinch zoom', 'ctrl wheel', 'trackpad', 'touchpad zoom']) {
    expect(searchSettings(query).flat()).toContainEqual(item);
    expect(paletteSettings('settings ' + query)).toContainEqual(item);
  }
});
