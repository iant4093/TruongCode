import { useId, useLayoutEffect, useRef, useState } from 'react';
import { CommentField } from './CommentField';
import type { CommentProject } from '../lib/commentFiles';
import {
  MAX_QUOTE_COMMENT_CHARS,
  quoteSourceName,
  validQuoteComment,
  type MessageQuote,
  type QuoteCommentAction,
} from '../lib/messageQuotes';

export function QuoteCommentEditor({ quote, disabled, spellcheck, onChange, project }: {
  project?: CommentProject;
  quote: MessageQuote;
  disabled: boolean;
  spellcheck: boolean;
  onChange: (action: QuoteCommentAction) => void;
}) {
  const help = useId();
  const field = useRef<HTMLTextAreaElement>(null);
  const composing = useRef(false);
  const [rejected, setRejected] = useState(false);
  const draft = quote.commentDraft ?? '';
  const count = Array.from(draft).length;
  const remove = !!quote.comment && !draft.trim();
  const canSave = !disabled && !rejected && (!!draft.trim() || !!quote.comment);

  useLayoutEffect(() => {
    const input = field.current;
    if (!input || input.disabled || input.closest('[inert]') ||
        document.querySelector('[aria-modal="true"], [data-question-dock]')) return;
    input.focus();
    input.setSelectionRange(input.value.length, input.value.length);
  }, []);

  useLayoutEffect(() => {
    const input = field.current;
    if (input === document.activeElement) input?.parentElement?.scrollIntoView?.({ block: 'nearest' });
  }, [rejected]);

  function finish(type: 'save' | 'cancel') {
    if (!disabled && !composing.current && (type === 'cancel' || canSave)) onChange({ type });
  }

  return (
    <div
      className="quote-comment-editor"
      onKeyDown={(event) => {
        // This field lives inside the prompt form. It owns its editing keys,
        // including Escape while a turn is running, and never submits a turn.
        event.stopPropagation();
        if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) return;
        if (event.key === 'Escape') {
          event.preventDefault();
          finish('cancel');
        } else if (event.target === field.current && event.key === 'Enter' && !event.shiftKey) {
          event.preventDefault();
          if (!event.repeat && !event.altKey && !event.ctrlKey && !event.metaKey) finish('save');
        }
      }}
      onPaste={(event) => event.stopPropagation()}
    >
      <CommentField project={project} commentKey={quote.id} limit={MAX_QUOTE_COMMENT_CHARS}
        ref={field}
        className="text-input"
        aria-label={'Comment on ' + quoteSourceName(quote.role, quote.detail) + ' quote'}
        aria-describedby={help}
        rows={2}
        value={draft}
        disabled={disabled}
        spellCheck={spellcheck}
        placeholder="Add a comment about this quote"
        onCompositionStart={() => { composing.current = true; }}
        onCompositionEnd={() => { composing.current = false; }}
        onBlur={() => { composing.current = false; }}
        onChange={(event) => {
          const text = event.currentTarget.value;
          const valid = validQuoteComment(text);
          setRejected(!valid);
          if (valid && !disabled) onChange({ type: 'edit', text });
        }}
      />
      <div className="quote-comment-actions">
        <span id={help} role={rejected ? 'alert' : undefined}>
          {rejected ? 'Use up to ' + MAX_QUOTE_COMMENT_CHARS + ' characters.' :
            <><span className="quote-comment-hint">Enter saves · Shift+Enter adds a line · </span>
              {count}/{MAX_QUOTE_COMMENT_CHARS}</>}
        </span>
        <button type="button" className="button button-quiet" disabled={disabled}
          onClick={() => finish('cancel')}>Cancel</button>
        <button type="button" className="button button-primary" disabled={!canSave}
          onClick={() => finish('save')}>{remove ? 'Remove comment' : 'Save comment'}</button>
      </div>
    </div>
  );
}
