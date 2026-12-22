import { expect, it } from 'vitest';
import type { ReferenceManagement } from '../contract';
import {
  canAddReference, managementCatalog, managementError, REFERENCE_CHANGED, REFERENCE_SAVE_ERROR,
} from '../lib/referenceManagement';

const current: ReferenceManagement = {
  references: [
    { name: 'docs', scope: 'project', description: null },
    { name: 'Guide', scope: 'global', description: '/absolute/root' },
    { name: 'archive', scope: 'global', description: null },
  ],
  removable: ['Guide'],
  ticket: '00000000-1000-4000-8000-000000000001',
  omitted: 0,
};

it('requires a UUID v4 management ticket and copies only safe reference metadata', () => {
  const clean = managementCatalog(current);
  expect(clean?.removable).toEqual(['Guide']);
  expect(clean?.removable).not.toBe(current.removable);
  expect(clean?.references[1].description).toBeNull();
  expect(managementCatalog(null as unknown as ReferenceManagement)).toBeNull();
  for (const ticket of ['', current.ticket.replace('-4', '-3'), current.ticket.replace('-8', '-1'),
    'prefix' + current.ticket, current.ticket + ' ']) {
    expect(managementCatalog({ ...current, ticket })).toBeNull();
  }
});

it('never offers removal for a project, ambiguous name, duplicate or unlisted reference', () => {
  for (const removable of [['docs'], ['Guide', 'Guide'], ['unknown'], ['guide'], ['Guide', 'docs']]) {
    expect(managementCatalog({ ...current, removable })).toBeNull();
  }
  const references = [...current.references, { ...current.references[0], name: 'guide' }];
  expect(managementCatalog({ ...current, references })).toBeNull();
  expect(managementCatalog({ ...current, references, removable: [] })?.removable).toEqual([]);
});

it('preserves exact valid new aliases and blocks case collisions and untrusted error text', () => {
  for (const name of ['設計', 'Doc.v1', '_config', 'é'.repeat(40)]) {
    expect(canAddReference(current, name)).toBe(true);
  }
  for (const name of ['Ｄ/Guide', ' New', 'test ', 'DOCS', 'guide', 'archive', 'é'.repeat(41)]) {
    expect(canAddReference(current, name)).toBe(false);
  }
  expect(managementError(REFERENCE_CHANGED)).toBe(REFERENCE_CHANGED);
  expect(managementError('Choose a different reference name.')).toBe('Choose a different reference name.');
  for (const error of [new Error('C:\\private'), '/private', { message: REFERENCE_CHANGED }, REFERENCE_CHANGED + 'x']) {
    expect(managementError(error)).toBe(REFERENCE_SAVE_ERROR);
  }
});
