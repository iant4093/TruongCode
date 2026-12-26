// OpenCode MCP config import review + error dialogs (T29).
//
// The review dialog shows exactly what `preview_opencode_mcp_import` returned:
// per-server name, kind (Local/Remote), command line or display-sanitized URL,
// env/header **key counts and names only** (never values), enabled/disabled,
// an explicit "Replaces existing" warning, and unsupported-field notices. All
// importable servers start selected; non-importable rows stay visible but their
// checkbox is disabled with the blocking reason. Confirm applies the reviewed
// selection through the host's guarded live-config path; failures keep the
// dialog open with an inline error. The error dialog covers picker/preview
// failures (invalid JSON, missing file, no servers, …).
import { useEffect, useRef, useState } from 'react';
import { AlertTriangle, FileJson, Info, X } from 'lucide-react';
import type { McpImportPreview, McpImportServerPreview } from '../contract';
import {
  mcpImportConfirmLabel,
  mcpImportCountLabel,
  mcpImportInitialSelection,
  mcpImportKeyCountLabel,
  mcpImportKindLabel,
  mcpProtocolOption,
  mcpImportOrderedSelection,
  mcpImportReplacementCount,
  mcpImportToggleSelection,
} from '../lib/settings';
import { mcpTimeoutSummary } from '../lib/mcpTimeouts';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { Badge, Spinner } from './ui';

function RowNotices({ server }: { server: McpImportServerPreview }) {
  if (server.notices.length === 0) return null;
  return (
    <span className="mcp-import-row-notices">
      {server.notices.map((notice, index) => (
        <span
          key={`${index}-${notice}`}
          className={`mcp-import-notice${server.importable ? '' : ' is-blocking'}`}
        >
          {server.importable ? (
            <Info size={12} aria-hidden="true" />
          ) : (
            <AlertTriangle size={12} aria-hidden="true" />
          )}
          <span>{notice}</span>
        </span>
      ))}
    </span>
  );
}

/**
 * Review dialog for one previewed OpenCode MCP import. `onImport` resolves with
 * the clean host error string, or `null` on success (the parent closes the
 * dialog, refreshes settings and toasts).
 */
