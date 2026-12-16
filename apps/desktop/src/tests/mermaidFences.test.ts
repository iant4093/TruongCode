// T104: pure Markdown fence splitter tests — multiple Mermaid blocks, mixed
// code, unclosed fences, indentation/tilde rules, exact source preservation
// and escaping (diagram text never becomes HTML).
import { describe, expect, it } from 'vitest';
import {
  hasMermaidFence,
  isMermaidFenceInfo,
  splitMermaidFences,
} from '../lib/mermaidFences';

describe('T104 Mermaid fence detection', () => {
  it('recognizes mermaid info strings but not lookalikes', () => {
    for (const info of ['mermaid', 'Mermaid', ' mermaid ', 'mermaid title="Flow"', '{.mermaid}', '{mermaid}']) {
      expect(isMermaidFenceInfo(info), info).toBe(true);
    }
    for (const info of ['', 'mermaidx', 'notmermaid', 'js', 'markdown mermaid', 'mmd']) {
      expect(isMermaidFenceInfo(info), info).toBe(false);
    }
  });

  it('returns an empty list for an empty source and one Markdown segment otherwise', () => {
    expect(splitMermaidFences('')).toEqual([]);
    const source = '# Title\n\nJust **text** and `code`.\n';
    expect(splitMermaidFences(source)).toEqual([{ kind: 'markdown', text: source }]);
    expect(hasMermaidFence(source)).toBe(false);
  });
});

