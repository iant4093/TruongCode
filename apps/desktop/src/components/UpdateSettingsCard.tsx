// Updates card in Settings, closely modeled on TruongTemplate's
// `UpdateSettingsCard` (Codex Dark). The native updater host commands own the
// download, signature verification, install lock and relaunch; this component
// renders the pure `UpdateState` reducer from `lib/update.ts` and adds an inline
// restart confirmation (installing cancels any active turn).
import { useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import {
  AlertTriangle,
  CircleAlert,
  CircleCheck,
  Download,
  ExternalLink,
  RefreshCw,
} from 'lucide-react';
import type { UpdateState } from '../lib/update';
import {
  canCheckForUpdates,
  canInstallUpdate,
  describeUpdateProgress,
  formatBytes,
  isUpdateInFlight,
  updateFeedOutcome,
  versionLabel,
} from '../lib/update';
import { openExternalUrl } from '../lib/tauri';
import { Badge, Spinner } from './ui';

export const RELEASES_URL = 'https://github.com/iant4093/TruongCode/releases';

export function UpdateSettingsCard({
  children,
  appVersion,
  update,
  busy,
  onCheck,
  onRequestInstall,
  onCancelInstall,
  onConfirmInstall,
}: {
  children?: ReactNode;
  appVersion: string | null;
  update: UpdateState;
  /** True while an agent turn is running (it would be cancelled by a restart). */
  busy: boolean;
  onCheck: () => void;
  onRequestInstall: () => void;
  onCancelInstall: () => void;
  onConfirmInstall: (acknowledged: boolean) => void;
}) {
  const [linkError, setLinkError] = useState<string | null>(null);
  const phase = update.phase;
  const [accepted, setAccepted] = useState<UpdateState['review']>();
  const acknowledgement = !!update.review && accepted === update.review;
  const items = update.review?.items ?? [];
  const confirmation = useRef<HTMLDivElement>(null);
  const request = useRef<HTMLButtonElement>(null);
  const title = useId();
  const warning = useId();
  const previous = useRef(phase);
  useLayoutEffect(() => {
    const was = previous.current;
    previous.current = phase;
    if (phase === 'confirming') {
      confirmation.current?.focus();
    } else if (was === 'confirming' && phase === 'available' && document.activeElement === document.body) {
      request.current?.focus();
    }
  }, [phase]);
  const outcome = updateFeedOutcome(update.feed);
  const current = versionLabel(appVersion);
  const releaseVersion = outcome?.kind === 'available' ? versionLabel(outcome.version) : '';
  const releaseNotes = outcome?.kind === 'available' ? (outcome.notes ?? '') : '';
  const unavailableMessage = outcome?.kind === 'unavailable' ? outcome.message : '';
  const checking = phase === 'checking';
  const inFlight = isUpdateInFlight(phase);
  const canCheck = canCheckForUpdates(phase);
  const canInstall = canInstallUpdate(update);
  const installError = phase === 'error' && update.feed?.available === true;
  const errorMessage =
    phase === 'error' ? (update.error ?? 'The updater did not respond. Try again in a moment.') : '';
  const showRelease = outcome?.kind === 'available';
  const installing = phase === 'installing';
  const progress = describeUpdateProgress(update.progress);
  const percent = installing ? 100 : progress.percent;
  const barWidth = percent !== null ? `${percent}%` : '36%';
  const indeterminate = !installing && percent === null && phase === 'downloading';
  const gaugeBytes = installing
    ? update.progress?.finished
      ? progress.bytes
      : update.progress && update.progress.downloaded > 0
        ? `Download complete · ${formatBytes(update.progress.downloaded)}`
        : 'Download complete'
    : progress.bytes;
  const gaugeAria = installing
    ? 'Download complete; installing and restarting'
    : progress.aria;

  return (
    <div className="card update-card">
      <div className="card-body stack-md">
        <div className="row-between update-head">
          <div className="update-head-copy">
            <div className="update-app-name">
              {current ? `TruongCode ${current}` : 'TruongCode desktop'}
            </div>
            <div className="muted update-description">
              Checks signed releases from GitHub Releases and verifies signatures before installing.
            </div>
          </div>
          <div className="row update-actions">
            <button
              type="button"
              className="button"
              disabled={inFlight}
              onClick={() => {
                setLinkError(null);
                void openExternalUrl(RELEASES_URL).catch(() => {
                  setLinkError('Could not open GitHub Releases in your browser.');
                });
              }}
            >
              <ExternalLink size={14} aria-hidden="true" />
              GitHub Releases
            </button>
            <button
              type="button"
              className="button button-primary"
              disabled={!canCheck}
              onClick={onCheck}
            >
              <RefreshCw
                size={14}
                className={checking ? 'spin' : undefined}
                aria-hidden="true"
              />
              {checking ? 'Checking…' : 'Check for Updates'}
            </button>
          </div>
        </div>

        {children}

        {linkError && (
          <div className="error-banner update-banner" role="alert">
            <CircleAlert size={14} aria-hidden="true" />
            <span>{linkError}</span>
          </div>
        )}

        {phase !== 'idle' && (
          <div className="update-result" aria-live="polite">
            {checking && (
              <div className="row muted update-checking">
                <Spinner size={14} />
                <span>Checking the signed release feed…</span>
              </div>
            )}

            {phase === 'up-to-date' && (
              <div className="update-status-row">
                <CircleCheck size={15} className="update-ok-icon" aria-hidden="true" />
                <span>
                  You are running the latest version{current ? ` (${current})` : ''}.
                </span>
              </div>
            )}

            {phase === 'unavailable' && (
              <div className="warn-banner update-banner">
                <AlertTriangle size={14} aria-hidden="true" />
                <span>{unavailableMessage || 'The release feed could not be read.'}</span>
              </div>
            )}

            {phase === 'error' && !showRelease && (
              <div className="error-banner update-banner" role="alert">
                <CircleAlert size={14} aria-hidden="true" />
                <span>{errorMessage}</span>
              </div>
            )}

            {showRelease && (
              <div className="stack-md update-release">
                <div className="row-between update-release-head">
                  <div className="row update-release-title">
                    <Badge tone="ok">Update Available</Badge>
                    <strong>{releaseVersion || 'New version'}</strong>
                  </div>
                  {phase === 'available' && (
                    <button
                      ref={request}
                      type="button"
                      className="button button-primary"
                      disabled={!canInstall}
                      onClick={onRequestInstall}
                    >
                      <Download size={14} aria-hidden="true" />
                      Download &amp; Install Update
                    </button>
                  )}
                  {phase === 'error' && (
                    <button
                      type="button"
                      className="button button-primary"
                      disabled={!canInstall}
                      onClick={onRequestInstall}
                    >
                      <Download size={14} aria-hidden="true" />
                      Try install again
                    </button>
                  )}
                </div>

                {installError && errorMessage && (
                  <div className="error-banner update-banner" role="alert">
                    <CircleAlert size={14} aria-hidden="true" />
                    <span>{errorMessage}</span>
                  </div>
                )}

                {update.reviewChanged && (
                  <div className="update-caution" role="status">
                    Your work changed. Review the restart again before installing.
                  </div>
                )}

                {busy && phase === 'available' && (
                  <div className="update-caution">
                    <AlertTriangle size={13} aria-hidden="true" />
                    <span>A turn is in flight — installing the update will cancel it.</span>
                  </div>
                )}

                {releaseNotes && <pre className="update-notes mono">{releaseNotes}</pre>}

                {phase === 'confirming' && (
                  <div ref={confirmation} className="warn-banner update-confirm" role="group"
                    aria-labelledby={title} aria-describedby={warning} tabIndex={-1}
                    onKeyDown={(event) => {
                      if (event.nativeEvent.isComposing || event.keyCode === 229) return;
                      if (event.key === 'Escape' && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
                        event.preventDefault();
                        event.stopPropagation();
                        if (!event.repeat) onCancelInstall();
                      } else if (event.repeat && (event.key === 'Enter' || event.key === ' ')) {
                        event.preventDefault();
                        event.stopPropagation();
                      }
                    }}>
                    <div className="update-confirm-copy">
                      <div className="update-confirm-title">
                        <AlertTriangle size={14} aria-hidden="true" />
                        <strong id={title}>Restart and install {releaseVersion || 'this update'}?</strong>
                      </div>
                      <div className="update-confirm-text" id={warning}>
                        Save your work before restarting. Open terminals will close. Unsent attachments and quotes will be cleared.{' '}
                        {busy
                          ? 'A turn is in flight and will be cancelled first.'
                          : 'Any active turn is cancelled first.'}{' '}
                        Running workers and jobs may stop. TruongCode will install the signed update and relaunch.
                      </div>
                      {items.length > 0 && (
                        <>
                          <ul className="update-work">
                            {items.map((item) => <li key={item}>{item}</li>)}
                          </ul>
                          <label className="update-acknowledge">
                            <input type="checkbox" checked={acknowledgement}
                              onChange={(event) => setAccepted(event.target.checked ? update.review : undefined)} />
                            <span>I’ve saved what I need and I’m ready to restart.</span>
                          </label>
                        </>
                      )}
                    </div>
                    <div className="row update-confirm-actions">
                      <button type="button" className="button" onClick={onCancelInstall}>
                        Cancel
                      </button>
                      <button
                        type="button"
                        className="button button-primary"
                        disabled={!update.review || (items.length > 0 && !acknowledgement)}
                        onClick={() => onConfirmInstall(acknowledgement)}
                      >
                        <Download size={14} aria-hidden="true" />
                        Restart &amp; Install
                      </button>
                    </div>
                  </div>
                )}

                {inFlight && (
                  <div className="update-progress-wrap" role="status">
                    <div className="row-between update-progress-head">
                      <span className="row update-progress-label">
                        <Spinner size={14} />
                        <span>
                          {installing
                            ? 'Installing and restarting…'
                            : `Downloading${releaseVersion ? ` ${releaseVersion}` : ' update'}…`}
                        </span>
                      </span>
                      <span className="tabular muted update-percent">
                        {installing ? '100%' : percent !== null ? `${percent}%` : 'size unknown'}
                      </span>
                    </div>
                    <div
                      className="progress-bar"
                      role="progressbar"
                      aria-label="Update download progress"
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuenow={percent ?? undefined}
                      aria-valuetext={gaugeAria}
                    >
                      <div
                        className={indeterminate ? 'is-indeterminate' : undefined}
                        style={{ width: barWidth }}
                      />
                    </div>
                    <div className="row-between update-progress-meta muted">
                      <span>{gaugeBytes}</span>
                      <span>
                        {installing
                          ? 'Signature verified · relaunching when ready'
                          : 'Verifying signature before installing'}
                      </span>
                    </div>
                  </div>
                )}
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
