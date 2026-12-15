<script lang="ts">
  // Copper Tide release dialog: version plate, explicit feed check, release
  // notes, signed GitHub Releases promise, download gauge and the restart
  // hand-off. Host I/O lives in `contract.ts` and is orchestrated by App.svelte;
  // this component renders the pure `UpdateState` from `lib/update.ts` and owns
  // the focus trap, Esc handling, focus restoration and inert-safe close rules.
  import { onMount, tick } from 'svelte';
  import MarkdownView from './MarkdownView.svelte';
  import {
    canCloseUpdateDialog,
    canInstallUpdate,
    describeUpdateProgress,
    formatBytes,
    isUpdateInFlight,
    updateFeedOutcome,
    versionLabel,
    type UpdatePhase,
    type UpdateState,
  } from '../lib/update';

  let {
    update,
    currentVersion,
    busy,
    onCheck,
    onRequestInstall,
    onCancelInstall,
    onConfirmInstall,
    onClose,
  }: {
    update: UpdateState;
    currentVersion: string | null;
    busy: boolean;
    onCheck: () => void;
    onRequestInstall: () => void;
    onCancelInstall: () => void;
    onConfirmInstall: () => void;
    onClose: () => void;
  } = $props();

  let panel: HTMLDivElement | undefined = $state();
  let previousFocus: HTMLElement | null = null;
  let destroyed = false;

  const phase = $derived(update.phase);
  const outcome = $derived(updateFeedOutcome(update.feed));
  const installedVersion = $derived(versionLabel(currentVersion));
  const releaseVersion = $derived(
    outcome?.kind === 'available' ? versionLabel(outcome.version) : '',
  );
  const releaseNotes = $derived(outcome?.kind === 'available' ? (outcome.notes ?? '') : '');
  const unavailableMessage = $derived(outcome?.kind === 'unavailable' ? outcome.message : '');
  const installFailed = $derived(phase === 'error' && canInstallUpdate(update));
  const inFlight = $derived(isUpdateInFlight(phase));
  const canClose = $derived(canCloseUpdateDialog(phase));
  const installing = $derived(phase === 'installing');
  const progress = $derived(describeUpdateProgress(update.progress));
  const barPercent = $derived(installing ? 100 : progress.percent);
  const barWidth = $derived(barPercent !== null ? `${barPercent}%` : '36%');
  const gaugeBytes = $derived(
    installing
      ? update.progress?.finished
        ? progress.bytes
        : update.progress && update.progress.downloaded > 0
          ? `Download complete · ${formatBytes(update.progress.downloaded)}`
          : 'Download complete'
      : progress.bytes,
  );
  const gaugeAria = $derived(
    installing ? 'Download complete; installing and restarting' : progress.aria,
  );
  const percentText = $derived(
    installing ? '100%' : progress.percent !== null ? `${progress.percent}%` : 'size unknown',
  );

  const stateTone = $derived.by((): 'idle' | 'copper' | 'mint' | 'warning' | 'danger' => {
    switch (phase) {
      case 'up-to-date':
        return 'mint';
      case 'unavailable':
        return 'warning';
      case 'error':
        return 'danger';
      case 'idle':
        return 'idle';
      default:
        return 'copper';
    }
  });

  const stateKicker = $derived.by((): string => {
    switch (phase) {
      case 'idle':
        return 'READY TO CHECK';
      case 'checking':
        return 'CHECKING THE FEED';
      case 'up-to-date':
        return 'UP TO DATE';
      case 'unavailable':
        return 'FEED UNAVAILABLE';
      case 'available':
        return 'UPDATE AVAILABLE';
      case 'confirming':
        return 'CONFIRM RESTART';
      case 'downloading':
        return 'DOWNLOADING UPDATE';
      case 'installing':
        return 'INSTALLING & RESTARTING';
      case 'error':
        return installFailed ? 'INSTALL FAILED' : 'CHECK FAILED';
    }
  });

  const stateTitle = $derived.by((): string => {
    switch (phase) {
      case 'idle':
        return 'Check the signed release feed.';
      case 'checking':
        return 'Looking for a newer signed build…';
      case 'up-to-date':
        return "You're on the latest release.";
      case 'unavailable':
        return "The release feed couldn't be read.";
      case 'available':
        return releaseVersion
          ? `TruongCode ${releaseVersion} is ready.`
          : 'A newer TruongCode build is ready.';
      case 'confirming':
        return releaseVersion
          ? `Restart and install ${releaseVersion}?`
          : 'Restart and install this update?';
      case 'downloading':
        return releaseVersion ? `Fetching ${releaseVersion}…` : 'Fetching the signed update…';
      case 'installing':
        return 'Installing and restarting…';
      case 'error':
        return installFailed ? "The install didn't start." : "Couldn't check for updates.";
    }
  });

  const stateGlyph = $derived.by((): string => {
    switch (phase) {
      case 'idle':
        return '◇';
      case 'up-to-date':
        return '✓';
      case 'unavailable':
        return '▲';
      case 'available':
        return '↑';
      case 'confirming':
        return '↻';
      case 'error':
        return '✕';
      default:
        return '';
    }
  });

  const showSpinner = $derived(
    phase === 'checking' || phase === 'downloading' || phase === 'installing',
  );

  const liveAnnouncement = $derived.by((): string => {
    switch (phase) {
      case 'idle':
        return 'Update dialog opened. Check for signed updates when ready.';
      case 'checking':
        return 'Checking the signed GitHub Releases feed.';
      case 'up-to-date':
        return 'TruongCode is up to date.';
      case 'unavailable':
        return 'The release feed is unavailable.';
      case 'available':
        return releaseVersion ? `Update ${releaseVersion} is available.` : 'An update is available.';
      case 'confirming':
        return 'Confirm to restart TruongCode and install the update.';
      case 'downloading':
        return 'Downloading the signed update.';
      case 'installing':
        return 'Download complete. Installing and restarting TruongCode.';
      case 'error':
        // The error block itself is role="alert".
        return '';
    }
  });

  function focusable(): HTMLElement[] {
    if (!panel) {
      return [];
    }
    return Array.from(
      panel.querySelectorAll<HTMLElement>(
        'button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex="0"]',
      ),
    );
  }

  function focusPreferred() {
    if (!panel) {
      return;
    }
    const preferred = panel.querySelector<HTMLElement>('[data-autofocus]:not([disabled])');
    (preferred ?? panel).focus();
  }

  function handleWindowKeydown(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      // The dialog owns Escape while mounted; app-level shortcuts stay out.
      event.preventDefault();
      event.stopPropagation();
      if (phase === 'confirming') {
        onCancelInstall();
      } else if (!isUpdateInFlight(phase)) {
        onClose();
      }
      return;
    }
    if (event.key !== 'Tab') {
      return;
    }
    const items = focusable();
    if (items.length === 0) {
      event.preventDefault();
      panel?.focus();
      return;
    }
    const first = items[0];
    const last = items[items.length - 1];
    const active = document.activeElement;
    const inside = panel !== undefined && active instanceof Node && panel.contains(active);
    if (event.shiftKey) {
      if (!inside || active === first) {
        event.preventDefault();
        last.focus();
      }
    } else if (!inside || active === last) {
      event.preventDefault();
      first.focus();
    }
  }

  onMount(() => {
    previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    window.addEventListener('keydown', handleWindowKeydown, true);
    void tick().then(() => {
      if (!destroyed) {
        focusPreferred();
      }
    });
    return () => {
      destroyed = true;
      window.removeEventListener('keydown', handleWindowKeydown, true);
      if (previousFocus && previousFocus.isConnected) {
        previousFocus.focus();
      }
    };
  });

  // When a clicked action disappears or disables itself (check → checking,
  // confirm → downloading, install failure → retry), keep focus inside the
  // dialog by landing on the next preferred control or the dialog itself.
  let lastPhase: UpdatePhase | undefined;
  $effect(() => {
    const next = update.phase;
    if (lastPhase === undefined) {
      lastPhase = next;
      return;
    }
    if (next === lastPhase) {
      return;
    }
    lastPhase = next;
    void tick().then(() => {
      if (destroyed || !panel) {
        return;
      }
      const active = document.activeElement;
      const inside = active instanceof Node && panel.contains(active);
      // Move to the new primary action when focus was on the dialog itself or
      // was dropped by a removed control, but never steal it from a control
      // the user deliberately tabbed to (close button, notes region, …).
      if (!inside || active === panel) {
        focusPreferred();
      }
    });
  });
