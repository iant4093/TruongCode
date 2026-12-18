import { ArrowUpLeft, GitBranch, Square } from 'lucide-react';

interface WorkerTranscriptProps {
  parentId: string;
  locked: boolean;
  onParent: (id: string) => void;
  onStop?: () => void;
  cancelling: boolean;
}

/** The transcript, permissions and pending worker questions remain live. */
export function WorkerTranscript({
  parentId,
  locked,
  onParent,
  onStop,
  cancelling,
}: WorkerTranscriptProps) {
  return (
    <section className="worker-transcript" aria-label="Worker transcript">
      <GitBranch size={16} aria-hidden="true" />
      <div className="worker-transcript-copy">
        <strong>Worker transcript</strong>
        <span>View only. Send follow-ups in the parent chat.</span>
      </div>
      <div className="worker-transcript-actions">
        {onStop !== undefined && (
          <button type="button" className="button" onClick={onStop} disabled={cancelling}>
            <Square size={12} aria-hidden="true" />
            {cancelling ? 'Stopping…' : 'Stop'}
          </button>
        )}
        <button
          type="button"
          className="button"
          disabled={locked}
          onClick={() => onParent(parentId)}
        >
          <ArrowUpLeft size={14} aria-hidden="true" />
          Open parent chat
        </button>
      </div>
    </section>
  );
}