describe('T104 Mermaid fence splitting', () => {
  it('splits one fence with intro and outro Markdown kept verbatim', () => {
    const source = [
      '# Flow',
      '',
      'Before the diagram.',
      '',
      '```mermaid',
      'flowchart TD',
      '  A[Start] --> B{Ready?}',
      '  B -->|Yes| C[Done]',
      '```',
      '',
      'After the diagram.',
      '',
    ].join('\n');
    const segments = splitMermaidFences(source);
    expect(segments).toEqual([
      { kind: 'markdown', text: '# Flow\n\nBefore the diagram.\n\n' },
      {
        kind: 'mermaid',
        code: 'flowchart TD\n  A[Start] --> B{Ready?}\n  B -->|Yes| C[Done]',
        closed: true,
      },
      { kind: 'markdown', text: '\nAfter the diagram.\n' },
    ]);
    expect(hasMermaidFence(source)).toBe(true);
  });

  it('splits multiple diagrams and preserves every Markdown chunk', () => {
    const source = [
      '## One',
      '',
      '```mermaid',
      'sequenceDiagram',
      '  Alice->>Bob: Hi',
      '```',
      '',
      'Middle **prose**.',
      '',
      '```mermaid',
      'classDiagram',
      '  class Animal',
      '```',
      '',
      'End.',
    ].join('\n');
    const segments = splitMermaidFences(source);
    expect(segments.map((segment) => segment.kind)).toEqual([
      'markdown',
      'mermaid',
      'markdown',
      'mermaid',
      'markdown',
    ]);
    const diagrams = segments.filter((segment) => segment.kind === 'mermaid');
    expect(diagrams).toEqual([
      { kind: 'mermaid', code: 'sequenceDiagram\n  Alice->>Bob: Hi', closed: true },
      { kind: 'mermaid', code: 'classDiagram\n  class Animal', closed: true },
    ]);
    const markdown = segments
      .filter((segment) => segment.kind === 'markdown')
      .map((segment) => segment.text)
      .join('');
    expect(markdown).toBe(
      '## One\n\n\nMiddle **prose**.\n\n\nEnd.',
    );
  });

  it('leaves non-Mermaid fences (including nested ```mermaid text) as Markdown', () => {
    const source = [
      '```markdown',
      'Example:',
      '```mermaid',
      'flowchart TD',
      '  A --> B',
      '```',
      '```',
      '',
      '```ts',
      'const fence = "```mermaid";',
      '```',
    ].join('\n');
    // The outer ```markdown fence closes at the first bare ``` line, so the
    // inner ```mermaid line is *inside* the outer fence and must not split.
    expect(splitMermaidFences(source)).toEqual([{ kind: 'markdown', text: source }]);
    expect(hasMermaidFence(source)).toBe(false);
  });

  it('does not split a mermaid line inside a tildes fence or a shorter fence', () => {
    const tildes = '~~~text\n```mermaid\nflowchart TD\n```\n~~~\n';
    expect(splitMermaidFences(tildes)).toEqual([{ kind: 'markdown', text: tildes }]);

    const fourBackticks = '````markdown\n```mermaid\nflowchart TD\n```\n````\n';
    expect(splitMermaidFences(fourBackticks)).toEqual([
      { kind: 'markdown', text: fourBackticks },
    ]);
  });

  it('treats an unclosed Mermaid fence as a diagram running to EOF', () => {
    const source = '# Draft\n\n```mermaid\nflowchart TD\n  A --> B\n  B --> C\n';
    expect(splitMermaidFences(source)).toEqual([
      { kind: 'markdown', text: '# Draft\n\n' },
      { kind: 'mermaid', code: 'flowchart TD\n  A --> B\n  B --> C', closed: false },
    ]);
    // Without a trailing newline the last content line is still exact.
    expect(splitMermaidFences('```mermaid\nsequenceDiagram\n  A->>B: x')).toEqual([
      { kind: 'mermaid', code: 'sequenceDiagram\n  A->>B: x', closed: false },
    ]);
  });

  it('leaves an unclosed non-Mermaid fence as Markdown', () => {
    const source = '```mermaidx\nflowchart TD\n  A --> B\n';
    expect(splitMermaidFences(source)).toEqual([{ kind: 'markdown', text: source }]);
    expect(hasMermaidFence(source)).toBe(false);
  });

  it('requires a matching closing fence character and length', () => {
    // A tilde line cannot close a backtick fence: the fence stays unclosed and
    // the rest is Mermaid source (raw fallback if Mermaid rejects it).
    const source = '```mermaid\nflowchart TD\n~~~\n  A --> B';
    expect(splitMermaidFences(source)).toEqual([
      { kind: 'mermaid', code: 'flowchart TD\n~~~\n  A --> B', closed: false },
    ]);
    // A longer same-character fence closes it.
    const closed = '```mermaid\nflowchart TD\n  A --> B\n````\nafter\n';
    expect(splitMermaidFences(closed)).toEqual([
      { kind: 'mermaid', code: 'flowchart TD\n  A --> B', closed: true },
      { kind: 'markdown', text: 'after\n' },
    ]);
  });

  it('supports tilde fences, 1–3 space indentation and dedents content', () => {
    expect(splitMermaidFences('~~~mermaid\nflowchart TD\n  A --> B\n~~~\nAfter')).toEqual([
      { kind: 'mermaid', code: 'flowchart TD\n  A --> B', closed: true },
      { kind: 'markdown', text: 'After' },
    ]);
    const indented = '  ```mermaid\n  flowchart TD\n    A --> B\n  ```\nAfter';
    expect(splitMermaidFences(indented)).toEqual([
      { kind: 'mermaid', code: 'flowchart TD\n  A --> B', closed: true },
      { kind: 'markdown', text: 'After' },
    ]);
    // Four spaces is an indented code block, not a fence.
    const fourSpaces = '    ```mermaid\n    flowchart TD\n    ```\n';
    expect(splitMermaidFences(fourSpaces)).toEqual([{ kind: 'markdown', text: fourSpaces }]);
  });

  it('keeps internal blank lines and CRLF content exact, normalizing line endings to \\n', () => {
    const source = 'Intro\r\n```mermaid\r\nflowchart TD\r\n\r\n  A --> B\r\n```\r\nOutro\r\n';
    expect(splitMermaidFences(source)).toEqual([
      { kind: 'markdown', text: 'Intro\r\n' },
      { kind: 'mermaid', code: 'flowchart TD\n\n  A --> B', closed: true },
      { kind: 'markdown', text: 'Outro\r\n' },
    ]);
  });

  it('supports an empty fence and one with only blank lines', () => {
    expect(splitMermaidFences('```mermaid\n```')).toEqual([
      { kind: 'mermaid', code: '', closed: true },
    ]);
    expect(splitMermaidFences('```mermaid\n\n```\n')).toEqual([
      { kind: 'mermaid', code: '', closed: true },
    ]);
  });

  it('keeps escaping-significant diagram text byte-for-byte (never HTML)', () => {
    const code = [
      'flowchart TD',
      '  A["<img src=x onerror=alert(1)>"] --> B["& \\"quotes\\" \'single\'"]',
      '  B --> C["</script><script>alert(2)</script>"]',
      '  C --> D[em—dash · 你好 · `tick`]',
      '  click A "javascript:alert(3)"',
    ].join('\n');
    const source = `Before\n\n\`\`\`mermaid\n${code}\n\`\`\`\n\nAfter`;
    const segments = splitMermaidFences(source);
    expect(segments).toHaveLength(3);
    const diagram = segments[1];
    expect(diagram?.kind).toBe('mermaid');
    if (diagram?.kind === 'mermaid') {
      expect(diagram.code).toBe(code);
      expect(diagram.closed).toBe(true);
    }
    // The splitter only splits: it never escapes or rewrites diagram text.
    expect(diagram?.kind === 'mermaid' ? diagram.code : '').toContain('<script>');
  });

  it('does not treat an opening backtick fence whose info contains a backtick as a fence', () => {
    const source = '```mermaid`bad\nflowchart TD\n```\n';
    expect(splitMermaidFences(source)).toEqual([{ kind: 'markdown', text: source }]);
  });

  it('handles fences inside blockquotes as ordinary Markdown (not top-level diagrams)', () => {
    const source = '> ```mermaid\n> flowchart TD\n>   A --> B\n> ```\n';
    expect(splitMermaidFences(source)).toEqual([{ kind: 'markdown', text: source }]);
  });
});

