// T36 pure helpers: turn-anchor resolution for message history actions, busy
// refusal gating, error/toast copy, and the exact rewind confirmation copy.
import { describe, expect, it } from 'vitest';
import type { TurnView } from '../lib/ledger';
import {
  FORKED_TOAST,
  FORK_BUSY_MESSAGE,
  REWIND_BUSY_MESSAGE,
  REWIND_CONFIRM,
  REWOUND_TOAST,
  forkFailureMessage,
  rewindBlocked,
  rewindFailureMessage,
  turnAnchorMessageId,
  turnAssistantAnchorMessageId,
} from '../lib/messageHistory';

type AnchorTurn = Pick<TurnView, 'request' | 'blocks' | 'tools'>;

function textBlock(messageId: string): TurnView['blocks'][number] {
  return {
    kind: 'text',
    id: `${messageId}:text:0`,
    seq: 0,
    messageId,
    text: 'answer',
  };
}

function tool(messageId: string | null): TurnView['tools'][number] {
  return {
    callId: 'call-1',
    messageId,
    name: 'read',
    arguments: null,
    argumentsText: 'null',
    status: 'completed',
    progress: '',
    output: '',
    isError: false,
    truncated: false,
    images: [],
    diff: null,
    durationMs: null,
    startedAt: null,
    finishedAt: null,
    seq: 0,
  };
}

function turn(overrides: Partial<AnchorTurn> = {}): AnchorTurn {
  return {
    request: { id: 'user-message-1', text: 'hello', createdAt: 1 },
    blocks: [textBlock('assistant-message-1')],
    tools: [],
    ...overrides,
  };
}

describe('turnAnchorMessageId', () => {
  it('anchors a normal turn to its persisted user request message', () => {
    expect(turnAnchorMessageId(turn())).toBe('user-message-1');
  });

  it('returns null for an unsaved optimistic turn with no persisted content yet', () => {
    expect(
      turnAnchorMessageId(
        turn({ request: { id: null, text: 'hi', createdAt: 1 }, blocks: [], tools: [] }),
      ),
    ).toBe(null);
    expect(turnAnchorMessageId(turn({ request: null, blocks: [], tools: [] }))).toBe(null);
  });

  it('falls back to the first non-compaction block for a request-less turn', () => {
    const anchor = turnAnchorMessageId(
      turn({
        request: null,
        blocks: [
          {
            kind: 'compaction',
            id: 'compaction-0',
            seq: 0,
            summary: 'summary',
          },
          textBlock('assistant-lead'),
          textBlock('assistant-later'),
        ],
      }),
    );
    expect(anchor).toBe('assistant-lead');
  });

  it('falls back to the owning tool message for a tool-only request-less turn', () => {
    expect(
      turnAnchorMessageId(
        turn({ request: null, blocks: [], tools: [tool(null), tool('assistant-tool')] }),
      ),
    ).toBe('assistant-tool');
    expect(turnAnchorMessageId(turn({ request: null, blocks: [], tools: [tool(null)] }))).toBe(
      null,
    );
  });
});

describe('turnAssistantAnchorMessageId', () => {
  it('anchors an assistant right-click to the last assistant prose message of the turn', () => {
    expect(
      turnAssistantAnchorMessageId(
        turn({
          blocks: [textBlock('assistant-step-1'), textBlock('assistant-final')],
          tools: [tool('assistant-step-1')],
        }),
      ),
    ).toBe('assistant-final');
  });

  it('falls back to the last tool row, then to the user request for an empty assistant side', () => {
    expect(
      turnAssistantAnchorMessageId(turn({ blocks: [], tools: [tool('assistant-tool')] })),
    ).toBe('assistant-tool');
    expect(turnAssistantAnchorMessageId(turn({ blocks: [], tools: [] }))).toBe('user-message-1');
    expect(
      turnAssistantAnchorMessageId(turn({ request: null, blocks: [], tools: [] })),
    ).toBe(null);
  });

  it('ignores compaction blocks when choosing the assistant anchor', () => {
    expect(
      turnAssistantAnchorMessageId(
        turn({
          blocks: [
            textBlock('assistant-final'),
            { kind: 'compaction', id: 'compaction-1', seq: 1, summary: 's' },
          ],
        }),
      ),
    ).toBe('assistant-final');
  });
});

describe('rewindBlocked', () => {
  const idle = {
    busy: false,
    cancelling: false,
    resyncing: false,
    pendingSession: false,
    permissionPending: false,
  };

  it('allows the confirm only when every gate is clear', () => {
    expect(rewindBlocked(idle)).toBe(false);
  });

  it.each([
    ['busy', { busy: true }],
    ['cancelling', { cancelling: true }],
    ['resyncing', { resyncing: true }],
    ['pendingSession', { pendingSession: true }],
    ['permissionPending', { permissionPending: true }],
  ] as const)('blocks the confirm while %s', (_name, patch) => {
    expect(rewindBlocked({ ...idle, ...patch })).toBe(true);
  });
});

describe('T36 copy', () => {
  it('uses the short explicit rewind confirmation wording', () => {
    expect(REWIND_CONFIRM.heading).toBe('Rewind to this message?');
    expect(REWIND_CONFIRM.body).toBe('This turn and all later messages will be removed.');
    expect(REWIND_CONFIRM.footnote).toBe(
      'Only the files listed here will change. Any current edits in those files may be lost. This cannot be undone.',
    );
    expect(REWIND_CONFIRM.confirm).toBe('Rewind');
    expect(REWIND_CONFIRM.cancel).toBe('Cancel');
    expect(REWIND_CONFIRM.busy).toBe('Turn is running. Stop it first, then rewind.');
  });

  it('keeps the busy refusals and success toasts short and exact', () => {
    expect(REWIND_BUSY_MESSAGE).toBe('Turn is running. Stop it first, then rewind.');
    expect(FORK_BUSY_MESSAGE).toBe('Turn is running. Stop it first, then fork.');
    expect(FORKED_TOAST).toBe('Forked session.');
    expect(REWOUND_TOAST).toBe('Rewound to this message.');
  });

  it('formats failure messages with the backend reason and falls back when empty', () => {
    expect(rewindFailureMessage('snapshot restore failed')).toBe(
      'Could not rewind: snapshot restore failed',
    );
    expect(rewindFailureMessage('   ')).toBe('Could not rewind.');
    expect(rewindFailureMessage('Unknown path /private')).toBe('Could not rewind.');
    expect(rewindFailureMessage(new Error('/private'))).toBe('Could not rewind.');
    expect(forkFailureMessage('message was not found')).toBe(
      'Could not fork from this message: message was not found',
    );
    expect(forkFailureMessage('')).toBe('Could not fork from this message.');
  });
});
