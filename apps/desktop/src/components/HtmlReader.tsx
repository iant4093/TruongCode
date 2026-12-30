import { memo, useRef } from 'react';
import { usePreviewSelection } from '../lib/previewSelection';
import type { HtmlArticle, HtmlBlock } from '../lib/htmlReader';
import type { MarkdownFindPosition } from '../lib/markdownFindLayout';
import { FileBlockText, MarkdownHighlights } from './MarkdownFilePreview';

// Wrapping a single multi-hundred-kilobyte token at every character can
// stall WebKit on a narrow screen. Pan it like code, preserving Find offsets.
function wide(text: string) {
  const limit = 16_384;
  if (text.length <= limit) return false;
  let start = 0;
  for (let i = 0; i < text.length; i++) {
    if (text[i] === ' ') start = i + 1;
    else if (i - start === limit) return true;
  }
  return false;
}

const ArticleText = memo(function ArticleText({ blocks }: { blocks: HtmlBlock[] }) {
  const children = [];
  for (let i = 0; i < blocks.length;) {
    const key = i;
    const block = blocks[i++];
    if (block.tag === 'table') {
      children.push(<table key={key} tabIndex={0}><tbody>
        {block.rows.map((row, r) => <tr key={r}>{row.map((cell, c) => {
          const Cell = cell.header ? 'th' : 'td';
          return <Cell key={c} className={wide(cell.text) ? 'html-reader-wide' : undefined}>
            <FileBlockText text={cell.text} />
          </Cell>;
        })}</tr>)}
      </tbody></table>);
    } else if (block.tag === 'li' || block.tag === 'numbered') {
      const List = block.tag === 'li' ? 'ul' : 'ol';
      const items = [block.text];
      while (i < blocks.length) {
        const item = blocks[i];
        if (item.tag !== block.tag) break;
        items.push(item.text);
        i++;
      }
      children.push(<List key={key}>{items.map((text, index) => <li key={index}>
        {wide(text) ? <pre tabIndex={0}><FileBlockText text={text} /></pre> : <FileBlockText text={text} />}
      </li>)}</List>);
    } else {
      const Tag = wide(block.text) ? 'pre' : block.tag;
      children.push(<Tag key={key} tabIndex={Tag === 'pre' ? 0 : undefined}>
        <FileBlockText text={block.text} />
      </Tag>);
    }
  }
  return <div className="md-body">{children}</div>;
});

export function HtmlReader({ article, find, selectionOwner, ready }: {
  article: HtmlArticle | null;
  find: MarkdownFindPosition | null;
  selectionOwner: object;
  ready: () => boolean;
}) {
  const root = useRef<HTMLDivElement>(null);
  const actions = usePreviewSelection(root, selectionOwner, ready);
  return <div className="file-preview file-preview-html-reader" data-preview-kind="html">
    {article?.blocks.length ? (
      <>
        <div className="html-reader-notice">
          Reader skips images, styles and page layout. It may show text hidden by CSS.
        </div>
        <div className="file-preview-scroll">
          <div ref={root} className="file-preview-markdown" data-html-reader role="region" aria-label="HTML reader"
            tabIndex={0} onContextMenu={actions.context}>
            <ArticleText blocks={article.blocks} />
            {find && <MarkdownHighlights find={find} ready={ready} />}
          </div>
        </div>
      </>
    ) : (
      <div className="file-viewer-message" role="status">
        <p>{article?.problem ?? 'This document is no longer available.'}</p>
      </div>
    )}
  </div>;
}
