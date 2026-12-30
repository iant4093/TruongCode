import { useEffect, useId, useImperativeHandle, useLayoutEffect, useRef, useState, type Ref } from 'react';
import { MessageSquarePlus, Undo2 } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import type { QuoteDraft } from '../lib/messageQuotes';
import { MAX_REVIEW_COMMENT_BODY, reviewCommentBodyLength, validateReviewCommentBody } from '../lib/reviewComments';
import {
  currentSourceComment, sourceCommentId, sourceCommentQuote, loadedSourceFingerprint, sourceLineLabel,
  type SourceComment, type SourceCommentActions, type SourceRange,
} from '../lib/sourceComments';
import { CHANGED_SOURCE_COMMENT } from '../lib/sourceCommentStorage';
import { CommentField } from './CommentField';

export function useSourceFingerprint(file: WorkspaceFileContent, enabled: boolean, initial?: string): string | null {
  const [confirmed, setConfirmed] = useState(() => initial ? { file, value: initial } : null);
  useEffect(() => {
    if (!enabled || confirmed?.file === file) return;
    let active = true;
    void loadedSourceFingerprint(file).then((value) => {
      if (active) setConfirmed({ file, value });
    });
    return () => { active = false; };
  }, [file, enabled, confirmed]);
  return confirmed?.file === file ? confirmed.value : null;
}

type Editor = {
  note: SourceComment;
  creating: boolean;
  original: SourceComment;
  file: WorkspaceFileContent;
  owner?: object;
};
type Caret = Parameters<HTMLTextAreaElement['setSelectionRange']>;
type Discarded = { editor: Editor; caret: Caret };
export type BeginSourceComment = (range: SourceRange) => boolean;

function sameComment(note: SourceComment, original: SourceComment) {
  return note.id === original.id && note.body === original.body && note.fingerprint === original.fingerprint &&
    note.first === original.first && note.last === original.last;
}

/** Keep the editor out of the code rows. Native selections and find ranges
 * must contain only the original source, including when syntax colors load. */