export function McpImportModal({
  preview,
  disabled = false,
  onCancel,
  onImport,
}: {
  preview: McpImportPreview;
  /** True while a turn is running / an update install is in flight. */
  disabled?: boolean;
  onCancel: () => void;
  onImport: (names: string[]) => Promise<string | null>;
}) {
  const [selected, setSelected] = useState<string[]>(() => mcpImportInitialSelection(preview));
  const [importing, setImporting] = useState(false);
  const [serverError, setServerError] = useState<string | null>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const importingRef = useRef(importing);
  importingRef.current = importing;

  useDialogKeyboard(panelRef, {
    blocked: () => importingRef.current,
    onCancel,
  });

  useEffect(() => {
    queueMicrotask(() => {
      const first = panelRef.current?.querySelector<HTMLInputElement>(
        'input[type="checkbox"]:not([disabled])',
      );
      (first ?? panelRef.current)?.focus();
    });
  }, []);

  const ordered = mcpImportOrderedSelection(selected, preview);
  const importableCount = preview.servers.filter((server) => server.importable).length;
  const replacements = mcpImportReplacementCount(selected, preview);
  const busy = importing || disabled;
  const confirmDisabled = busy || ordered.length === 0;

  function toggle(name: string) {
    if (busy) return;
    setSelected((current) => mcpImportToggleSelection(current, name, preview));
    setServerError(null);
  }

  async function confirm() {
    if (confirmDisabled || importing) return;
    setServerError(null);
    setImporting(true);
    const error = await onImport(ordered);
    if (error !== null) {
      setServerError(error);
      setImporting(false);
    }
  }

  let footerHint: string | null = null;
  if (importableCount === 0) {
    footerHint = 'Nothing importable in this file.';
  } else if (ordered.length === 0) {
    footerHint = 'Select at least one server.';
  } else if (replacements > 0) {
    footerHint = `Replaces ${replacements} existing ${replacements === 1 ? 'server' : 'servers'}.`;
  }

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !importing) onCancel();
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog mcp-import-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="mcp-import-title"
        aria-describedby="mcp-import-desc"
        tabIndex={-1}
      >
        <div className="mcp-dialog-heading">
          <span className="mcp-dialog-icon" aria-hidden="true">
            <FileJson size={16} />
          </span>
          <div className="mcp-import-heading-copy">
            <h3 id="mcp-import-title">Import MCP servers</h3>
            <p id="mcp-import-desc" className="muted">
              <span className="mcp-import-file mono">{preview.file_name}</span>
              <span className="mcp-import-desc-sep" aria-hidden="true">
                {' '}
                ·{' '}
              </span>
              {mcpImportCountLabel(preview)}
            </p>
          </div>
          <button
            type="button"
            className="icon-button mcp-import-close"
            onClick={onCancel}
            disabled={importing}
            aria-label="Close import"
            title="Close"
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>

        <div className="mcp-import-path mono" title={preview.path}>
          {preview.path}
        </div>

        {preview.notices.length > 0 && (
          <ul className="mcp-import-file-notices" aria-label="File notes">
            {preview.notices.map((notice, index) => (
              <li key={`${index}-${notice}`}>
                <Info size={12} aria-hidden="true" />
                <span>{notice}</span>
              </li>
            ))}
          </ul>
        )}

        <div className="mcp-import-list" role="group" aria-label="Servers to import">
          {preview.servers.length === 0 ? (
            <p className="muted mcp-import-empty">No servers in this file.</p>
          ) : (
            preview.servers.map((server) => {
              const checked = ordered.includes(server.name);
              const countLabel = mcpImportKeyCountLabel(server);
              const keyNames = server.kind === 'local' ? server.env_keys : server.header_keys;
              const keyField = server.kind === 'local' ? 'env' : 'headers';
              return (
                <label
                  key={server.name}
                  className={`mcp-import-row${server.importable ? '' : ' is-disabled'}${
                    checked ? ' is-selected' : ''
                  }`}
                  data-import-server={server.name}
                >
                  <input
                    type="checkbox"
                    className="mcp-import-check"
                    checked={checked}
                    disabled={busy || !server.importable}
                    onChange={() => toggle(server.name)}
                    aria-label={`Import ${server.name}`}
                  />
                  <span className="mcp-import-row-copy">
                    <span className="mcp-import-row-title">
                      <span className="mcp-import-name mono">{server.name}</span>
                      <Badge>{mcpImportKindLabel(server.kind)}</Badge>
                      {server.importable && (
                        <span title={mcpProtocolOption(server.protocol).hint}>
                          <Badge>Protocol · {mcpProtocolOption(server.protocol).label}</Badge>
                        </span>
                      )}
                      <Badge tone={server.enabled ? 'ok' : 'muted'}>
                        {server.enabled ? 'Enabled' : 'Disabled'}
                      </Badge>
                      {server.replaces_existing && <Badge tone="warn">Replaces existing</Badge>}
                      {countLabel !== null && (
                        <span className="mcp-import-count muted">{countLabel}</span>
                      )}
                    </span>
                    <span className="mcp-import-row-summary mono" title={server.summary}>
                      {server.summary}
                    </span>
                    {server.importable && server.timeout && (
                      <span className="mcp-hint">{mcpTimeoutSummary(server.timeout)}</span>
                    )}
                    {keyNames.length > 0 && (
                      <span className="mcp-import-row-keys muted">
                        {keyField}: {keyNames.join(', ')}
                      </span>
                    )}
                    <RowNotices server={server} />
                  </span>
                </label>
              );
            })
          )}
        </div>

        {serverError !== null && (
          <div className="error-banner mcp-form-error mcp-import-error" role="alert">
            {serverError}
          </div>
        )}
        {importing && (
          <p className="muted workspace-busy mcp-import-working" role="status">
            <Spinner size={13} />
            Importing and reconnecting MCP servers…
          </p>
        )}

        <div className="mcp-import-footer">
          <span className="muted mcp-import-hint" role="status">
            {footerHint ?? 'Unsupported OpenCode fields are skipped with a note.'}
          </span>
          <div className="confirm-actions workspace-actions mcp-import-actions">
            <button type="button" className="button" onClick={onCancel} disabled={importing}>
              Cancel
            </button>
            <button
              type="button"
              className="button button-primary"
              onClick={() => void confirm()}
              disabled={confirmDisabled}
              title={
                ordered.length === 0
                  ? 'Select at least one server'
                  : 'Import selected servers and reconnect MCP'
              }
            >
              {importing ? <Spinner size={14} /> : <FileJson size={14} aria-hidden="true" />}
              {importing ? 'Importing…' : mcpImportConfirmLabel(ordered.length)}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

/**
 * Clean error dialog for a failed picker/preview (invalid JSON, missing file,
 * no MCP servers, oversized file, …). The user can only close it; nothing is
 * written and the MCP list is untouched.
 */
export function McpImportFailureModal({
  fileLabel,
  message,
  onClose,
}: {
  /** Basename of the file the user picked (or `File picker`). */
  fileLabel: string;
  /** Clean backend/picker error message. */
  message: string;
  onClose: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);

  useDialogKeyboard(panelRef, { blocked: () => false, onCancel: onClose });

  useEffect(() => {
    queueMicrotask(() => closeRef.current?.focus());
  }, []);

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog mcp-import-dialog mcp-import-failure-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="mcp-import-failure-title"
        aria-describedby="mcp-import-failure-desc"
        tabIndex={-1}
      >
        <div className="mcp-dialog-heading">
          <span className="mcp-dialog-icon mcp-import-failure-icon" aria-hidden="true">
            <AlertTriangle size={16} />
          </span>
          <div className="mcp-import-heading-copy">
            <h3 id="mcp-import-failure-title">Can’t import MCP servers</h3>
            <p id="mcp-import-failure-desc" className="muted">
              <span className="mcp-import-file mono">{fileLabel}</span>
            </p>
          </div>
          <button
            type="button"
            className="icon-button mcp-import-close"
            onClick={onClose}
            aria-label="Close import error"
            title="Close"
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <div className="error-banner mcp-import-error" role="alert">
          {message}
        </div>
        <div className="mcp-import-footer">
          <span className="muted mcp-import-hint">Nothing was changed.</span>
          <div className="confirm-actions workspace-actions mcp-import-actions">
            <button
              ref={closeRef}
              type="button"
              className="button button-primary"
              onClick={onClose}
            >
              Close
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
