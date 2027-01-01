import { useEffect, useMemo, useRef, useState } from 'react';
import { Check, Copy } from 'lucide-react';
import { useButtonCopy } from '../lib/copyAction';
import { usePreviewSelection } from '../lib/previewSelection';
import { getContextMenuRequest } from './ContextMenu';

interface Props {
  text: string;
  label?: string;
  current: () => boolean;
  review?: boolean;
}

/** A question is literal text. Never copy the assembled request with
 * excerpts, the neighboring answer, or an undisclosed saved question. */
export function SidePrompt({ text, label = 'Question', current, review }: Props) {
  const region = useRef<HTMLParagraphElement>(null);
  const owner = useMemo(() => ({}), [label, text]);
  const copy = useButtonCopy(owner);
  const [result, setResult] = useState<{ owner: object; ok: boolean } | null>(null);
  const feedback = result?.owner === owner ? result.ok : undefined;
  useEffect(() => {
    if (!result?.ok) return;
    const timer = window.setTimeout(() => setResult(null), 2000);
    return () => window.clearTimeout(timer);
  }, [result]);

  function ready() {
    const node = region.current;
    return !!node && current() && node.childNodes.length === 1 &&
      node.firstChild instanceof Text && node.firstChild.data === text &&
      !node.closest('[hidden],[inert],[aria-hidden="true"]') &&
      node.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false;
  }
  const selection = usePreviewSelection(region, owner, ready, { keyboard: 'review' });
  const question = (
    <p ref={region} dir="auto" className="aside-prompt" role="region" aria-label={label}
      tabIndex={review ? -1 : 0} onContextMenu={selection.context}>{text}</p>
  );
  // Keep the save review's answer-by-answer Tab order. It has no direct
  // copy actions and still offers scoped selection on each visible prompt.
  if (review) return question;
  const action = 'Copy ' + label.toLowerCase();
  return (
    <div className="aside-prompt-row">
      {question}
      <button type="button" className="icon-button" aria-label={action} tabIndex={0}
        title={feedback ? 'Question copied' : action} onContextMenu={selection.context}
        onKeyDown={event => {
          if ((event.key === ' ' || event.key === 'Enter') &&
              (event.repeat || event.nativeEvent.isComposing || event.keyCode === 229)) event.preventDefault();
        }}
        onClick={event => {
          if (event.defaultPrevented || event.detail > 1 || event.button !== 0 ||
              event.shiftKey || event.altKey || event.metaKey || event.ctrlKey) return;
          const valid = () => ready() && document.hasFocus() && !getContextMenuRequest();
          if (!valid()) return;
          setResult(null);
          void copy(event.currentTarget, text, valid, ok => setResult({ owner, ok }));
        }}>
        {feedback ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
      </button>
      {feedback === true && <span className="sr-only" role="status">Question copied.</span>}
      {feedback === false && <p className="aside-error" role="alert">Couldn’t copy. Select the question to copy it manually.</p>}
    </div>
  );
}
