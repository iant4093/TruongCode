import { useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { RefObject } from 'react';
import type { WorktreeList } from '../contract';
import { worktreeBaseOptions } from '../lib/worktrees';

// Git branch names cannot contain spaces. Reserve a distinct select value
// when a selection needs review, so no browser can select HEAD implicitly.
const REVIEW = 'Choose a branch';
const SEARCH_THRESHOLD = 50;

/** Refreshing, including a failed load, must not change what the user chose.
 * A deleted branch might be recreated at another commit before the next
 * refresh. In that case require an explicit selection, even of the same name. */
export function useWorktreeBase(list: WorktreeList | null, ready: boolean, initialBase = '') {
  const [base, setBase] = useState(initialBase);
  const [review, setReview] = useState(false);
  const [query, setQuery] = useState('');
  const options = useMemo(() => worktreeBaseOptions(list?.branches ?? []), [list]);
  const missing = !!base && !options.some((option) => option.value === base);
  useLayoutEffect(() => {
    if (ready && missing) setReview(true);
  }, [ready, missing]);
  const error = missing && ready ? 'This branch is no longer available. Choose another base.' :
    review ? 'This branch was removed. Select a base again to confirm.' : null;
  const filtering = query.trim() !== '';
  function choose(value: string) {
    if (!options.some((option) => option.value === value)) return;
    setBase(value);
    setQuery('');
    setReview(false);
  }
  return {
    base, choose, options, missing, query, setQuery, error, filtering,
    blocked: !ready || missing || review || filtering,
  };
}

export function WorktreeBase({
  state, disabled, errorId, branchRef, expanded = false, settings = false,
}: {
  state: ReturnType<typeof useWorktreeBase>;
  disabled: boolean;
  errorId: string;
  branchRef?: RefObject<HTMLSelectElement | null>;
  expanded?: boolean;
  settings?: boolean;
}) {
  const id = useId();
  const local = useRef<HTMLSelectElement>(null);
  const select = branchRef ?? local;
  const { base, options, missing, query, setQuery, error, filtering } = state;
  const searchable = options.length > SEARCH_THRESHOLD + 1 || query.length > 0;
  const needle = query.trim().toLowerCase();
  const items = filtering ? options.filter((option) => option.label.toLowerCase().includes(needle)) : options;
  const review = error !== null && !missing;
  return (
    <div className={settings ? 'settings-field settings-worktree-field worktree-base' :
      'worktree-menu-field worktree-menu-field-base worktree-base'}>
      <label htmlFor={id}>Base branch</label>
      {searchable && (
        <input
          className="text-input"
          type="search"
          autoComplete="off"
          spellCheck={false}
          placeholder="Filter branches"
          aria-label="Filter base branches"
          aria-controls={id}
          disabled={disabled}
          value={query}
          onChange={(event) => setQuery(event.currentTarget.value)}
          onKeyDown={(event) => {
            if (event.nativeEvent.isComposing || event.keyCode === 229) return;
            if (event.key === 'Escape' && query) {
              event.preventDefault();
              event.stopPropagation();
              setQuery('');
            } else if (event.key === 'Enter' || event.key === 'ArrowDown') {
              event.preventDefault();
              event.stopPropagation();
              if (items.length) select.current?.focus();
            }
          }}
        />
      )}
      <select
        id={id}
        ref={select}
        size={expanded || filtering ? Math.min(4, Math.max(2, items.length + Number(filtering))) : undefined}
        className={settings ? 'text-input settings-worktree-base-select' : 'text-input'}
        name="worktree-base"
        aria-label="Base branch"
        aria-invalid={!!error || undefined}
        aria-describedby={error ? errorId : undefined}
        value={filtering || review ? REVIEW : base}
        onChange={(event) => state.choose(event.currentTarget.value)}
        disabled={disabled || !items.length}
      >
        {filtering ? (
          <option value={REVIEW} disabled>{items.length ? 'Choose a branch' : 'No matching branches'}</option>
        ) : missing ? (
          <option value={base} disabled>Missing · {base}</option>
        ) : review && <option value={REVIEW} disabled>Confirm · {base}</option>}
        {items.map((option) => (
          <option key={option.value} value={option.value} title={option.label}>{option.label}</option>
        ))}
      </select>
      {filtering && (
        <span className="muted" role="status">
          {items.length === 1 ? 'One match · ' + items[0]!.label :
            items.length ? 'Select a base or clear the filter.' : 'No matches. Clear the filter to keep your base.'}
        </span>
      )}
    </div>
  );
}
