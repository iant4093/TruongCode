import { useLayoutEffect, useRef, useState } from 'react';
import { GitBranch, RefreshCw } from 'lucide-react';
import type { WorktreeList, WorktreeSettings } from '../contract';
import type { MoveCheckout } from '../lib/moveSession';
import { validateWorktreeName, worktreeCreateHint, worktreeCreation } from '../lib/worktrees';
import { Spinner } from './ui';
import { WorktreeBase, useWorktreeBase } from './WorktreeBase';
import { WorktreeCreateReview } from './WorktreeCreateReview';

export interface MoveWorktreeAccess {
  list: WorktreeList | null;
  settings: WorktreeSettings | null;
  loading: boolean;
  blocked: boolean;
  pending: boolean;
  refresh: () => Promise<void>;
  create: (name: string, base: string) => Promise<MoveCheckout | undefined>;
}

/** Create only. The parent obtains a new move review for the exact checkout
 * after this step, even when the startup script failed. */
export function MoveWorktree({
  access, onBack, onCancel, onCreated,
}: {
  access: MoveWorktreeAccess;
  onBack: () => void;
  onCancel: () => void;
  onCreated: (checkout: MoveCheckout) => void;
}) {
  const field = useRef<HTMLInputElement>(null);
  const submitting = useRef(false);
  const [name, setName] = useState('');
  const [error, setError] = useState(false);
  const list = access.list;
  const ready = !!list && !access.loading;
  const selection = useWorktreeBase(list, ready);
  const review = ready ? worktreeCreation(list, access.settings, selection.base) : undefined;
  const invalid = validateWorktreeName(name);
  const pending = !!access.pending;
  const disabled = !review || !!invalid || selection.blocked || pending || access.blocked;
  useLayoutEffect(() => { field.current?.focus(); }, []);

  async function create() {
    if (disabled || submitting.current) return;
    submitting.current = true;
    setError(false);
    try {
      const created = await access.create(name.trim(), selection.base);
      if (!field.current?.isConnected) return;
      if (created) onCreated(created);
      else setError(true);
    } catch {
      setError(true);
    } finally {
      submitting.current = false;
    }
  }

  return (
    <>
      <div className="move-session-heading">
        <span className="move-session-icon" aria-hidden="true"><GitBranch size={16} /></span>
        <div className="move-session-heading-copy">
          <h3 id="move-session-title">New worktree</h3>
          <p id="move-session-desc">Create a checkout now. Review the move separately afterward.</p>
        </div>
      </div>
      <div className="move-worktree-fields">
        <div className="worktree-menu-field">
          <label htmlFor="move-worktree-name">Worktree name</label>
          <input
            ref={field}
            id="move-worktree-name"
            className="text-input"
            autoComplete="off"
            spellCheck={false}
            value={name}
            disabled={pending}
            aria-invalid={!!(invalid && name)}
            aria-describedby="move-worktree-hint"
            onChange={event => setName(event.currentTarget.value)}
          />
        </div>
        <WorktreeBase state={selection} disabled={!ready || pending} errorId="move-worktree-base-error" />
      </div>
      {selection.error && <span id="move-worktree-base-error" role="alert">{selection.error}</span>}
      <p id="move-worktree-hint" className="move-worktree-hint">
        {invalid || !list ? invalid : worktreeCreateHint(name, selection.base, list.worktrees_dir)}
      </p>
      {access.loading ? <p className="muted" role="status">Refreshing worktrees…</p> :
        <WorktreeCreateReview review={review} />}
      {error && <p className="move-session-inline-error" role="alert">
        Could not confirm creation. Check Worktrees before retrying. Review the commit and startup script again.
      </p>}
      <p className="move-session-note" id="move-session-note">
        Uncommitted edits stay in this workspace. Canceling the move keeps the new worktree.
      </p>
      <div className="confirm-actions move-session-actions">
        <button type="button" className="button" disabled={pending} onClick={onCancel}>Cancel</button>
        <button type="button" className="button" disabled={pending || !access} onClick={onBack}>Back</button>
        <button
          type="button"
          className="button"
          disabled={pending || access.loading}
          onClick={() => void access.refresh()}
        >
          <RefreshCw size={13} aria-hidden="true" /> Refresh
        </button>
        <button
          type="button"
          className="button button-primary"
          data-testid="move-worktree-create"
          disabled={disabled}
          aria-describedby={review ? 'worktree-create-review move-session-note' : 'move-session-note'}
          onClick={() => void create()}
        >
          {pending && <Spinner size={13} />}
          {pending ? 'Creating…' : 'Create worktree'}
        </button>
      </div>
    </>
  );
}
