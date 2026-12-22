import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Check, ChevronDown, ChevronUp, Copy } from 'lucide-react';
import { formatImageSize } from '../lib/attachments';
import { copyToClipboard } from '../lib/clipboard';
import { MAX_DRAFT_LENGTH } from '../lib/drafts';

function CopyText({ text }: { text: string }) {
  const button = useRef<HTMLButtonElement>(null);
  const [result, setResult] = useState<'Copied' | 'Copy failed' | null>(null);
  const revision = useRef(0);
  useLayoutEffect(() => {
    revision.current++;
    setResult(null);
  }, [text]);
  useEffect(() => {
    if (!result) return;
    const timer = setTimeout(() => setResult(null), 2000);
    return () => clearTimeout(timer);
  }, [result]);
  return <button type="button" className="button button-quiet" ref={button} title="Copy full text"
    aria-label={result ?? 'Copy full text'} onClick={async (event) => {
      const target = event.currentTarget;
      const started = ++revision.current;
      const current = () => started === revision.current && target.isConnected && target === button.current;
      const success = await copyToClipboard(text, current);
      if (current()) setResult(success ? 'Copied' : 'Copy failed');
    }}>
    {result === 'Copied' ? <Check size={14} /> : <Copy size={14} />}
    <span role="status">{result ?? 'Copy'}</span>
  </button>;
}

export function ComposerDraftSize({ id, info, value, expanded, toggle }: {
  id: string;
  info: { lines: number; bytes: number };
  value: string;
  expanded: boolean;
  toggle: () => void;
}) {
  return <div className="composer-text-tools">
    <small id={id}>
      {value.length > MAX_DRAFT_LENGTH
        ? 'Over 50,000 characters. Changes won’t be saved or queued.'
        : (info.lines > 1 ? info.lines + ' lines · ' : '') + formatImageSize(info.bytes)}
    </small>
    <CopyText text={value} />
    <button type="button" className="button button-quiet" aria-expanded={expanded} aria-controls={id + '-field'}
      onClick={toggle}>
      {expanded ? <ChevronDown size={14} /> : <ChevronUp size={14} />}
      {expanded ? 'Collapse' : 'Expand'}
    </button>
  </div>;
}

export function PastedTextTools({ text, disabled, linked, insert }: {
  text: string;
  disabled: boolean;
  linked: boolean;
  insert: () => void;
}) {
  return <div className="composer-text-tools" data-quote-ignore="true">
    <small>{linked
      ? 'Sends the full text as an attachment. Remove its @ mentions to insert it inline.'
      : 'Sends the full text as an attachment. Inline prompts over 50,000 characters aren’t saved.'}</small>
    <CopyText text={text} />
    <button type="button" className="button button-quiet" disabled={disabled || linked} onClick={insert}
      title="Replace the current selection or insert at the cursor">Insert inline</button>
  </div>;
}