</script>

<div class="modal-backdrop">
  <div
    class="update-modal"
    bind:this={panel}
    role="dialog"
    aria-modal="true"
    aria-labelledby="update-title"
    aria-describedby="update-desc"
    tabindex="-1"
  >
    <div class="modal-ruler" aria-hidden="true"></div>

    <header class="modal-head">
      <div class="modal-eyebrow">
        <span class="eyebrow-glyph" aria-hidden="true">↑</span>
        <span>RELEASE CHANNEL</span>
        <span class="eyebrow-rule" aria-hidden="true"></span>
        <span class="eyebrow-status">
          {installedVersion ? `INSTALLED ${installedVersion}` : 'INSTALLED VERSION UNKNOWN'}
        </span>
      </div>
      <button
        type="button"
        class="close-btn"
        onclick={onClose}
        disabled={!canClose}
        aria-label="Close update dialog"
        title={canClose ? 'Close update dialog' : 'Install in progress — closing is locked'}
      >
        <span aria-hidden="true">✕</span>
      </button>
      <h2 id="update-title">Keep the workbench current.</h2>
      <p id="update-desc" class="modal-lede">
        Signed builds come from GitHub Releases. TruongCode checks the feed, verifies the update's
        signature, and restarts into the new version only when you ask.
      </p>
    </header>

    <div class="release-plate" role="group" aria-label="Installed build and update source">
      <div class="plate-cell">
        <span class="plate-label">Installed</span>
        <span class="plate-value plate-version">{installedVersion || 'Not reported'}</span>
      </div>
      <div class="plate-cell">
        <span class="plate-label">Source</span>
        <span class="plate-value">GitHub Releases</span>
      </div>
      <div class="plate-cell">
        <span class="plate-label">Signing</span>
        <span class="plate-value plate-trust">
          <span class="trust-glyph" aria-hidden="true">✓</span>
          Verified before install
        </span>
      </div>
    </div>

    <p class="sr-only" role="status" aria-live="polite" aria-atomic="true">{liveAnnouncement}</p>

    <div class="update-body">
      <section class={`state-card tone-${stateTone}`} aria-labelledby="update-state-title">
        <div class="state-head">
          <span class="state-glyph" aria-hidden="true">
            {#if showSpinner}<span class="spinner"></span>{:else}{stateGlyph}{/if}
          </span>
          <div class="state-copy">
            <span class="state-kicker">{stateKicker}</span>
            <h3 id="update-state-title">{stateTitle}</h3>
          </div>
          {#if (phase === 'available' || phase === 'confirming') && installedVersion && releaseVersion}
            <span
              class="version-route"
              aria-label={`Update from ${installedVersion} to ${releaseVersion}`}
            >
              <span class="route-from">{installedVersion}</span>
              <span class="route-arrow" aria-hidden="true">→</span>
              <span class="route-to">{releaseVersion}</span>
            </span>
          {/if}
        </div>

        {#if phase === 'idle'}
          <p class="state-detail">
            Compare {installedVersion || 'the installed build'} with the newest signed release.
            Checking only reads the feed — it never downloads or changes anything on this machine.
          </p>
        {:else if phase === 'checking'}
          <p class="state-detail">
            Reading the signed GitHub Releases feed and comparing it with
            {installedVersion || 'your installed build'}. This only takes a moment.
          </p>
        {:else if phase === 'up-to-date'}
          <p class="state-detail">
            {installedVersion
              ? `TruongCode ${installedVersion} matches`
              : 'This build matches'} the newest signed release on GitHub Releases. Nothing needs
            to download, and nothing will restart.
          </p>
        {:else if phase === 'unavailable'}
          <p class="state-detail">
            The updater answered, but the GitHub Releases feed did not return a usable release.
            Nothing was downloaded or changed on this machine.
          </p>
          {#if unavailableMessage}
            <p class="state-message" role="note">{unavailableMessage}</p>
          {/if}
        {:else if phase === 'available'}
          <p class="state-detail">
            A newer signed release is ready. Review the notes, then choose when to install it.
          </p>
          <div class="notes-block">
            <div class="notes-head">
              <span>Release notes</span>
              <span class="notes-source">GitHub Releases</span>
            </div>
            {#if releaseNotes}
              <!-- svelte-ignore a11y_no_noninteractive_tabindex (keyboard-scrollable notes region) -->
              <div class="notes-body" tabindex="0" role="region" aria-label="Release notes">
                <MarkdownView text={releaseNotes} />
              </div>
            {:else}
              <p class="notes-body notes-empty">This release was published without notes.</p>
            {/if}
          </div>
          <div class="caution" class:caution-busy={busy} role="note">
            <span class="caution-glyph" aria-hidden="true">{busy ? '▲' : '↻'}</span>
            {#if busy}
              <span>
                <strong>A turn is in flight.</strong> Installing cancels it, verifies the download and
                restarts TruongCode. Composer text is not carried across the restart.
              </span>
            {:else}
              <span>
                <strong>Installing restarts TruongCode.</strong> The app quits, installs the verified
                build and reopens; any active turn is cancelled and composer text is not carried
                across.
              </span>
            {/if}
          </div>
        {:else if phase === 'confirming'}
          <p class="state-detail">
            TruongCode will download the signed update, verify its signature, stop any active work,
            then quit and relaunch on the new version.
          </p>
          <div class="caution" class:caution-busy={busy} role="note">
            <span class="caution-glyph" aria-hidden="true">{busy ? '▲' : '↻'}</span>
            {#if busy}
              <span>
                <strong>A turn is in flight.</strong> It will be cancelled before the restart — work
                in progress stops here, and composer text is not carried across.
              </span>
            {:else}
              <span>
                <strong>TruongCode will restart.</strong> Any active work stops, and composer text is
                not carried across the relaunch.
              </span>
            {/if}
          </div>
        {:else if phase === 'downloading' || phase === 'installing'}
          <p class="state-detail">
            {#if installing}
              The signed download is complete. TruongCode is verifying the signature, stopping active
              work and relaunching on the new version.
            {:else}
              The signed release is downloading from GitHub Releases. Verification and restart follow
              automatically once the download completes.
            {/if}
          </p>
          <div class="gauge">
            <div class="gauge-row">
              <span class="gauge-bytes">{gaugeBytes}</span>
              <span
                class="gauge-percent"
                class:gauge-percent-wait={!installing && progress.percent === null}
              >
                {percentText}
              </span>
            </div>
            <div
              class="progress-track"
              class:indeterminate={barPercent === null}
              role="progressbar"
              aria-label={installing ? 'Update install progress' : 'Update download progress'}
              aria-valuemin="0"
              aria-valuemax="100"
              aria-valuenow={barPercent ?? undefined}
              aria-valuetext={gaugeAria}
            >
              <span class="progress-fill" style:width={barWidth}></span>
            </div>
            {#if installing}
              <p class="gauge-note">
                <span class="spinner" aria-hidden="true"></span>
                <span>Verifying the signature and restarting — keep this window open.</span>
              </p>
            {:else}
              <p class="gauge-note">
                <span class="lock-glyph" aria-hidden="true">◆</span>
                <span>Closing is locked until the app restarts. Progress continues on this screen.</span>
              </p>
            {/if}
          </div>
        {:else if phase === 'error'}
          <p class="state-detail">
            {#if installFailed}
              TruongCode is still running the version you had.
              {releaseVersion
                ? `The signed ${releaseVersion} update is still available to retry.`
                : 'The signed update is still available to retry.'}
            {:else}
              The updater did not return a release status, so nothing was downloaded or changed. You
              can check the feed again.
            {/if}
          </p>
          <p class="state-message state-message-error" role="alert">
            {update.error || 'The updater did not give a reason.'}
          </p>
        {/if}
      </section>
    </div>

    {#if phase === 'idle'}
      <div class="modal-actions">
        <button type="button" class="btn btn-primary" data-autofocus onclick={onCheck}>
          Check for updates
        </button>
      </div>
    {:else if phase === 'up-to-date'}
      <div class="modal-actions">
        <button type="button" class="btn" data-autofocus onclick={onCheck}>Check again</button>
      </div>
    {:else if phase === 'unavailable'}
      <div class="modal-actions">
        <button type="button" class="btn btn-primary" data-autofocus onclick={onCheck}>
          Try again
        </button>
      </div>
    {:else if phase === 'available'}
      <div class="modal-actions">
        <button type="button" class="btn btn-quiet" onclick={onCheck}>Check again</button>
        <button type="button" class="btn btn-primary" data-autofocus onclick={onRequestInstall}>
          Download &amp; install
        </button>
      </div>
    {:else if phase === 'confirming'}
      <div class="modal-actions">
        <button type="button" class="btn" onclick={onCancelInstall}>Back</button>
        <button type="button" class="btn btn-primary" data-autofocus onclick={onConfirmInstall}>
          Restart &amp; install
        </button>
      </div>
    {:else if phase === 'error'}
      <div class="modal-actions">
        {#if installFailed}
          <button type="button" class="btn btn-quiet" onclick={onCheck}>Check again</button>
          <button type="button" class="btn btn-primary" data-autofocus onclick={onRequestInstall}>
            Try install again
          </button>
        {:else}
          <button type="button" class="btn btn-primary" data-autofocus onclick={onCheck}>
            Try again
          </button>
        {/if}
      </div>
    {/if}

    <footer class="modal-foot">
      {#if inFlight}
        <span><kbd class="keycap">Esc</kbd> locked until restart</span>
      {:else if phase === 'confirming'}
        <span><kbd class="keycap">Esc</kbd> back</span>
      {:else}
        <span><kbd class="keycap">Esc</kbd> close</span>
      {/if}
      <span class="modal-foot-note">No update installs without your go-ahead.</span>
    </footer>
  </div>
</div>

<style>
  .modal-backdrop {
    position: fixed;
    inset: 0;
    z-index: 80;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 18px;
    background: rgba(6, 8, 12, 0.76);
    backdrop-filter: blur(2px);
    animation: tc-rise 140ms ease both;
  }

  .update-modal {
    position: relative;
    display: flex;
    flex-direction: column;
    width: min(640px, 100%);
    max-height: calc(100vh - 36px);
    padding: 20px 22px 13px;
    overflow: hidden;
    border: 1px solid var(--line-strong);
    border-radius: 10px;
    background: var(--panel);
    box-shadow: var(--shadow);
    animation: tc-rise 160ms ease both;
  }

  .update-modal:focus-visible {
    outline: 2px solid var(--copper);
    outline-offset: 2px;
  }

  .modal-ruler {
    position: absolute;
    top: 0;
    left: 26px;
    right: 26px;
    height: 4px;
    background-image: repeating-linear-gradient(
      to right,
      var(--copper-line) 0,
      var(--copper-line) 1px,
      transparent 1px,
      transparent 8px
    );
    background-size: 8px 4px;
    opacity: 0.85;
  }

  .modal-head {
    position: relative;
    flex: none;
    padding-right: 32px;
  }

  .modal-eyebrow {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 7px;
    margin-bottom: 10px;
    color: var(--copper);
    font-family: var(--font-mono);
    font-size: 9px;
    font-weight: 600;
    letter-spacing: 0.16em;
  }

  .eyebrow-glyph {
    color: var(--copper);
    font-size: 10px;
    line-height: 1;
  }

  .eyebrow-rule {
    width: 14px;
    height: 1px;
    background: var(--copper-line);
  }

  .eyebrow-status {
    color: var(--muted);
    font-size: 8.5px;
    letter-spacing: 0.1em;
  }

  .close-btn {
    position: absolute;
    top: -4px;
    right: -7px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 28px;
    height: 28px;
    padding: 0;
    border: 1px solid var(--line);
    border-radius: 5px;
    background: var(--ink);
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 10px;
    line-height: 1;
    cursor: pointer;
    transition:
      color 120ms ease,
      border-color 120ms ease,
      background-color 120ms ease;
  }

  .close-btn:hover:not(:disabled) {
    border-color: var(--copper-line);
    background: var(--copper-dim);
    color: var(--copper-soft);
  }

  .close-btn:disabled {
    opacity: 0.35;
    cursor: not-allowed;
  }

  .modal-head h2 {
    margin: 0;
    font-size: 20px;
    font-weight: 650;
    letter-spacing: -0.025em;
    line-height: 1.2;
    color: var(--text);
  }

  .modal-lede {
    margin: 8px 0 0;
    max-width: 62ch;
    color: var(--text-soft);
    font-size: 12.5px;
    line-height: 1.6;
  }

  .release-plate {
    flex: none;
    display: grid;
    grid-template-columns: minmax(0, 0.9fr) minmax(0, 1fr) minmax(0, 1.5fr);
    margin: 11px 0 10px;
    overflow: hidden;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--ink);
  }

  .plate-cell {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    padding: 8px 11px 9px;
    border-right: 1px solid var(--line-soft);
  }

  .plate-cell:last-child {
    border-right: 0;
  }

  .plate-label {
    font-family: var(--font-mono);
    font-size: 7.5px;
    font-weight: 600;
    letter-spacing: 0.14em;
    text-transform: uppercase;
    color: var(--muted-2);
  }

  .plate-value {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
    font-size: 10px;
    line-height: 1.4;
    color: var(--text-soft);
  }

  .plate-version {
    color: var(--copper-soft);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }

  .plate-trust {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    color: var(--mint);
  }

  .trust-glyph {
    font-size: 9px;
  }

  .update-body {
    flex: 1 1 auto;
    min-height: 0;
    margin-right: -4px;
    padding-right: 4px;
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  .state-card {
    padding: 11px 15px 12px;
    border: 1px solid var(--line);
    border-left: 2px solid var(--line-strong);
    border-radius: 6px;
    background: var(--panel-soft);
  }

  .state-card.tone-copper {
    border-left-color: var(--copper);
  }

  .state-card.tone-mint {
    border-left-color: var(--mint);
  }

  .state-card.tone-warning {
    border-left-color: var(--warning);
  }

  .state-card.tone-danger {
    border-left-color: var(--danger);
  }

  .state-head {
    display: flex;
    align-items: flex-start;
    flex-wrap: wrap;
    gap: 8px 10px;
  }

  .state-glyph {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    width: 27px;
    height: 27px;
    margin-top: 1px;
    border: 1px solid var(--line);
    border-radius: 5px;
    background: var(--ink);
    color: var(--copper);
    font-family: var(--font-mono);
    font-size: 12px;
    line-height: 1;
  }

  .state-glyph .spinner {
    width: 12px;
    height: 12px;
  }

  .tone-mint .state-glyph {
    border-color: var(--mint-line);
    color: var(--mint);
  }

  .tone-warning .state-glyph {
    border-color: rgba(232, 194, 122, 0.34);
    color: var(--warning);
  }

  .tone-danger .state-glyph {
    border-color: var(--danger-line);
    color: var(--danger);
  }

  .tone-idle .state-glyph {
    color: var(--muted);
  }

  .state-copy {
    flex: 1 1 220px;
    min-width: 0;
  }

  .state-kicker {
    display: block;
    margin-bottom: 2px;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8px;
    font-weight: 600;
    letter-spacing: 0.15em;
  }

  .tone-copper .state-kicker {
    color: var(--copper);
  }

  .tone-mint .state-kicker {
    color: var(--mint);
  }

  .tone-warning .state-kicker {
    color: var(--warning);
  }

  .tone-danger .state-kicker {
    color: var(--danger);
  }

  .state-copy h3 {
    margin: 0;
    color: var(--text);
    font-size: 15px;
    font-weight: 640;
    letter-spacing: -0.012em;
    line-height: 1.32;
  }

  .version-route {
    display: inline-flex;
    align-items: center;
    flex: none;
    gap: 6px;
    margin-left: auto;
    padding: 4px 7px;
    border: 1px solid var(--line);
    border-radius: 4px;
    background: var(--ink);
    font-family: var(--font-mono);
    font-size: 9.5px;
    line-height: 1;
    white-space: nowrap;
  }

  .route-from {
    color: var(--muted);
  }

  .route-arrow {
    color: var(--copper);
    font-size: 10px;
  }

  .route-to {
    color: var(--copper-soft);
    font-weight: 600;
  }

  .state-detail {
    margin: 9px 0 0;
    max-width: 64ch;
    color: var(--text-soft);
    font-size: 12.5px;
    line-height: 1.6;
  }

  .state-message {
    margin: 10px 0 0;
    padding: 8px 10px;
    border: 1px solid var(--line);
    border-left: 2px solid var(--warning);
    border-radius: 0 4px 4px 0;
    background: var(--warning-dim);
    color: #f6e3bb;
    font-size: 11.5px;
    line-height: 1.55;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .state-message-error {
    border-left-color: var(--danger);
    background: var(--danger-dim);
    color: #ffd7d7;
    font-family: var(--font-mono);
    font-size: 10.5px;
  }

  .notes-block {
    margin-top: 11px;
    overflow: hidden;
    border: 1px solid var(--line);
    border-radius: 5px;
    background: var(--code-bg);
  }

  .notes-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 5px 10px;
    border-bottom: 1px solid var(--line-soft);
    background: var(--code-head);
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8px;
    font-weight: 600;
    letter-spacing: 0.13em;
    text-transform: uppercase;
  }

  .notes-source {
    color: var(--muted-2);
    font-size: 7.5px;
    font-weight: 500;
  }

  .notes-body {
    margin: 0;
    max-height: 124px;
    padding: 9px 11px;
    overflow-y: auto;
    overscroll-behavior: contain;
    color: var(--text-soft);
  }

  .notes-body:focus-visible {
    outline: 2px solid var(--copper);
    outline-offset: -2px;
  }

  /* Compact the shared Copper Tide Markdown block inside the release-notes
     well: same sanitized renderer as assistant prose, tighter rhythm. */
  .notes-body :global(.md-body) {
    font-size: 12.5px;
    line-height: 1.62;
  }

  .notes-body :global(.md-body > :first-child) {
    margin-top: 0;
  }

  .notes-body :global(.md-body > :last-child) {
    margin-bottom: 0;
  }

  .notes-body :global(.md-body p),
  .notes-body :global(.md-body ul),
  .notes-body :global(.md-body ol) {
    margin-bottom: 0.65em;
  }

  .notes-body :global(.md-body h1),
  .notes-body :global(.md-body h2),
  .notes-body :global(.md-body h3),
  .notes-body :global(.md-body h4) {
    margin: 0.9em 0 0.45em;
    padding-bottom: 0;
    border-bottom: 0;
    font-size: 1.08em;
    color: var(--text);
  }

  .notes-body :global(.md-body h1:first-child),
  .notes-body :global(.md-body h2:first-child),
  .notes-body :global(.md-body h3:first-child) {
    margin-top: 0;
  }

  .notes-body :global(.md-body hr) {
    margin: 0.9em 0;
  }

  .notes-empty {
    color: var(--muted);
    font-style: italic;
  }

  .caution {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    margin-top: 11px;
    padding: 8px 10px;
    border: 1px solid var(--line);
    border-left: 2px solid var(--line-strong);
    border-radius: 4px;
    background: var(--ink);
    color: var(--text-soft);
    font-size: 11.5px;
    line-height: 1.55;
  }

  .caution strong {
    color: var(--text);
    font-weight: 650;
  }

  .caution-busy {
    border-color: rgba(232, 194, 122, 0.32);
    border-left-color: var(--warning);
    background: var(--warning-dim);
    color: #f6e3bb;
  }

  .caution-busy strong {
    color: #f6e3bb;
  }

  .caution-glyph {
    flex: none;
    margin-top: 1px;
    color: var(--copper);
    font-family: var(--font-mono);
    font-size: 10px;
    line-height: 1.5;
  }

  .caution-busy .caution-glyph {
    color: var(--warning);
  }

  .gauge {
    margin-top: 11px;
    padding: 10px 11px 9px;
    border: 1px solid var(--line);
    border-radius: 5px;
    background: var(--ink);
  }

  .gauge-row {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 10px;
    margin-bottom: 7px;
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }

  .gauge-bytes {
    min-width: 0;
    color: var(--text-soft);
    font-size: 10.5px;
    overflow-wrap: anywhere;
  }

  .gauge-percent {
    flex: none;
    color: var(--copper-soft);
    font-size: 15px;
    font-weight: 650;
    letter-spacing: -0.01em;
  }

  .gauge-percent-wait {
    color: var(--muted);
    font-size: 8.5px;
    font-weight: 600;
    letter-spacing: 0.08em;
    text-transform: uppercase;
  }

  .progress-track {
    position: relative;
    height: 8px;
    overflow: hidden;
    border: 1px solid var(--line);
    border-radius: 3px;
    background: var(--code-bg);
  }

  .progress-fill {
    display: block;
    width: 0;
    height: 100%;
    background: var(--copper);
    transition: width 180ms linear;
  }

  /* Fine ruler notches over the fill echo the rail's tide ruler. */
  .progress-track::after {
    content: '';
    position: absolute;
    inset: 0;
    pointer-events: none;
    background-image: repeating-linear-gradient(
      to right,
      transparent 0,
      transparent 9px,
      rgba(15, 18, 24, 0.5) 9px,
      rgba(15, 18, 24, 0.5) 10px
    );
  }

  .progress-track.indeterminate .progress-fill {
    width: 34% !important;
    animation: tc-sweep 1.4s ease-in-out infinite;
  }

  .gauge-note {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 8px 0 0;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8.5px;
    line-height: 1.55;
    letter-spacing: 0.02em;
  }

  .gauge-note .spinner {
    width: 9px;
    height: 9px;
    border-width: 1px;
  }

  .lock-glyph {
    color: var(--copper);
    font-size: 8px;
  }

  .modal-actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    flex: none;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 10px;
  }

  .modal-foot {
    display: flex;
    flex: none;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
    margin-top: 10px;
    padding-top: 9px;
    border-top: 1px solid var(--line-soft);
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8.5px;
    letter-spacing: 0.02em;
  }

  .modal-foot > span {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    white-space: nowrap;
  }

  .keycap {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 17px;
    height: 17px;
    padding: 0 4px;
    border: 1px solid var(--line-strong);
    border-bottom-width: 2px;
    border-radius: 3px;
    background: var(--panel-raised);
    color: var(--text-soft);
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-weight: 600;
    line-height: 1;
  }

  .modal-foot-note {
    margin-left: auto;
    min-width: 0;
    color: var(--muted-2);
  }

  @media (prefers-reduced-motion: reduce) {
    .progress-track.indeterminate .progress-fill {
      animation: none !important;
      transform: none !important;
      width: 34% !important;
    }
  }

  @media (max-width: 620px) {
    .update-modal {
      padding: 18px 15px 13px;
    }

    .release-plate {
      grid-template-columns: minmax(0, 1fr) minmax(0, 1.2fr);
    }

    .plate-cell {
      border-bottom: 1px solid var(--line-soft);
    }

    .plate-cell:nth-child(2) {
      border-right: 0;
    }

    .plate-cell:last-child {
      grid-column: 1 / -1;
      border-bottom: 0;
    }

    .version-route {
      margin-left: 0;
    }

    .modal-foot-note {
      margin-left: 0;
    }
  }
</style>
