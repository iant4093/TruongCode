import type { SessionSearchCriteria } from '../contract';

export interface SearchFields {
  since: string;
  until: string;
  sort: SessionSearchCriteria['sort'];
}

export const defaultSearchFields: SearchFields = { since: '', until: '', sort: 'relevance' };

export type SearchCriteriaResult = {
  criteria?: SessionSearchCriteria;
  error?: { field: keyof SearchFields; message: string };
};

// The UTC round trip rejects calendar rollover as well as malformed dates.
// Partial text must never masquerade as an omitted bound.
function isDay(value: string) {
  if (!/^[0-9]{4}-[0-9]{2}-[0-9]{2}$/.test(value)) return false;
  const day = new Date(value + 'T00:00:00.000Z');
  return Number.isFinite(day.getTime()) && day.toISOString().slice(0, 10) === value;
}

export function readSearchCriteria({ since, until, sort }: SearchFields): SearchCriteriaResult {
  if (since !== '' && !isDay(since)) {
    return { error: { field: 'since', message: 'Enter a valid From date in YYYY-MM-DD format.' } };
  }
  if (until !== '' && !isDay(until)) {
    return { error: { field: 'until', message: 'Enter a valid To date in YYYY-MM-DD format.' } };
  }
  if (since && until && since > until) {
    return { error: { field: 'until', message: 'The To date must be on or after the From date.' } };
  }
  if (sort !== 'updated' && sort !== 'relevance') {
    return { error: { field: 'sort', message: 'Choose Relevance or Recently updated.' } };
  }
  return since || until || sort === 'updated'
    ? { criteria: { since: since || null, until: until || null, sort } } : {};
}
