// Settings view: template `.settings-view` with the Updates card (signed
// GitHub Releases), a Workspace card and a Model & provider entry that reopens
// the guided setup. Reachable in loading/setup/ready so updates can be checked
// before the runtime is ready.
import { ArrowLeft, FolderOpen, KeyRound } from 'lucide-react';
import type { WorkbenchState } from '../lib/workbench';
import type { UpdateState } from '../lib/update';
import { isUpdateInFlight, versionLabel } from '../lib/update';
import { modeLabel, modelDisplayName } from '../lib/format';
import type { ShellPhase } from './Sidebar';
import { UpdateSettingsCard } from './UpdateSettingsCard';
import { Badge, SectionTitle, ViewHeader } from './ui';

export function SettingsView({
  appVersion,
  phase,
  board,
  update,
  onCheckUpdates,
  onRequestInstall,
  onCancelInstall,
  onConfirmInstall,
  onOpenWorkspace,
  onOpenSetup,
  onBack,
}: {
  appVersion: string | null;
  phase: ShellPhase;
  board: WorkbenchState;
  update: UpdateState;
  onCheckUpdates: () => void;
  onRequestInstall: () => void;
  onCancelInstall: () => void;
  onConfirmInstall: () => void;
  onOpenWorkspace: () => void;
  onOpenSetup: () => void;
  onBack: () => void;
}) {
  const current = versionLabel(appVersion);
  const inFlight = isUpdateInFlight(update.phase);
  const runtimeTone = phase === 'ready' ? 'ok' : phase === 'setup' ? 'warn' : 'muted';
  const runtimeLabel =
    phase === 'ready' ? 'Connected' : phase === 'setup' ? 'Get started' : 'Starting…';
  const activeModel = board.models.find((model) => model.id === board.modelId) ?? null;
  const providerLabel =
    activeModel === null
      ? null
      : activeModel.provider === 'anthropic'
        ? 'Anthropic'
        : activeModel.provider === 'openai'
          ? 'OpenAI'
          : activeModel.provider;
  const canChangeSetup = phase === 'ready' && !board.busy && !inFlight;

  return (
    <div className="settings-view">
      <ViewHeader
        title="Settings"
        subtitle={current ? `TruongCode ${current}` : 'TruongCode desktop'}
        actions={
          <button
            type="button"
            className="button button-quiet"
            onClick={onBack}
            disabled={inFlight}
            title={
              inFlight
                ? 'An update is installing — the app will relaunch when it finishes'
                : 'Back to the workbench'
            }
          >
            <ArrowLeft size={14} aria-hidden="true" />
            Back to workbench
          </button>
        }
      />

      <SectionTitle>Updates</SectionTitle>
      <UpdateSettingsCard
        appVersion={appVersion}
        update={update}
        busy={board.busy}
        onCheck={onCheckUpdates}
        onRequestInstall={onRequestInstall}
        onCancelInstall={onCancelInstall}
        onConfirmInstall={onConfirmInstall}
      />

      <SectionTitle>Workspace</SectionTitle>
      <div className="card">
        <div className="card-body stack-md">
          <div className="row-between">
            <div>
              <div className="settings-card-title">Current workspace</div>
              <div className="muted settings-card-description">
                Sessions, snapshots and agent files stay local to this folder.
              </div>
            </div>
            <button
              type="button"
              className="button"
              onClick={onOpenWorkspace}
              disabled={inFlight || phase === 'loading'}
              title={
                inFlight
                  ? 'An update is installing — the app will relaunch when it finishes'
                  : phase === 'loading'
                    ? 'The runtime is still starting'
                    : 'Open another workspace'
              }
            >
              <FolderOpen size={14} aria-hidden="true" />
              Open workspace
            </button>
          </div>
          <div
            className="workspace-path-box mono"
            title={board.workspacePath || 'No workspace selected'}
          >
            {board.workspacePath || 'No workspace selected'}
          </div>
          <div className="row row-wrap settings-meta">
            <Badge tone={runtimeTone}>{runtimeLabel}</Badge>
            {phase === 'ready' && <Badge>{modeLabel(board.mode)} mode</Badge>}
            {board.modelId && (
              <Badge title={board.modelId}>{modelDisplayName(board.modelId)}</Badge>
            )}
            {phase === 'ready' && (
              <Badge>
                {board.sessions.length} {board.sessions.length === 1 ? 'session' : 'sessions'}
              </Badge>
            )}
            {phase === 'setup' && (
              <span className="muted">
                Connect a provider in the workbench to start a session; updates stay available
                here.
              </span>
            )}
          </div>
        </div>
      </div>

      <SectionTitle>Model &amp; provider</SectionTitle>
      <div className="card">
        <div className="card-body stack-md">
          <div className="row-between">
            <div>
              <div className="settings-card-title">Provider, API key and default model</div>
              <div className="muted settings-card-description">
                Connect a different provider, rotate your API key, or choose another default
                model.
              </div>
            </div>
            <button
              type="button"
              className="button"
              onClick={onOpenSetup}
              disabled={!canChangeSetup}
              title={
                phase !== 'ready'
                  ? 'Finish first-run setup before changing the provider'
                  : board.busy
                    ? 'Cancel or finish the active turn before changing setup'
                    : inFlight
                      ? 'An update is installing — the app will relaunch when it finishes'
                      : 'Open guided setup to change provider, API key or default model'
              }
            >
              <KeyRound size={14} aria-hidden="true" />
              Change setup
            </button>
          </div>
          <div className="row row-wrap settings-meta">
            {providerLabel !== null && <Badge>{providerLabel}</Badge>}
            {board.modelId ? (
              <Badge title={board.modelId}>{modelDisplayName(board.modelId)}</Badge>
            ) : (
              <Badge tone="warn">No model configured</Badge>
            )}
            {canChangeSetup && (
              <span className="muted">
                The same guided flow can switch provider, key, model and workspace at any time.
              </span>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
