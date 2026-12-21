import { memo, useLayoutEffect, useRef, useState } from 'react';
import type { KeyboardEvent, ReactNode } from 'react';
import { ChevronLeft, ChevronRight } from 'lucide-react';
import type { OfficeBlock, OfficePreview } from '../contract';
import { columnLabel } from '../lib/officePreview';

// WebKit can focus overflow regions without applying native arrow scrolling.
// Keep modified shortcuts and text selection under the platform's control.
function pan(event: KeyboardEvent<HTMLDivElement>) {
  if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
      event.nativeEvent.isComposing || window.getSelection()?.isCollapsed === false) return;
  const content = event.currentTarget;
  if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
    const table = (event.target as HTMLElement).closest<HTMLElement>('.office-table-scroll') ?? content;
    if (table.scrollWidth <= table.clientWidth) return;
    table.scrollLeft += event.key === 'ArrowLeft' ? -80 : 80;
  } else {
    if (content.scrollHeight <= content.clientHeight) return;
    const page = Math.max(40, content.clientHeight - 32);
    switch (event.key) {
      case 'ArrowUp': content.scrollTop -= 40; break;
      case 'ArrowDown': content.scrollTop += 40; break;
      case 'PageUp': content.scrollTop -= page; break;
      case 'PageDown': content.scrollTop += page; break;
      default: return;
    }
  }
  event.preventDefault();
}

function Table({ rows, sheet }: { rows: string[][]; sheet?: string }) {
  const width = rows.reduce((max, row) => Math.max(max, row.length), 0);
  return (
    <table aria-label={sheet ?? 'Document table'} className="office-table">
      {sheet && (
        <thead><tr>
          <th scope="col" aria-label="Row number" />
          {Array.from({ length: width }, (_, i) => <th key={i} scope="col">{columnLabel(i)}</th>)}
        </tr></thead>
      )}
      <tbody>
        {rows.map((row, i) => (
          <tr key={i}>
            {sheet && <th scope="row">{i + 1}</th>}
            {row.map((cell, j) => <td key={j} dir="auto">{cell}</td>)}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function blocksFor(blocks: OfficeBlock[], sheet?: string) {
  const items: ReactNode[] = [];
  let bullets: ReactNode[] = [];
  function flushBullets() {
    if (!bullets.length) return;
    items.push(<ul key={`list-${items.length}`}>{bullets}</ul>);
    bullets = [];
  }
  for (const [index, block] of blocks.entries()) {
    if (block.kind === 'bullet') {
      bullets.push(<li key={index} dir="auto"
        style={{ marginInlineStart: `min(${block.level * 1.25}em, 40%)` }}>{block.text}</li>);
      continue;
    }
    flushBullets();
    if (block.kind === 'table') {
      items.push(sheet ? <Table key={index} rows={block.rows} sheet={sheet} /> : (
        <div key={index} className="office-table-scroll" role="region" aria-label="Table" tabIndex={0}>
          <Table rows={block.rows} />
        </div>
      ));
    } else if (block.kind === 'heading') {
      const Heading = (['h1', 'h2', 'h3', 'h4', 'h5', 'h6'] as const)[block.level - 1]!;
      items.push(<Heading key={index} dir="auto">{block.text}</Heading>);
    } else {
      items.push(<p key={index} dir="auto">{block.text}</p>);
    }
  }
  flushBullets();
  return items;
}

// Only the current section is mounted. A same-file refresh follows the
// selected sheet by name even if the workbook reordered it.
export const OfficeReader = memo(function OfficeReader({ preview }: { preview: OfficePreview }) {
  const { kind, sections, truncated } = preview;
  const select = useRef<HTMLSelectElement>(null);
  const [selection, setSelection] = useState({ index: 0, name: sections[0]!.name });
  const index = sections[selection.index]?.name === selection.name
    ? selection.index : Math.max(0, sections.findIndex(({ name }) => name === selection.name));
  const section = sections[index]!;
  useLayoutEffect(() => {
    if (index !== selection.index || section.name !== selection.name) {
      setSelection({ index, name: section.name });
    }
  }, [index, section.name, selection]);

  const sheet = kind === 'spreadsheet';
  const label = sheet ? 'sheet' : 'slide';
  const choose = (next: number) => {
    const target = sections[next];
    if (!target) return;
    setSelection({ index: next, name: target.name });
    // Keep keyboard focus inside the viewer as the boundary button disables.
    if (next === 0 || next === sections.length - 1) select.current?.focus({ preventScroll: true });
  };
  return (
    <div className="file-preview office-preview" data-office-preview={kind}>
      {kind !== 'document' && (
        <div className="office-navigation">
          <button className="icon-button" type="button" aria-label={`Previous ${label}`}
            disabled={index === 0} onClick={() => choose(index - 1)}>
            <ChevronLeft size={15} aria-hidden="true" />
          </button>
          <select ref={select} className="settings-select" tabIndex={0} aria-label={sheet ? 'Sheet' : 'Slide'}
            value={index} title={section.name} onChange={(event) => choose(Number(event.target.value))}>
            {sections.map(({ name }, i) => <option key={i} value={i} dir="auto">{name}</option>)}
          </select>
          <button className="icon-button" type="button" aria-label={`Next ${label}`}
            disabled={index === sections.length - 1} onClick={() => choose(index + 1)}>
            <ChevronRight size={15} aria-hidden="true" />
          </button>
          <span role="status">
            <span className="sr-only">{section.name} </span>
            {index + 1} of {sections.length}
          </span>
        </div>
      )}
      <div className="office-notice">
        {truncated && <span className="badge file-viewer-truncated-badge">Partial preview</span>}
        <span>{sheet ? 'Saved values only. Formulas are not recalculated.' :
          'Text preview only. Images and layout are omitted.'}</span>
      </div>
      <div key={index + section.name} className="office-content" onKeyDown={pan} tabIndex={0} role="region" aria-label={section.name}>
        {section.blocks.length === 0 ? (
          <p className="office-empty">{sheet ? 'No saved values on this sheet.' : 'No text on this slide.'}</p>
        ) : sheet ? blocksFor(section.blocks, section.name) : (
          <article className="office-prose">{blocksFor(section.blocks)}</article>
        )}
      </div>
    </div>
  );
});
