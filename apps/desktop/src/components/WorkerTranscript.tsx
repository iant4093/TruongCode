import { ArrowUpLeft, GitBranch, Square } from 'lucide-react';
import { guardStopKey } from '../lib/sessionStop';
import type { WorkerChoice } from '../lib/workerTranscript';

interface WorkerTranscriptProps {
  parent?: WorkerChoice;
  root?: WorkerChoice;
  locked: boolean;
  parentShortcut?: string;
  onOpen: (choice: WorkerChoice) => void;
  onStop?: () => void;
  cancelling: boolean;
}

/** The transcript, permissions and pending worker questions remain live. */
export function WorkerTranscript({
  parent,
  root,
  locked,
  parentShortcut,
  onOpen,
  onStop,
  cancelling,
}: WorkerTranscriptProps) {
  return (
    <section className="worker-transcript" aria-label="Worker transcript">
      <GitBranch size={16} aria-hidden="true" />
      <div className="worker-transcript-copy">
        <strong>Worker transcript</strong>
        <span>View only. {!parent ? 'Parent chat unavailable.' : root
          ? 'Send follow-ups in the root chat.' : 'Send follow-ups in the parent chat.'}</span>
      </div>
      <div className="worker-transcript-actions">
        {onStop !== undefined && (
          <button type="button" className="button" onKeyDown={guardStopKey} onClick={onStop} disabled={cancelling}>
            <Square size={12} aria-hidden="true" />
            {cancelling ? 'Stopping…' : 'Stop'}
          </button>
        )}
        {root && (
          <button type="button" className="button button-quiet" title={root.title}
            disabled={locked} onClick={() => onOpen(root)}>
            Open root chat
          </button>
        )}
        <button
          type="button"
          className="button"
          disabled={locked || !parent}
          title={parent?.title}
          aria-keyshortcuts={parent ? parentShortcut : undefined}
          onClick={() => { if (parent) onOpen(parent); }}
        >
          <ArrowUpLeft size={14} aria-hidden="true" />
          Open parent chat
        </button>
      </div>
    </section>
  );
}