export function SourceComments({
  actions, file, lines, fingerprint, range, suspended, ready, onLocate, onAdd, onEditing, beginComment,
}: {
  actions: SourceCommentActions;
  file: WorkspaceFileContent;
  lines: readonly string[];
  fingerprint: string | null;
  range: SourceRange | null;
  suspended?: boolean;
  ready: () => boolean;
  onLocate: (range: SourceRange, focus: boolean) => void;
  onEditing: (editing: boolean) => void;
  onAdd: (draft: QuoteDraft, note: SourceComment) => void;
  beginComment?: Ref<BeginSourceComment>;
}) {
  const reveal = actions.reveal;
  const [open, setOpen] = useState(() => !!reveal && !suspended && currentSourceComment(reveal, fingerprint, file, lines) &&
    actions.items.some(note => sameComment(note, reveal)));
  const [editor, setEditor] = useState<Editor | null>(null);
  const [discarded, setDiscarded] = useState<Discarded | null>(null);
  const restoreCaret = useRef<Caret | null>(null);
  const [removed, setRemoved] = useState<{ note: SourceComment; index: number } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const pending = useRef(false);
  const sectionId = useId();
  const controls = useRef<HTMLDivElement>(null);
  const focusAfter = useRef<string | null>(null);
  const notes = actions.items;
  const busy = saving || suspended || !fingerprint || !ready();
  const available = useRef(ready);
  useLayoutEffect(() => { available.current = suspended ? () => false : ready; });
  const current = (note: SourceComment) => currentSourceComment(note, fingerprint, file, lines);
  const draft = editor?.note;
  const outdated = draft && !current(draft);
  const count = reviewCommentBodyLength(draft?.body);
  const over = count > MAX_REVIEW_COMMENT_BODY;
  const editing = !!editor;

  // The project owner changes with the active chat, tab and file revision.
  // A discarded edit must also still refer to its original saved comment.
  function recoverable(edit: Editor) {
    return !!edit.owner && edit.owner === actions.project?.owner && edit.file === file && current(edit.note) &&
      (edit.creating ? !notes.some(note => note.id === edit.note.id)
        : notes.some(note => sameComment(note, edit.original)));
  }
  const canRestore = discarded && recoverable(discarded.editor);
  useLayoutEffect(() => {
    if (discarded && !canRestore) {
      setDiscarded(null);
      if (!editor && !removed && !notes.length) setOpen(false);
    }
  }, [discarded, canRestore, editor, removed, notes.length]);

  // Initial focus lands on the safe line button, never Edit, Delete or
  // Add to chat. Opening the list again or refreshing must not replay it.
  useLayoutEffect(() => {
    if (!open || !reveal || busy) return;
    const button = controls.current?.querySelector<HTMLButtonElement>('[data-source-reveal] .source-comment-location');
    button?.closest('article')?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    button?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    button?.focus({ preventScroll: true });
  }, []);

  // While editing, keep the raw selection shortcut and button out of the
  // way. A typed note must never be lost to a different capture action.
  useLayoutEffect(() => {
    if (!editing) return;
    onEditing(true);
    return () => onEditing(false);
  }, [editing, onEditing]);

  useLayoutEffect(() => {
    const key = focusAfter.current;
    if (!key || suspended) return;
    focusAfter.current = null;
    if (key === 'editor' && draft && current(draft)) onLocate(draft, false);
    const target = controls.current?.querySelector<HTMLElement>('[data-source-focus="' + key + '"]');
    target?.focus();
    if (key === 'editor' && target instanceof HTMLTextAreaElement && restoreCaret.current) {
      target.setSelectionRange(...restoreCaret.current);
      restoreCaret.current = null;
    }
  });

  function edit(note: SourceComment, creating = false) {
    if (suspended || !ready()) return false;
    setOpen(true);
    setError(null);
    setDiscarded(null);
    setEditor({ note, creating, original: editor?.original ?? note, file, owner: actions.project?.owner });
    focusAfter.current = 'editor';
    return true;
  }

  // A focused line need not have a selection. Use the same editor and
  // revision checks without first changing the toolbar's selected range.
  function create(range: SourceRange) {
    if (editor || pending.current || busy || !fingerprint || !controls.current?.isConnected) return false;
    const note = { id: sourceCommentId(), body: '', ...range, fingerprint };
    return current(note) && edit(note, true);
  }
  useImperativeHandle(beginComment, () => create);

  function closeEditor() {
    if (!editor || pending.current) return;
    const input = controls.current?.querySelector<HTMLTextAreaElement>('[data-source-focus="editor"]');
    const dirty = editor.creating ? !!editor.note.body.trim() : !sameComment(editor.note, editor.original);
    const keep = input && dirty && !busy && ready() && recoverable(editor) && actions.project?.current();
    if (keep) {
      setDiscarded({ editor, caret: [input.selectionStart, input.selectionEnd, input.selectionDirection] });
    }
    const target = notes.find(note => note.id === editor.note.id);
    focusAfter.current = target?.id ?? (notes.length ? 'list' : 'new');
    setEditor(null);
    setError(null);
    if (!keep && !notes.length && !removed) setOpen(false);
  }

  function restoreEditor() {
    if (!discarded || !canRestore || busy || pending.current || !controls.current?.isConnected ||
        !ready() || !actions.project?.current()) return;
    setEditor(discarded.editor);
    setDiscarded(null);
    setError(null);
    restoreCaret.current = discarded.caret;
    focusAfter.current = 'editor';
  }

  async function commit(save: () => string | null | Promise<string | null>, done: () => void) {
    if (busy || pending.current || !ready()) return;
    pending.current = true;
    setSaving(true);
    try {
      const problem = await save();
      setError(problem);
      if (!problem) done();
    } catch {
      setError('Could not save the comment. Try again.');
    } finally {
      pending.current = false;
      setSaving(false);
    }
  }

  function write(next: SourceComment[], id: string, done: () => void) {
    void commit(() => actions.save(next, id, () => !!controls.current?.isConnected && available.current()), done);
  }

  function submit() {
    if (!editor || !draft || !current(draft) || busy) return;
    const result = validateReviewCommentBody(draft.body);
    if (!result.ok) {
      setError(result.message);
      return;
    }
    const saved = { ...draft, body: result.body };
    if (!editor.creating && !notes.some(note => sameComment(note, editor.original))) {
      setError(CHANGED_SOURCE_COMMENT);
      return;
    }
    write(editor.creating ? [...notes, saved] : notes.map(note => note.id === saved.id ? saved : note), saved.id, () => {
      setEditor(null);
      setRemoved(null);
      focusAfter.current = saved.id;
    });
  }

  function remove(note: SourceComment, index: number) {
    write(notes.filter(item => item.id !== note.id), note.id, () => {
      setRemoved({ note, index });
      focusAfter.current = 'undo';
    });
  }

  function undo() {
    if (!removed) return;
    const restored = [...notes];
    // Restore the original fingerprint even if the file changed since deletion.
    restored.splice(removed.index, 0, removed.note);
    write(restored, removed.note.id, () => {
      focusAfter.current = removed.note.id;
      setRemoved(null);
    });
  }

  function attach(note: SourceComment) {
    if (busy || !ready()) return;
    const quote = sourceCommentQuote(note, fingerprint, file, lines);
    if (typeof quote === 'string') setError(quote);
    else {
      setError(null);
      onAdd(quote, note);
    }
  }

  return (
    <div className="source-comments" ref={controls} data-source-ready={!busy}>
      {!editor && (
        <button className="button button-quiet" type="button" data-source-focus="new"
          disabled={busy || !range}
          title={range ? 'Comment on ' + sourceLineLabel(range).toLowerCase() : 'Select source lines to comment'}
          onClick={() => { if (range) create(range); }}>
          <MessageSquarePlus size={14} aria-hidden /> Comment
        </button>
      )}
      {!editor && (notes.length > 0 || removed || open || actions.repair) && (
        <button className="button button-quiet" type="button" data-source-focus="list"
          disabled={saving}
          aria-expanded={open} aria-controls={open ? sectionId : undefined}
          onClick={() => setOpen((value) => !value)}>
          Comments ({notes.length})
        </button>
      )}
      {open && (
        <section className="source-comment-panel" id={sectionId} aria-label="File comments" data-editing={editing}>
          <div className="source-comment-heading">
            <span>{actions.draft ? 'Draft comments stay in this window until the chat starts.' :
              'Saved locally for this chat. Only comments you attach are included in a prompt.'}</span>
            {!!fingerprint && fingerprint.startsWith('live-') && (
              <span>Reattach comments after reopening this file.</span>
            )}
          </div>
          {editor && draft ? (
            <div data-source-editor>
              <label className="source-comment-label" htmlFor={sectionId + '-input'}>
                {editor.creating ? 'Comment on ' : 'Edit comment on '}{sourceLineLabel(draft).toLowerCase()}
              </label>
              <CommentField project={busy || outdated ? undefined : actions.project}
                commentKey={draft.id} limit={MAX_REVIEW_COMMENT_BODY}
                className="source-comment-input" id={sectionId + '-input'} data-source-focus="editor"
                rows={3} value={draft.body} readOnly={saving} aria-invalid={over} aria-describedby={sectionId + '-hint'}
                onChange={(event) => {
                  setEditor({ ...editor, note: { ...draft, body: event.currentTarget.value } });
                  setError(null);
                }}
                onKeyDown={(event) => {
                  if (event.key !== 'Enter' || event.shiftKey || event.nativeEvent.isComposing ||
                      event.keyCode === 229 || suspended) return;
                  event.preventDefault();
                  event.stopPropagation();
                  if (!event.repeat) submit();
                }} />
              {outdated && !busy && (
                <div role="status">File changed. Select the current lines to reattach this comment.</div>
              )}
              <div className="source-comment-controls">
                <span className={over ? 'source-comment-error' : 'muted'} id={sectionId + '-hint'}>
                  {count.toLocaleString()} / {MAX_REVIEW_COMMENT_BODY.toLocaleString()} · Shift+Enter for a new line
                </span>
                {range && (outdated || range.first !== draft.first || range.last !== draft.last) && (
                  <button className="button button-quiet" type="button" disabled={busy} onClick={() => {
                    if (fingerprint && ready()) edit({ ...draft, ...range, fingerprint }, editor.creating);
                  }}>Use {sourceLineLabel(range).toLowerCase()}</button>
                )}
                <button className="button button-quiet" type="button" data-source-cancel disabled={saving} onClick={closeEditor}>Cancel</button>
                <button className="button button-primary" type="button" disabled={busy || outdated || over || !count}
                  onClick={submit}>Save comment</button>
              </div>
            </div>
          ) : (
            <>
              {canRestore && (
                <div className="source-comment-controls">
                  <span role="status">{discarded.editor.creating ? 'Comment discarded.' : 'Edits discarded.'}</span>
                  <button className="button button-quiet" type="button" disabled={busy} onClick={restoreEditor}>
                    <Undo2 size={14} aria-hidden /> Undo discard
                  </button>
                </div>
              )}
              {removed && (
                <div className="source-comment-controls">
                  <span role="status">Comment deleted.</span>
                  <button className="button button-quiet" data-source-focus="undo" type="button"
                    disabled={busy} onClick={undo}><Undo2 size={14} aria-hidden /> Undo delete</button>
                </div>
              )}
              {notes.map((note, index) => {
                const attached = current(note);
                const label = sourceLineLabel(note);
                return (
                  <article className="source-comment" key={note.id} data-source-current={attached}
                    data-source-reveal={reveal && sameComment(note, reveal) || undefined}>
                    <div className="source-comment-controls">
                      <button className="source-comment-location" type="button" disabled={busy || !attached}
                        aria-describedby={sectionId + '-text-' + index} title="Show these lines"
                        onKeyDown={event => {
                          // Holding Enter on Show in File must not also arm a line selection.
                          if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
                        }}
                        onClick={() => {
                          if (ready()) onLocate(note, true);
                        }}>{label}</button>
                      <button className="button button-quiet" type="button" data-source-focus={note.id}
                        disabled={busy} onClick={() => edit(note)}>Edit</button>
                      <button className="button button-quiet" type="button" disabled={busy}
                        onClick={() => remove(note, index)}>Delete</button>
                      <button className="button button-quiet" type="button" disabled={busy || !attached}
                        onClick={() => attach(note)}>Add to chat</button>
                    </div>
                    {!attached && !busy && <span>File changed. Edit to reattach this comment.</span>}
                    <p id={sectionId + '-text-' + index}>{note.body}</p>
                  </article>
                );
              })}
            </>
          )}
          {error && <div role="alert" className="source-comment-error">{error}</div>}
          {actions.repair && (
            <div className="source-comment-controls">
              <span>Restore sync using the file comments saved on this device. Your draft stays open.</span>
              <button className="button button-quiet" type="button" disabled={busy}
                onClick={() => { if (actions.repair) void commit(actions.repair, () => {
                  if (editor) focusAfter.current = 'editor';
                }); }}>Use saved comments</button>
            </div>
          )}
        </section>
      )}
    </div>
  );
}
