import { useCallback, useId, useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { SlidersHorizontal } from 'lucide-react';
import { defaultSearchFields, readSearchCriteria } from '../lib/searchCriteria';

/** Keep partial edits visible and reversible without sending broader searches. */
export function useSearchCriteria(ready: boolean, query: RefObject<HTMLInputElement | null>) {
  const [fields, setFields] = useState(defaultSearchFields);
  const [expanded, setExpanded] = useState(false);
  const { criteria, error } = useMemo(() => readSearchCriteria(fields), [fields]);
  const trigger = useRef<HTMLButtonElement>(null);
  const controls = useRef<HTMLFieldSetElement>(null);
  const id = useId();
  const message = id + '-message';
  const active = !!criteria || !!error;
  const reset = useCallback(() => {
    setFields(defaultSearchFields);
    setExpanded(false);
  }, []);

  function control(name: keyof typeof fields) {
    return controls.current?.querySelector<HTMLInputElement | HTMLSelectElement>('[name="' + name + '"]');
  }
  // A row may receive a native activation while a field edit is waiting
  // to reach React. Check these live values just like query and project.
  function current() {
    return !!controls.current?.isConnected && control('since')?.value === fields.since &&
      control('until')?.value === fields.until && control('sort')?.value === fields.sort;
  }
  useLayoutEffect(() => {
    if (expanded) control('since')?.focus();
  }, [expanded]);

  function date(name: 'since' | 'until', label: string) {
    return (
      <label>
        {label}
        <input type="text" name={name} className="text-input" value={fields[name]}
          placeholder="YYYY-MM-DD" autoComplete="off" spellCheck={false}
          aria-describedby={message} aria-invalid={error?.field === name}
          onChange={event => setFields({ ...fields, [name]: event.currentTarget.value })} />
      </label>
    );
  }

  const days = fields.since === fields.until ? fields.since :
    fields.since && fields.until ? fields.since + ' – ' + fields.until :
      fields.since ? 'From ' + fields.since : 'To ' + fields.until;
  const summary = [days && days + ' UTC', fields.sort === 'updated' && 'Recently updated'].filter(Boolean).join(' · ');
  const note = !ready ? 'Enter at least 2 characters to use filters. Recent sessions are unchanged.' :
    expanded ? 'Both days count. Titles use the session start date. Messages use their own dates. Pinned sessions stay first.' :
    summary;

  return {
    criteria, error, current, reset,
    trigger: (
      <button type="button" ref={trigger} className="search-criteria-trigger button button-quiet"
        aria-expanded={expanded} aria-controls={id} aria-label="Search filters"
        aria-describedby={active ? message : undefined} data-active={active || undefined}
        title="Filter by date and sort results" onClick={() => setExpanded(value => !value)}>
        <SlidersHorizontal size={14} aria-hidden="true" />
        <span>Filters</span>
      </button>
    ),
    panel: (
      <div className="search-criteria" hidden={!expanded && !active}>
        <fieldset className="search-criteria-fields" ref={controls} id={id} hidden={!expanded}
          aria-label="Date and order filters" onKeyDown={event => {
            if (event.nativeEvent.isComposing || event.keyCode === 229 || event.altKey ||
                event.ctrlKey || event.metaKey || event.shiftKey || event.defaultPrevented) return;
            if (event.key === 'Escape') {
              event.preventDefault();
              event.stopPropagation();
              if (event.repeat) return;
              setExpanded(false);
              trigger.current?.focus();
            } else if (event.key === 'Enter' && event.target instanceof HTMLInputElement) {
              event.preventDefault();
              event.stopPropagation();
              if (error) control(error.field)?.focus();
              else query.current?.focus();
            }
          }}>
          {date('since', 'From (UTC)')}
          {date('until', 'To (UTC)')}
          <label>
            Sort by
            <select name="sort" className="settings-select" value={fields.sort}
              aria-describedby={message} aria-invalid={error?.field === 'sort'}
              onChange={event => {
                const sort = event.currentTarget.value;
                if (sort === 'updated' || sort === 'relevance') setFields({ ...fields, sort });
              }}>
              <option value="relevance">Relevance</option>
              <option value="updated">Recently updated</option>
            </select>
          </label>
        </fieldset>
        <div className="search-criteria-note">
          <span id={message} role={error ? 'alert' : undefined}>{error?.message ?? note}</span>
          {active && (
            <button type="button" className="button button-quiet search-criteria-reset"
              onClick={() => { reset(); query.current?.focus(); }}>
              Reset filters
            </button>
          )}
        </div>
      </div>
    ),
  };
}
