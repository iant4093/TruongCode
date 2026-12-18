// @vitest-environment jsdom
// T63 DOM-level coverage: staged resize metadata in the composer strip and
// the `Sending image…` optimistic state on an image-bearing turn.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { Composer } from '../components/Composer';
import { TurnCard } from '../components/TurnCard';
import { beginOptimisticTurn, initialState } from '../lib/workbench';
import { imageDataUrl, type ImageOptimizationInfo, type PendingImage, type PendingAttachment } from '../lib/attachments';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const noop = () => {};

const PNG_B64 = btoa(String.fromCharCode(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 1));
const WEBP_B64 = btoa(String.fromCharCode(0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x45, 0x42, 0x50, 1, 2, 3, 4));

const OPTIMIZATION: ImageOptimizationInfo = {
  originalWidth: 3024,
  originalHeight: 4032,
  originalBytes: 2_837_926,
  originalMediaType: 'image/png',
  width: 1536,
  height: 2048,
};

function composerImage(overrides: Partial<PendingImage> = {}): PendingImage {
  return {
    id: 'img-1',
    media_type: 'image/webp',
    name: 'IMG_4032x3024.png',
    size: 139_632,
    data: WEBP_B64,
    previewUrl: imageDataUrl('image/webp', WEBP_B64),
    optimization: OPTIMIZATION,
    ...overrides,
  };
}

function renderComposer(root: Root, images: PendingAttachment[]): void {
  act(() => {
    root.render(
      createElement(Composer, {
        value: 'What is in this screenshot?',
        onChange: noop,
        busy: false,
        cancelling: false,
        statusText: '',
        canSend: true,
        locked: false,
        focusSignal: 0,
        mode: 'build',
        accessMode: 'ask',
        onAccessMode: noop,
        modelId: 'test-model',
        models: [],
        modelBusy: false,
        modelPickerOpen: false,
        onOpenModelPicker: noop,
        historyCount: 0,
        historyCursor: null,
        historySignal: 0,
        onHistoryNavigate: noop,
        reasoningEffort: null,
        reasoningVariants: [],
        reasoningPending: false,
        onReasoningEffort: noop,
        workspacePath: '/work/demo',
        projectMenuOpen: false,
        projectDisabled: false,
        onOpenProjectMenu: noop,
        worktreeLabel: 'Worktrees',
        worktreeTitle: '',
        worktreeActive: false,
        worktreeMenuOpen: false,
        worktreeDisabled: false,
        onOpenWorktreeMenu: noop,
        commands: [],
        files: [],
        skills: [],
        sessions: [],
        onCommand: noop,
        onAttachError: noop,
        onSend: noop,
        onQueue: noop,
        onSteer: noop,
        queuedCount: 0,
        onCancel: noop,
        attachments: images,
        onAttachmentsChange: noop,
        quotes: [],
        onRemoveQuote: noop,
        onClearQuotes: noop,
        mcpPromptHint: null,
      }),
    );
  });
}

describe('T63 composer staged-image metadata', () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  it('shows the resize note + full tooltip for an optimized image', () => {
    renderComposer(root, [composerImage()]);
    const note = container.querySelector('[data-testid="composer-attachment-note"]');
    expect(note).not.toBeNull();
    expect(note?.textContent).toBe('Resized 3024×4032 → 1536×2048');
    expect(note?.getAttribute('title')).toBe(
      'Resized 3024×4032 → 1536×2048 · 2.7 MB → 136 KB (WebP)',
    );
    // The visible size is the final (staged) size, and the name is preserved.
    expect(container.querySelector('.composer-attachment-size')?.textContent).toBe('136 KB');
    expect(container.querySelector('.composer-attachment-name')?.textContent).toBe(
      'IMG_4032x3024.png',
    );
    expect(container.querySelector('.composer-attachment-thumb')?.getAttribute('src')).toBe(
      `data:image/webp;base64,${WEBP_B64}`,
    );
  });

  it('stages a PDF chip with a remove button and never renders file bytes', () => {
    const data = btoa('%PDF-1.7');
    renderComposer(root, [{ id: 'a', name: 'notes.pdf', media_type: 'application/pdf', data, size: 8 }]);
    expect(container.querySelector('[data-testid=composer-document]')?.textContent).toContain('notes.pdf');
    expect(container.querySelector('[aria-label="Remove notes.pdf"]')).not.toBeNull();
    expect(container.innerHTML).not.toContain(data);
  });

  it('shows no resize note for a small byte-identical image', () => {
    renderComposer(root, [
      composerImage({ media_type: 'image/png', data: PNG_B64, size: 2357, optimization: undefined }),
    ]);
    expect(container.querySelector('[data-testid="composer-attachment-note"]')).toBeNull();
    expect(container.querySelector('.composer-attachment-size')?.textContent).toBe('2.3 KB');
  });
});

describe('T63 TurnCard sending state', () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  function renderTurn(
    turn: ReturnType<typeof beginOptimisticTurn>['turns'][number],
    sendingImage: boolean,
  ): void {
    act(() => {
      root.render(
        createElement(TurnCard, {
          turn,
          selectedCallId: null,
          onSelectTool: noop,
          onForkHere: noop,
          onRewindHere: noop,
          sessionLinks: new Map(),
          onOpenSessionLink: noop,
          onQuote: noop,
          sendingImage,
        }),
      );
    });
  }

  it('shows Sending image… only while an image send is in flight, then the token wait', () => {
    const board = beginOptimisticTurn(initialState(), 'What is in this screenshot?', 1000, [
      { media_type: 'image/webp', name: 'IMG_4032x3024.png', data: WEBP_B64 },
    ]);
    const turn = board.turns[0];
    expect(turn.status).toBe('streaming');

    renderTurn(turn, true);
    const sending = container.querySelector('[data-testid="image-sending"]');
    expect(sending).not.toBeNull();
    expect(sending?.textContent).toContain('Sending image…');
    expect(container.textContent).not.toContain('Waiting for the first token');
    // The optimistic bubble + image thumbnail are already on screen.
    expect(container.querySelector('.turn-bubble.has-images')).not.toBeNull();
    expect(container.querySelector('[data-testid="turn-attachment"]')).not.toBeNull();
    expect(container.textContent).toContain('What is in this screenshot?');

    renderTurn(turn, false);
    expect(container.querySelector('[data-testid="image-sending"]')).toBeNull();
    expect(container.textContent).toContain('Waiting for the first token');
  });

  it('renders a PDF-only request with an accessible chip during send', () => {
    const data = btoa('%PDF-1.7');
    const turn = beginOptimisticTurn(initialState(), '', 1000, [
      { media_type: 'application/pdf', name: '/sensitive/path/notes.pdf', data },
    ]).turns[0];
    renderTurn(turn, true);
    expect(container.querySelector('[data-testid=turn-document]')?.textContent).toContain('notes.pdf');
    expect(container.textContent).toContain('Sending attachments');
    expect(container.innerHTML).not.toContain(data);
    expect(container.innerHTML).not.toContain('/sensitive/path/');
    expect(container.querySelector('.turn-attachments img')).toBeNull();
  });

  it('keeps Waiting for the first token… for a text-only send', () => {
    const board = beginOptimisticTurn(initialState(), 'Hello there', 1000);
    renderTurn(board.turns[0], true);
    expect(container.querySelector('[data-testid="image-sending"]')).toBeNull();
    expect(container.textContent).toContain('Waiting for the first token');
  });
});

