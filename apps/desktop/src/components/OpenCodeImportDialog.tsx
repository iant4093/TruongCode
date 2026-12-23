import { useLayoutEffect, useRef } from 'react';
import type { OpenCodeImportReview } from '../contract';
import { useDialogKeyboard } from '../lib/dialogKeyboard';

export function OpenCodeImportDialog({ review, project, pending, onCancel, onConfirm }: {
  review: OpenCodeImportReview;
  project: string;
  pending: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);
  const recordings = review.recordings ?? 0;
  const files = review.images + review.documents + recordings > 0;
  useDialogKeyboard(panel, { blocked: () => pending, onCancel });
  useLayoutEffect(() => {
    (pending ? panel.current : cancel.current)?.focus();
  }, [pending, review]);

  return (
    <div className="modal-backdrop" onMouseDown={(event) => {
      if (!pending && event.button === 0 && event.currentTarget === event.target) onCancel();
    }}>
      <div ref={panel} role="dialog" aria-modal="true" aria-busy={pending}
        className="panel confirm-dialog conversation-import" tabIndex={-1}
        aria-labelledby="conversation-import-title"
        aria-describedby="conversation-import-project conversation-import-counts conversation-import-files conversation-import-send"
        onKeyDown={(event) => {
          if (event.key === 'Enter' && (event.repeat || event.nativeEvent.isComposing)) event.preventDefault();
          // WebKit may otherwise skip buttons with keyboard navigation off.
          if (event.key !== 'Tab' || event.defaultPrevented || pending) return;
          event.preventDefault();
          (document.activeElement === cancel.current ? confirm.current : cancel.current)?.focus();
        }}>
        <h3 id="conversation-import-title">Import OpenCode conversation?</h3>
        <p id="conversation-import-project">Create a new chat in <strong><bdi>{project}</bdi></strong>.</p>
        <dl id="conversation-import-counts">
          <div><dt>Messages</dt><dd>{review.messages.toLocaleString()}</dd></div>
          <div><dt>Images</dt><dd>{review.images.toLocaleString()}</dd></div>
          <div><dt>PDFs</dt><dd>{review.documents.toLocaleString()}</dd></div>
          {recordings > 0 && <div><dt>Recordings</dt><dd>{recordings.toLocaleString()}</dd></div>}
          <div><dt>Attachment size</dt><dd>{review.attachmentBytes.toLocaleString()} {review.attachmentBytes === 1 ? 'byte' : 'bytes'}</dd></div>
        </dl>
        <p id="conversation-import-files">
          {recordings ? 'Supported embedded audio or video, images and PDFs will be saved in the new chat with the text.'
            : files ? 'Only supported images and PDFs embedded in user messages will be included with the text.'
            : 'No supported embedded images or PDFs were found. Only message text will be imported.'}
        </p>
        <p id="conversation-import-send">
          Nothing is sent now. Continuing this chat can send {files ? 'text and attachments' : 'the imported text'} to your model provider.
        </p>
        <div className="confirm-actions">
          <button type="button" className="button button-quiet" disabled={pending} ref={cancel}
            onClick={onCancel}>Cancel</button>
          <button type="button" className="button button-primary" disabled={pending} ref={confirm}
            onClick={onConfirm}>{pending ? 'Importing…' : files ? 'Import with files' : 'Import text only'}</button>
        </div>
      </div>
    </div>
  );
}
