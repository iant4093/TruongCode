import { useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Marked, type MarkedToken, type Token, type Tokens } from 'marked';
import { observeMarkdownTables } from '../lib/markdownTables';
import { usePreviewSelection } from '../lib/previewSelection';
import { safeAsideAnswer } from '../lib/sideQuestion';

// This lexer has no extensions, renderers or resolvers. Unlike the main
// transcript, a side answer has no workspace, media or navigation authority.
const markdown = new Marked({ gfm: true });

function formattedAnswer(source: string): ReactNode[] | undefined {
  if (source.length > 24_576 || !safeAsideAnswer(source)) return;
  // Bound parsing before lexing. GFM can expand sparse body rows to the
  // header's column count before the renderer sees a single cell.
  const lines = source.split('\n');
  if (lines.length > 768) return;
  let marks = 0;
  for (const line of lines) {
    if (line.length > 4096 || /(?:> ?){16}/.test(line)) return;
    marks += line.match(/[<>*_`~[\]#|]/g)?.length ?? 0;
    if (marks > 3072 || (line.match(/\|/g)?.length ?? 0) * lines.length > 4096) return;
  }

  let structured = false;
  let remaining = 2048;
  function reserve(count: number) {
    remaining -= count;
    if (remaining < 0) throw new RangeError();
  }

  function table(token: Tokens.Table, key: number, depth: number) {
    const columns = token.header.length;
    const cells = columns * (token.rows.length + 1);
    if (!columns || columns > 32 || cells > 768) throw new RangeError();
    reserve(cells);
    // Marked normalizes uneven table rows, discarding extra cells. A
    // malformed answer is safer to read verbatim than silently shortened.
    for (const line of token.raw.trim().split('\n')) {
      const row = line.trim().replace(/\\\|/g, '').replace(/^\||\|$/g, '');
      if (row.split('|').length !== columns) throw new RangeError();
    }
    return (
      <table key={key}>
        <thead>
          <tr>{token.header.map((cell, i) =>
            <th scope="col" key={i} align={cell.align ?? undefined}>{render(cell.tokens, depth)}</th>)}</tr>
        </thead>
        <tbody>
          {token.rows.map((row, i) => <tr key={i}>{row.map((cell, j) =>
            <td key={j} align={cell.align ?? undefined}>{render(cell.tokens, depth)}</td>)}</tr>)}
        </tbody>
      </table>
    );
  }

  function render(input: Token[], depth: number): ReactNode[] {
    if (depth > 12) throw new RangeError();
    reserve(input.length);
    return input.map((entry, i) => {
      // The private lexer produces built-in tokens only. All authored
      // strings go into React text nodes, never a tag, style or URL.
      const token = entry as MarkedToken;
      const next = depth + 1;
      switch (token.type) {
        case 'space': return null;
        case 'text': return token.tokens ? render(token.tokens, next) : token.text;
        case 'escape': return token.text;
        case 'html':
        case 'link':
        case 'image':
        case 'checkbox':
        case 'def': return token.raw;
        case 'paragraph': return <p key={i}>{render(token.tokens, next)}</p>;
      }
      structured = true;
      switch (token.type) {
        case 'heading': {
          const Heading = token.depth === 1 ? 'h4' : token.depth === 2 ? 'h5' : 'h6';
          return <Heading key={i}>{render(token.tokens, next)}</Heading>;
        }
        case 'br': return <br key={i} />;
        case 'hr': return <hr key={i} />;
        case 'strong': return <strong key={i}>{render(token.tokens, next)}</strong>;
        case 'em': return <em key={i}>{render(token.tokens, next)}</em>;
        case 'del': return <del key={i}>{render(token.tokens, next)}</del>;
        case 'blockquote': return <blockquote key={i}>{render(token.tokens, next)}</blockquote>;
        case 'codespan': return <code key={i}>{token.text}</code>;
        case 'code': {
          if (token.codeBlockStyle !== 'indented') {
            const fence = token.raw.trimStart().match(/^`{3,}|^~{3,}/)?.[0];
            const lines = token.raw.trimEnd().split('\n');
            const close = lines.at(-1)?.trim();
            if (!fence || lines.length < 2 || !close?.startsWith(fence) || !/^(`+|~+)$/.test(close)) {
              throw new RangeError();
            }
          }
          return <pre key={i}><code>{token.text}</code></pre>;
        }
        case 'list': {
          const items = render(token.items, next);
          const start = typeof token.start === 'number' ? token.start : undefined;
          return token.ordered ? <ol key={i} start={start}>{items}</ol> : <ul key={i}>{items}</ul>;
        }
        case 'list_item': return <li key={i}>{render(token.tokens, next)}</li>;
        case 'table': return table(token, i, next);
        default: throw new RangeError();
      }
    });
  }

  try {
    const result = render(markdown.lexer(source), 0);
    return structured ? result : undefined;
  } catch {
    return undefined;
  }
}

/** Only completed answers use this view. Request reviews, saved revisions,
 * follow-ups and copying always consume the original string. */
export function SideAnswer({ text, label = 'Side answer', current = () => true, primary }: {
  text: string;
  label?: string;
  current?: () => boolean;
  primary?: boolean;
}) {
  const id = useId();
  const content = useMemo(() => formattedAnswer(text), [text]);
  const [literal, setLiteral] = useState(false);
  const formatted = !literal && content;
  const view = useRef<HTMLElement>(null);
  const attach = (node: HTMLElement | null) => { view.current = node; };
  const owner = useMemo(() => ({}), [text, label, literal, primary]);
  const selection = usePreviewSelection(view, owner, current, {
    keyboard: 'panel', focusContainer: primary ? '.aside-body' : undefined,
  });
  const moveFocus = useRef(false);

  useLayoutEffect(() => {
    const node = view.current;
    if (!node) return;
    if (moveFocus.current) {
      moveFocus.current = false;
      node.focus({ preventScroll: true });
    }
    if (formatted) return observeMarkdownTables(node);
  }, [formatted]);

  return (
    <div className="side-answer">
      {content && (
        <button type="button" className="button button-quiet" tabIndex={0} aria-controls={id}
          onKeyDown={event => {
            if ((event.key === 'Enter' || event.key === ' ') && (event.repeat || event.nativeEvent.isComposing ||
                event.keyCode === 229 || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey)) event.preventDefault();
          }}
          onClick={event => {
            if (event.detail > 1) return;
            moveFocus.current = true;
            setLiteral(!literal);
          }}>{formatted ? 'Show exact text' : 'Show formatted answer'}</button>
      )}
      {formatted ? (
        <div ref={attach} className="md-body" id={id} data-side-answer role="region" aria-label={label}
          tabIndex={0} onContextMenu={selection.context}>
          {formatted}
        </div>
      ) : (
        <pre ref={attach} id={id} data-side-answer role="region" aria-label={label}
          tabIndex={0} onContextMenu={selection.context}>{text}</pre>
      )}
    </div>
  );
}
