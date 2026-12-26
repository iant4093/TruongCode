// @vitest-environment jsdom
import { describe, expect, it } from 'vitest';
import { snapshotLine } from '../lib/fileSnapshot';

function projection() {
  const panel = document.createElement('section');
  const wrap = panel.appendChild(document.createElement('div'));
  const code = wrap.appendChild(document.createElement('div'));
  wrap.className = 'file-viewer-code-wrap';
  wrap.getBoundingClientRect = () => new DOMRect(0, 0, 300, 110);
  code.className = 'file-viewer-code';
  let probes = 0;
  const rows = Array.from({ length: 8192 }, (_, i) => {
    const row = code.appendChild(document.createElement('div'));
    row.dataset.line = String(i + 1);
    row.className = 'file-viewer-line';
    row.getBoundingClientRect = () => {
      probes++;
      return new DOMRect(0, i * 10 - 42000, 300, 10);
    };
    return row;
  });
  return { panel, rows, count: () => probes };
}

describe('keeping the visible source location', () => {
  it('uses logarithmic row measurements and favors a visible selected line over a hidden jump', () => {
    const { panel, rows, count } = projection();
    expect(snapshotLine(panel)).toBe(4206);
    expect(count()).toBeLessThanOrEqual(14);
    rows[1]!.dataset.jump = '';
    expect(snapshotLine(panel)).toBe(4206);
    rows[4201]!.dataset.selected = '';
    expect(snapshotLine(panel)).toBe(4202);
    rows[4201]!.dataset.line = '1';
    expect(snapshotLine(panel)).toBe(4206);
    panel.setAttribute('inert', '');
    expect(snapshotLine(panel)).toBeNull();
    panel.removeAttribute('inert');
    panel.hidden = true;
    expect(snapshotLine(panel)).toBeNull();
    panel.replaceChildren();
    expect(snapshotLine(panel)).toBeNull();
  });
});