// T112: assistant prose uses the closed-only mode. An unfinished fence (still
// streaming or truncated output) must stay Markdown so marked renders it as a
// plain fenced code block instead of a diagram or an error card; T104's
// FileViewer default stays unchanged (unclosed → Mermaid run-to-EOF).
describe('T112 closed-only Mermaid fence splitting', () => {
  it('splits closed fences exactly like the default mode', () => {
    const source = [
      '# Flow',
      '',
      '```mermaid',
      'flowchart TD',
      '  A[Start] --> B[Done]',
      '```',
      '',
      'After.',
    ].join('\n');
    expect(splitMermaidFences(source, { requireClosed: true })).toEqual(splitMermaidFences(source));
    expect(hasMermaidFence(source, { requireClosed: true })).toBe(true);
  });

  it('keeps a lone unclosed Mermaid fence (and everything after it) as Markdown', () => {
    const source = '# Draft\n\n```mermaid\nflowchart TD\n  A --> B\n  B --> C\n';
    expect(splitMermaidFences(source, { requireClosed: true })).toEqual([
      { kind: 'markdown', text: source },
    ]);
    expect(hasMermaidFence(source, { requireClosed: true })).toBe(false);
    // The default T104 behaviour is unchanged.
    expect(splitMermaidFences(source)).toEqual([
      { kind: 'markdown', text: '# Draft\n\n' },
      { kind: 'mermaid', code: 'flowchart TD\n  A --> B\n  B --> C', closed: false },
    ]);
  });

  it('renders closed diagrams while leaving a later unclosed fence in the trailing Markdown', () => {
    const source = [
      'Intro',
      '',
      '```mermaid',
      'flowchart TD',
      '  A --> B',
      '```',
      '',
      'Between',
      '',
      '```mermaid',
      'flowchart TD',
      '  X --> Y',
      '',
    ].join('\n');
    expect(splitMermaidFences(source, { requireClosed: true })).toEqual([
      { kind: 'markdown', text: 'Intro\n\n' },
      { kind: 'mermaid', code: 'flowchart TD\n  A --> B', closed: true },
      { kind: 'markdown', text: '\nBetween\n\n```mermaid\nflowchart TD\n  X --> Y\n' },
    ]);
  });

  it('treats a tilde fence closed only by a matching tilde line, and a mismatched fence as unclosed', () => {
    const mismatched = '```mermaid\nflowchart TD\n~~~\n  A --> B\n';
    expect(splitMermaidFences(mismatched, { requireClosed: true })).toEqual([
      { kind: 'markdown', text: mismatched },
    ]);
    const closed = '~~~mermaid\nflowchart TD\n  A --> B\n~~~\nAfter';
    expect(splitMermaidFences(closed, { requireClosed: true })).toEqual([
      { kind: 'mermaid', code: 'flowchart TD\n  A --> B', closed: true },
      { kind: 'markdown', text: 'After' },
    ]);
  });

  it('still splits closed diagrams before an unclosed non-Mermaid fence', () => {
    const source = [
      '```mermaid',
      'flowchart TD',
      '  A --> B',
      '```',
      '',
      '```ts',
      'const x = 1;',
      '',
    ].join('\n');
    const segments = splitMermaidFences(source, { requireClosed: true });
    expect(segments).toEqual([
      { kind: 'mermaid', code: 'flowchart TD\n  A --> B', closed: true },
      { kind: 'markdown', text: '\n```ts\nconst x = 1;\n' },
    ]);
  });

  it('handles an unclosed empty opening fence and preserves escaping-significant source', () => {
    expect(splitMermaidFences('```mermaid\n', { requireClosed: true })).toEqual([
      { kind: 'markdown', text: '```mermaid\n' },
    ]);
    const source = '```mermaid\nflowchart TD\n  A["<img src=x onerror=alert(1)>"] --> B\n';
    const segments = splitMermaidFences(source, { requireClosed: true });
    expect(segments).toEqual([{ kind: 'markdown', text: source }]);
  });
});
