<script lang="ts">
  // TruongCode — Copper Tide workbench (T3.2).
  //
  // This component is the thin presentation shell over the T3.1 bridge in
  // `contract.ts`: every backend action goes through a typed wrapper and all
  // accounting, permissions, sessions and snapshots stay in Rust. State
  // transitions happen in the pure reducer (`lib/workbench.ts`); this file
  // wires commands, event subscriptions, resync and overlays.
  import { onMount, tick } from 'svelte';
  import {
    bootstrap,
    cancelTurn,
    checkUpdateFeed,
    getAppVersion,
    installNativeUpdate,
    listenAgentEvents,
    listenUpdateProgress,
    loadSession,
    newSession,
    openWorkspace,
    replyPermission,
    sendPrompt,
    setModel,
    switchMode,
    undoSnapshot,
    type AgentEvent,
    type AgentMode,
    type PermissionDecision,
    type PermissionRequest,
    type UpdateProgress,
  } from './contract';
  import BrandMark from './components/BrandMark.svelte';
  import Composer from './components/Composer.svelte';
  import EmptyState from './components/EmptyState.svelte';
  import Inspector from './components/Inspector.svelte';
  import ModelMenu from './components/ModelMenu.svelte';
  import PermissionModal from './components/PermissionModal.svelte';
  import SessionRail from './components/SessionRail.svelte';
  import SetupScreen from './components/SetupScreen.svelte';
  import TurnCard from './components/TurnCard.svelte';
  import UpdateModal from './components/UpdateModal.svelte';
  import WorkspaceModal from './components/WorkspaceModal.svelte';
  import {
    countDiagnostics,
    currentPermission,
    totalSteps,
    totalUsage,
  } from './lib/ledger';
  import {
    describeError,
    formatCost,
    formatTokens,
    pluralize,
    shortModelName,
  } from './lib/format';
  import { sessionTitle } from './lib/sessions';
  import {
    canCheckForUpdates,
    canInstallUpdate,
    initialUpdateState,
    isUpdateInFlight,
    updateErrorMessage,
    updateReducer,
    type UpdateState,
  } from './lib/update';
  import {
    adoptSentSession,
    applyAgentEvent,
    beginOptimisticTurn,
    commandFailed,
    dismissAlert,
    dismissLedgerNotice,
    dismissPermission,
    initialState,
    pushAlert,
    rollbackOptimisticTurn,
    selectTool,
    selectedTool,
    setCancelling,
    setMode,
    stateFromSessionDetail,
    stateFromSnapshot,
    streamingLabel,
    type WorkbenchState,
  } from './lib/workbench';

  type Phase = 'loading' | 'setup' | 'ready';
  type ToastKind = 'info' | 'success' | 'warning' | 'error';

  interface Toast {
    id: number;
    kind: ToastKind;
    text: string;
  }

  // --- Core state ---------------------------------------------------------
  let phase = $state<Phase>('loading');
  let board = $state<WorkbenchState>(initialState());
  let startupError = $state('');
  let startupBusy = $state(false);
  let draft = $state('');
  let focusSignal = $state(0);
  let inspectorOpen = $state(true);
  let narrow = $state(false);
  let workspaceModalOpen = $state(false);
  let workspaceBusy = $state(false);
  let workspaceError = $state<string | null>(null);
  let updateModalOpen = $state(false);
  let updateState = $state<UpdateState>(initialUpdateState());
  let appVersion = $state<string | null>(null);
  let pendingSessionId = $state<string | null>(null);
  let switchingModel = $state(false);
  let modePending = $state(false);
  let undoing = $state(false);
  let resyncing = $state(false);
  let toasts = $state<Toast[]>([]);
  let toastSeq = 0;

  // --- Scroll / follow state ----------------------------------------------
  let scroller: HTMLDivElement | undefined = $state();
  let scrollContent: HTMLDivElement | undefined = $state();
  let followLatest = $state(true);
  let showJump = $state(false);
  let reducedMotion = false;
  let lastTurnCount = 0;
  let lastSessionKey: string | null = null;

  // --- Non-reactive bookkeeping -------------------------------------------
  let lastResyncAt = 0;
  let resyncInFlight = false;
  let resyncQueued = false;

  // --- Derived view state --------------------------------------------------
  const turns = $derived(board.turns);
  const telemetry = $derived(totalUsage(turns));
  const stepCount = $derived(totalSteps(turns));
  const diagnosticsCount = $derived(countDiagnostics(board.diagnostics));
  const permissionRequest = $derived(currentPermission(board.permissions));
  const toolSelected = $derived(selectedTool(board));
  const activeTitle = $derived(
    board.activeSession ? sessionTitle(board.activeSession) : 'New thread',
  );
  const statusText = $derived(streamingLabel(board));
  const modalOpen = $derived(
    permissionRequest !== null || workspaceModalOpen || updateModalOpen,
  );
  const canSend = $derived(
    phase === 'ready' &&
      !board.busy &&
      !resyncing &&
      permissionRequest === null &&
      draft.trim().length > 0,
  );
  const contentRevision = $derived(
    board.turns
      .map(
        (turn) =>
          `${turn.id}:${turn.status}:${turn.blocks.length}:${turn.tools.length}:${turn.notices.length}:` +
          `${turn.blocks.reduce((sum, block) => sum + (block.kind === 'compaction' ? block.summary.length : block.text.length), 0)}:` +
          `${turn.tools.reduce((sum, tool) => sum + tool.output.length + tool.progress.length, 0)}`,
      )
      .join('|'),
  );

  // --- Small helpers -------------------------------------------------------
  function pushToast(kind: ToastKind, text: string) {
    const id = (toastSeq += 1);
    toasts = [...toasts, { id, kind, text }];
    setTimeout(() => {
      toasts = toasts.filter((toast) => toast.id !== id);
    }, 4800);
  }

  function alertGlyph(kind: string): string {
    switch (kind) {
      case 'error':
        return '✕';
      case 'warning':
        return '▲';
      case 'success':
        return '✓';
      default:
        return '•';
    }
  }

  function workspaceName(path: string): string {
    const parts = path.split('/').filter((part) => part.length > 0);
    return parts[parts.length - 1] ?? path;
  }

  // --- Scroll management ---------------------------------------------------
  function nearBottom(): boolean {
    if (!scroller) {
      return true;
    }
    return scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 56;
  }

  function handleScroll() {
    const near = nearBottom();
    followLatest = near;
    showJump = !near;
  }

  function scrollToLatest(behavior: ScrollBehavior = 'auto') {
    if (!scroller) {
      return;
    }
    scroller.scrollTo({ top: scroller.scrollHeight, behavior: reducedMotion ? 'auto' : behavior });
  }

  function jumpToLatest() {
    followLatest = true;
    showJump = false;
    scrollToLatest('smooth');
  }

  // While a modal is open the app frame is inert, so the browser blurs the
  // previously focused control. When the permission dialog closes, put focus
  // back in the composer (the natural next action).
  let lastPermissionId: string | null = null;
  $effect(() => {
    const currentId = permissionRequest?.id ?? null;
    if (lastPermissionId !== null && currentId === null) {
      focusSignal += 1;
    }
    lastPermissionId = currentId;
  });

  // Re-engage follow mode on a new request or session; otherwise keep the
  // user's scroll position. `contentRevision` re-runs the effect on deltas.
  $effect(() => {
    if (!scroller) {
      return;
    }
    const sessionKey = board.activeSessionId ?? '';
    const turnCount = board.turns.length;
    void contentRevision;
    const switched = sessionKey !== lastSessionKey;
    const added = turnCount > lastTurnCount;
    lastSessionKey = sessionKey;
    lastTurnCount = turnCount;
    if (switched || added) {
      followLatest = true;
      showJump = false;
    }
    if (followLatest) {
      queueMicrotask(() => {
        if (scroller && followLatest) {
          scroller.scrollTop = scroller.scrollHeight;
        }
      });
    }
  });

  // Late layout changes (Shiki highlight swap, wrapped diff rows, images)
  // must keep the transcript pinned while follow mode is on.
  $effect(() => {
    const content = scrollContent;
    if (!content || typeof ResizeObserver === 'undefined') {
      return;
    }
    const observer = new ResizeObserver(() => {
      if (followLatest && scroller) {
        scroller.scrollTop = scroller.scrollHeight;
      }
    });
    observer.observe(content);
    return () => observer.disconnect();
  });

  // --- Resync (bootstrap is the source of truth after a turn / reconnect) ---
  async function resync(): Promise<void> {
    if (phase !== 'ready') {
      return;
    }
    if (resyncInFlight) {
      resyncQueued = true;
      return;
    }
    resyncInFlight = true;
    resyncing = true;
    try {
      const snapshot = await bootstrap();
      board = stateFromSnapshot(snapshot, board);
      lastResyncAt = Date.now();
    } catch (reason) {
      board = pushAlert(board, 'error', `Could not refresh the workspace state: ${describeError(reason)}`);
    } finally {
      resyncInFlight = false;
      resyncing = false;
    }
    if (resyncQueued) {
      resyncQueued = false;
      void resync();
    }
  }

  function handleWindowFocus() {
    if (phase !== 'ready' || board.busy || resyncInFlight || modalOpen) {
      return;
    }
    if (Date.now() - lastResyncAt < 1500) {
      return;
    }
    void resync();
  }

  // --- Agent event folding -------------------------------------------------
  function handleAgentEvent(event: AgentEvent) {
    if (phase !== 'ready') {
      return;
    }
    // A permission prompt left over from an abandoned session must never open
    // a modal on the new session; deny it so the old turn can wind down.
    if (event.type === 'permission_requested') {
      const request = event.request;
      // The release dialog is the only modal while open. Once installation is
      // in flight the host is cancelling active work anyway, so a late prompt
      // is denied instead of stealing focus; before that, close the dialog so
      // the permission prompt can take over (same rule as the workspace one).
      if (updateModalOpen) {
        if (isUpdateInFlight(updateState.phase)) {
          void replyPermission(request.id, 'deny').catch(() => undefined);
          return;
        }
        if (updateState.phase === 'confirming') {
          updateState = updateReducer(updateState, { type: 'install-cancelled' });
        }
        updateModalOpen = false;
      }
      // A running turn can ask for permission while the workspace dialog is
      // open. Close that dialog so only one modal owns focus at a time.
      if (workspaceModalOpen && !workspaceBusy) {
        workspaceModalOpen = false;
        workspaceError = null;
      }
      if (board.activeSessionId !== null && request.session_id !== board.activeSessionId) {
        void replyPermission(request.id, 'deny').catch(() => undefined);
        return;
      }
    }

    board = applyAgentEvent(board, event);

    if (
      event.type === 'tool_call_completed' &&
      event.diff &&
      event.diff.trim().length > 0 &&
      board.selectedToolCallId === null
    ) {
      // Surface the first diff automatically; on narrow windows select it but
      // leave the inspector drawer closed until the user opens it.
      board = selectTool(board, event.call_id);
      if (!narrow) {
        inspectorOpen = true;
      }
    }

    if (event.type === 'turn_finished') {
      // The bridge drops events on broadcast lag; bootstrap rebuilds the final
      // transcript, sessions and telemetry and clears optimistic streaming.
      void resync();
    }
  }

  // --- Startup / setup screen ----------------------------------------------
  async function loadInitial() {
    try {
      const snapshot = await bootstrap();
      board = stateFromSnapshot(snapshot, undefined, { fresh: true });
      startupError = '';
      lastResyncAt = Date.now();
      phase = 'ready';
      focusSignal += 1;
    } catch (reason) {
      startupError = describeError(reason);
      phase = 'setup';
    }
  }

  async function retryStartup() {
    if (startupBusy) {
      return;
    }
    startupBusy = true;
    try {
      const snapshot = await bootstrap();
      board = stateFromSnapshot(snapshot, undefined, { fresh: true });
      startupError = '';
      lastResyncAt = Date.now();
      lastTurnCount = 0;
      lastSessionKey = null;
      phase = 'ready';
      focusSignal += 1;
    } catch (reason) {
      startupError = describeError(reason);
      phase = 'setup';
    } finally {
      startupBusy = false;
    }
  }

  async function openFromSetup(rawPath: string) {
    if (startupBusy) {
      return;
    }
    startupBusy = true;
    try {
      const snapshot = await openWorkspace(rawPath);
      board = stateFromSnapshot(snapshot, undefined, { fresh: true });
      startupError = '';
      lastResyncAt = Date.now();
      lastTurnCount = 0;
      lastSessionKey = null;
      phase = 'ready';
      focusSignal += 1;
    } catch (reason) {
      startupError = describeError(reason);
      phase = 'setup';
    } finally {
      startupBusy = false;
    }
  }

  // --- Commands ------------------------------------------------------------
  async function handleSend() {
    if (
      phase !== 'ready' ||
      board.busy ||
      resyncing ||
      permissionRequest !== null ||
      draft.trim().length === 0
    ) {
      return;
    }
    const prompt = draft;
    const optimistic = beginOptimisticTurn(board, prompt, Date.now());
    board = optimistic;
    const turnId = optimistic.turns[optimistic.turns.length - 1]?.id ?? null;
    followLatest = true;
    showJump = false;
    draft = '';
    focusSignal += 1;
    try {
      const result = await sendPrompt(prompt);
      board = adoptSentSession(board, result.session_id);
      lastResyncAt = Date.now();
    } catch (reason) {
      if (turnId) {
        board = rollbackOptimisticTurn(board, turnId);
      }
      board = commandFailed(board, describeError(reason));
      void resync();
    }
  }

  async function handleCancel() {
    if (phase !== 'ready' || !board.busy || board.cancelling) {
      return;
    }
    board = setCancelling(board, true);
    try {
      const signalled = await cancelTurn();
      if (!signalled) {
        board = setCancelling(board, false);
        board = pushAlert(board, 'info', 'The turn had already finished; the ledger is being refreshed.');
        void resync();
      }
    } catch (reason) {
      board = setCancelling(board, false);
      board = commandFailed(board, `Could not stop the turn: ${describeError(reason)}`);
    }
  }

  async function handleMode(next: AgentMode) {
    // Build and Plan are the only modes the UI ever exposes (never Explore).
    if (next !== 'build' && next !== 'plan') {
      return;
    }
    if (phase !== 'ready' || modePending || resyncing || board.mode === next) {
      return;
    }
    modePending = true;
    try {
      const effective = await switchMode(next);
      board = setMode(board, effective);
    } catch (reason) {
      board = commandFailed(board, `Could not switch mode: ${describeError(reason)}`);
    } finally {
      modePending = false;
    }
  }

  async function handleSelectModel(modelId: string) {
    if (phase !== 'ready' || switchingModel || resyncing || modelId === board.modelId) {
      return;
    }
    switchingModel = true;
    try {
      const snapshot = await setModel(modelId);
      board = stateFromSnapshot(snapshot, board);
      lastResyncAt = Date.now();
      pushToast('success', `Model switched to ${shortModelName(snapshot.model_id)}.`);
    } catch (reason) {
      board = commandFailed(board, `Could not switch model: ${describeError(reason)}`);
    } finally {
      switchingModel = false;
    }
  }

  async function handleNewSession() {
    if (phase !== 'ready' || pendingSessionId !== null || resyncing) {
      return;
    }
    pendingSessionId = '__new__';
    try {
      const detail = await newSession();
      board = stateFromSessionDetail(board, detail);
      inspectorOpen = !narrow;
      followLatest = true;
      showJump = false;
      focusSignal += 1;
    } catch (reason) {
      board = commandFailed(board, `Could not create a session: ${describeError(reason)}`);
    } finally {
      pendingSessionId = null;
    }
  }

  async function handleSelectSession(sessionId: string) {
    if (phase !== 'ready' || pendingSessionId !== null || resyncing) {
      return;
    }
    if (sessionId === board.activeSessionId) {
      if (narrow) {
        inspectorOpen = false;
      }
      return;
    }
    pendingSessionId = sessionId;
    try {
      const detail = await loadSession(sessionId);
      board = stateFromSessionDetail(board, detail);
      inspectorOpen = !narrow;
      followLatest = true;
      showJump = false;
      focusSignal += 1;
    } catch (reason) {
      board = commandFailed(board, `Could not open the session: ${describeError(reason)}`);
    } finally {
      pendingSessionId = null;
    }
  }

  function openWorkspaceDialog() {
    if (pendingSessionId !== null || resyncing) {
      return;
    }
    workspaceError = null;
    workspaceModalOpen = true;
  }

  function closeWorkspaceDialog() {
    if (workspaceBusy) {
      return;
    }
    workspaceModalOpen = false;
    workspaceError = null;
    focusSignal += 1;
  }

  async function submitWorkspace(path: string) {
    if (workspaceBusy) {
      return;
    }
    workspaceBusy = true;
    workspaceError = null;
    try {
      const snapshot = await openWorkspace(path);
      board = stateFromSnapshot(snapshot, undefined, { fresh: true });
      workspaceModalOpen = false;
      lastResyncAt = Date.now();
      lastTurnCount = 0;
      lastSessionKey = null;
      inspectorOpen = !narrow;
      followLatest = true;
      showJump = false;
      focusSignal += 1;
      pushToast('success', `Opened ${workspaceName(snapshot.workspace_path)}.`);
    } catch (reason) {
      const message = describeError(reason);
      workspaceError = message;
      board = pushAlert(board, 'error', `Could not open workspace: ${message}`);
    } finally {
      workspaceBusy = false;
    }
  }

  // --- Updates -------------------------------------------------------------
  // The native updater (T3.3) owns the download, signature verification,
  // install lock, cancelling active work and the relaunch. This shell only
  // folds the pure `UpdateState` reducer around it and keeps the release
  // dialog's lifecycle in step with the workbench's other modals.
  async function refreshAppVersion() {
    try {
      const version = await getAppVersion();
      appVersion = version.length > 0 ? version : null;
    } catch {
      // Plain Vite/browser QA has no Tauri app plugin: keep the unknown-version
      // fallback instead of crashing the workbench.
    }
  }

  function openUpdateDialog() {
    if (phase !== 'ready' || permissionRequest !== null || workspaceModalOpen || updateModalOpen) {
      return;
    }
    updateModalOpen = true;
    // Cheap local retry in case the startup lookup ran before the host was ready.
    void refreshAppVersion();
  }

  function closeUpdateDialog() {
    // Installing owns the app until it restarts; closing is locked.
    if (isUpdateInFlight(updateState.phase)) {
      return;
    }
    // Closing the dialog backs out of an unconfirmed restart prompt, so
    // reopening later shows the update as available rather than half-armed.
    if (updateState.phase === 'confirming') {
      updateState = updateReducer(updateState, { type: 'install-cancelled' });
    }
    updateModalOpen = false;
    // Put focus back on the rail trigger once `inert` lifts, even if the
    // webview did not focus the button on click (nothing to restore then).
    void tick().then(() => {
      const trigger = document.getElementById('rail-updates');
      if (trigger instanceof HTMLElement && !trigger.contains(document.activeElement)) {
        trigger.focus();
      }
    });
  }

  async function handleCheckUpdates() {
    if (!canCheckForUpdates(updateState.phase)) {
      return;
    }
    updateState = updateReducer(updateState, { type: 'check-started' });
    try {
      const feed = await checkUpdateFeed();
      updateState = updateReducer(updateState, { type: 'check-succeeded', feed });
    } catch (reason) {
      updateState = updateReducer(updateState, {
        type: 'check-failed',
        message: updateErrorMessage(reason),
      });
    }
  }

  function handleRequestInstall() {
    if (!canInstallUpdate(updateState)) {
      return;
    }
    updateState = updateReducer(updateState, { type: 'install-requested' });
  }

  function handleCancelInstall() {
    if (updateState.phase !== 'confirming') {
      return;
    }
    updateState = updateReducer(updateState, { type: 'install-cancelled' });
  }

  async function handleConfirmInstall() {
    if (updateState.phase !== 'confirming') {
      return;
    }
    updateState = updateReducer(updateState, { type: 'install-started' });
    try {
      // Resolves only once the host has begun installing/restarting the app.
      await installNativeUpdate();
      updateState = updateReducer(updateState, { type: 'install-restarting' });
    } catch (reason) {
      // Re-enable retry with a readable reason; the reducer keeps the feed.
      updateState = updateReducer(updateState, {
        type: 'install-failed',
        message: updateErrorMessage(reason),
      });
    }
  }

  function handleUpdateProgress(progress: UpdateProgress) {
    updateState = updateReducer(updateState, { type: 'progress', progress });
  }

  async function handleUndo() {
    if (
      phase !== 'ready' ||
      board.busy ||
      undoing ||
      resyncing ||
      board.activeSessionId === null
    ) {
      return;
    }
    undoing = true;
    try {
      const result = await undoSnapshot(board.activeSessionId);
      const count = result.restored_files.length;
      pushToast(
        'success',
        count > 0
          ? `Restored ${pluralize(count, 'file')} from the latest snapshot.`
          : 'Restored the latest snapshot.',
      );
    } catch (reason) {
      board = commandFailed(board, `Could not undo: ${describeError(reason)}`);
    } finally {
      undoing = false;
    }
  }

  async function handlePermissionDecision(
    request: PermissionRequest,
    decision: PermissionDecision,
  ): Promise<{ ok: boolean; message?: string }> {
    try {
      const delivered = await replyPermission(request.id, decision);
      if (!delivered) {
        board = dismissPermission(board, request.id);
        board = pushAlert(
          board,
          'error',
          'That permission request is no longer pending — the runtime already resolved it.',
        );
        return { ok: false, message: 'This request is no longer pending.' };
      }
      return { ok: true };
    } catch (reason) {
      return { ok: false, message: describeError(reason) };
    }
  }

  // --- Selection / inspector ----------------------------------------------
  function handleSelectTool(callId: string) {
    const next = board.selectedToolCallId === callId ? null : callId;
    board = selectTool(board, next);
    if (next !== null) {
      inspectorOpen = true;
    }
  }

  function closeInspector() {
    inspectorOpen = false;
    board = selectTool(board, null);
  }

  function toggleInspector() {
    inspectorOpen = !inspectorOpen;
    if (!inspectorOpen) {
      board = selectTool(board, null);
    }
  }

  function handleHint(prompt: string) {
    draft = prompt;
    focusSignal += 1;
  }

  // --- Mount / listeners ---------------------------------------------------
  onMount(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    let unlistenUpdates: (() => void) | null = null;

    reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;

    const mediaQuery = window.matchMedia('(max-width: 1259px)');
    const applyNarrow = () => {
      const next = mediaQuery.matches;
      if (next !== narrow) {
        narrow = next;
        inspectorOpen = !next;
      }
    };
    applyNarrow();
    mediaQuery.addEventListener('change', applyNarrow);

    const onWindowKeydown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || phase !== 'ready') {
        return;
      }
      const mod = event.metaKey || event.ctrlKey;
      if (!mod || event.shiftKey || event.altKey || event.key.toLowerCase() !== 'n') {
        return;
      }
      if (
        permissionRequest !== null ||
        workspaceModalOpen ||
        updateModalOpen ||
        pendingSessionId !== null ||
        resyncing
      ) {
        return;
      }
      event.preventDefault();
      void handleNewSession();
    };

    window.addEventListener('keydown', onWindowKeydown);
    window.addEventListener('focus', handleWindowFocus);

    // Version + update progress are additive: a plain browser preview (or a
    // host where the update backend is not present) must never block the app.
    void refreshAppVersion();
    void listenUpdateProgress(handleUpdateProgress)
      .then((stop) => {
        if (disposed) {
          stop();
        } else {
          unlistenUpdates = stop;
        }
      })
      .catch(() => undefined);

    (async () => {
      try {
        // Subscribe before the first command so no runtime event can be missed.
        unlisten = await listenAgentEvents(handleAgentEvent);
        if (disposed) {
          unlisten();
          return;
        }
        await loadInitial();
      } catch (reason) {
        if (disposed) {
          return;
        }
        startupError = describeError(reason);
        phase = 'setup';
      }
    })();

    return () => {
      disposed = true;
      mediaQuery.removeEventListener('change', applyNarrow);
      window.removeEventListener('keydown', onWindowKeydown);
      window.removeEventListener('focus', handleWindowFocus);
      unlisten?.();
      unlistenUpdates?.();
    };
  });
</script>

{#if phase === 'loading'}
  <div class="boot">
    <div class="boot-inner">
      <div class="boot-brand">
        <BrandMark size={46} />
        <div>
          <div class="boot-word">TruongCode</div>
          <div class="boot-tag">COPPER TIDE WORKBENCH</div>
        </div>
      </div>
      <div class="boot-track" aria-hidden="true"><span></span></div>
      <p class="boot-status" role="status">Opening the local ledger…</p>
      <p class="boot-hint">Starting the in-process Rust runtime and reading the workspace catalog.</p>
    </div>
  </div>
{:else if phase === 'setup'}
  <SetupScreen
    error={startupError}
    busy={startupBusy}
    onRetry={retryStartup}
    onOpenWorkspace={openFromSetup}
  />
{:else}
  <div class="workbench">
    <div class="app-frame" class:inspector-collapsed={!inspectorOpen} inert={modalOpen}>
      <SessionRail
        workbench={board}
        pendingSessionId={pendingSessionId}
        appVersion={appVersion}
        onNewSession={() => void handleNewSession()}
        onSelectSession={(sessionId) => void handleSelectSession(sessionId)}
        onOpenWorkspace={openWorkspaceDialog}
        onOpenUpdates={openUpdateDialog}
        onSelectModel={(modelId) => void handleSelectModel(modelId)}
      />

      <main class="ledger-column" aria-label="Run ledger">
        <header class="ledger-header">
          <div class="header-main">
            <div class="title-block">
              <div class="eyebrow title-eyebrow">
                <span>RUN LEDGER</span>
                {#if board.activeSession}
                  <span class="title-sep" aria-hidden="true">/</span>
                  <span class="session-id" title={board.activeSession.id}>
                    #{board.activeSession.id.slice(0, 8)}
                  </span>
                {/if}
              </div>
              <div class="title-row">
                <h1 class="session-title" title={activeTitle}>{activeTitle}</h1>
                {#if board.activeSession?.parent_id}
                  <span class="subagent-chip">SUBAGENT</span>
                {/if}
                {#if board.busy}
                  <span class="busy-chip">
                    <span class="busy-dot" aria-hidden="true"></span>
                    RUNNING
                  </span>
                {/if}
              </div>
            </div>

            <div class="header-actions">
              <div class="mode-toggle" role="group" aria-label="Agent mode">
                <button
                  type="button"
                  class:active={board.mode === 'build'}
                  aria-pressed={board.mode === 'build'}
                  onclick={() => void handleMode('build')}
                  disabled={modePending || resyncing}
                  title="Build — full tool access for edits, shell and tests"
                >
                  BUILD
                </button>
                <button
                  type="button"
                  class:active={board.mode === 'plan'}
                  aria-pressed={board.mode === 'plan'}
                  onclick={() => void handleMode('plan')}
                  disabled={modePending || resyncing}
                  title="Plan — read-only analysis before touching the workspace"
                >
                  PLAN
                </button>
              </div>
              {#if board.mode === 'explore'}
                <span class="explore-chip" title="Subagent sessions run read-only in Explore mode">
                  EXPLORE
                </span>
              {/if}
              <ModelMenu
                models={board.models}
                modelId={board.modelId}
                disabled={switchingModel || resyncing || board.models.length === 0}
                busy={board.busy}
                onSelect={(modelId) => void handleSelectModel(modelId)}
              />
              <button
                type="button"
                class="header-btn"
                onclick={() => void handleUndo()}
                disabled={!board.activeSessionId || board.busy || undoing || resyncing}
                title="Restore the latest file snapshot for this session"
                aria-label="Undo latest file change"
              >
                <span class="header-btn-glyph" aria-hidden="true">↶</span>
                <span class="header-btn-label">{undoing ? 'Undoing…' : 'Undo'}</span>
              </button>
              <button
                type="button"
                class="header-btn"
                class:on={inspectorOpen}
                aria-pressed={inspectorOpen}
                onclick={toggleInspector}
                title={inspectorOpen ? 'Hide inspector' : 'Show inspector'}
                aria-label={inspectorOpen ? 'Hide inspector' : 'Show inspector'}
              >
                <span class="header-btn-glyph" aria-hidden="true">◫</span>
                <span class="header-btn-label">Inspector</span>
              </button>
            </div>
          </div>

          <div class="header-sub">
            <div class="telemetry" aria-label="Session telemetry">
              <span class="metric" title="Input tokens across this session">
                <span class="metric-label">IN</span>
                <span class="metric-value">{formatTokens(telemetry.inputTokens)}</span>
              </span>
              <span class="metric" title="Output tokens across this session">
                <span class="metric-label">OUT</span>
                <span class="metric-value">{formatTokens(telemetry.outputTokens)}</span>
              </span>
              {#if telemetry.cacheReadTokens > 0}
                <span class="metric" title="Cache-read input tokens">
                  <span class="metric-label">CACHE</span>
                  <span class="metric-value">{formatTokens(telemetry.cacheReadTokens)}</span>
                </span>
              {/if}
              <span class="metric" title="Cost reported by the runtime for each completed step">
                <span class="metric-label">COST</span>
                <span class="metric-value">{formatCost(telemetry.costUsd)}</span>
              </span>
              <span class="metric" title="Provider steps in this session">
                <span class="metric-label">STEPS</span>
                <span class="metric-value">{stepCount}</span>
              </span>
              {#if diagnosticsCount.total > 0}
                <span
                  class="metric"
                  class:metric-warn={diagnosticsCount.errors > 0}
                  title={`LSP diagnostics: ${diagnosticsCount.errors} errors, ${diagnosticsCount.warnings} warnings`}
                >
                  <span class="metric-label">DIAG</span>
                  <span class="metric-value">{diagnosticsCount.total}</span>
                </span>
              {/if}
              {#if board.warnings.length > 0}
                <span
                  class="metric metric-warn"
                  title={board.warnings.join('\n')}
                >
                  <span class="metric-label">WARN</span>
                  <span class="metric-value">{board.warnings.length}</span>
                </span>
              {/if}
            </div>

            <div class="run-status">
              {#if board.busy}
                <span class="spinner" aria-hidden="true"></span>
                <span class="run-status-text" aria-live="polite" aria-atomic="true">
                  {statusText}
                </span>
                <button
                  type="button"
                  class="btn btn-danger btn-small"
                  onclick={() => void handleCancel()}
                  disabled={board.cancelling}
                  aria-label="Stop the running turn"
                >
                  {board.cancelling ? 'Stopping…' : '■ Stop'}
                </button>
              {:else if resyncing}
                <span class="run-status-text" aria-live="polite">Syncing…</span>
              {:else}
                <span class="run-status-text idle">Idle</span>
              {/if}
            </div>
          </div>
        </header>

        {#if board.alerts.length > 0}
          <div class="alert-stack" role="region" aria-label="Runtime alerts">
            {#each board.alerts as alert (alert.id)}
              <div class={`alert alert-${alert.kind}`} role="alert">
                <span class="alert-glyph" aria-hidden="true">{alertGlyph(alert.kind)}</span>
                <span class="alert-text">{alert.text}</span>
                <button
                  type="button"
                  class="alert-dismiss"
                  onclick={() => (board = dismissAlert(board, alert.id))}
                  aria-label="Dismiss alert"
                >
                  <span aria-hidden="true">✕</span>
                </button>
              </div>
            {/each}
          </div>
        {/if}

        <div class="transcript-wrap">
          <!-- svelte-ignore a11y_no_noninteractive_tabindex (keyboard-scrollable region) -->
          <div
            class="transcript"
            bind:this={scroller}
            onscroll={handleScroll}
            tabindex="0"
            role="region"
            aria-label="Conversation transcript"
          >
            <div class="transcript-content" bind:this={scrollContent}>
              {#if turns.length === 0}
                <EmptyState onPick={handleHint} />
              {:else}
                <div class="turns">
                  {#each turns as turn, index (turn.id)}
                    <TurnCard
                      {turn}
                      {index}
                      selectedCallId={board.selectedToolCallId}
                      onSelectTool={handleSelectTool}
                    />
                  {/each}
                </div>
              {/if}

              {#if board.ledgerNotices.length > 0}
                <ul class="ledger-notices" aria-label="Ledger notices">
                  {#each board.ledgerNotices as notice (notice.id)}
                    <li class={`ledger-notice notice-${notice.kind}`}>
                      <span class="notice-glyph" aria-hidden="true">{alertGlyph(notice.kind)}</span>
                      <span class="notice-text">{notice.text}</span>
                      <button
                        type="button"
                        class="notice-dismiss"
                        onclick={() => (board = dismissLedgerNotice(board, notice.id))}
                        aria-label="Dismiss notice"
                      >
                        <span aria-hidden="true">✕</span>
                      </button>
                    </li>
                  {/each}
                </ul>
              {/if}
            </div>
          </div>

          {#if showJump}
            <button
              type="button"
              class="jump-latest"
              onclick={jumpToLatest}
              aria-label="Jump to the latest message"
            >
              <span class="jump-arrow" aria-hidden="true">↓</span>
              Jump to latest
            </button>
          {/if}
        </div>

        <Composer
          bind:value={draft}
          busy={board.busy}
          cancelling={board.cancelling}
          statusText={statusText}
          canSend={canSend}
          locked={resyncing}
          {focusSignal}
          onSend={() => void handleSend()}
          onCancel={() => void handleCancel()}
        />
      </main>

      {#if inspectorOpen}
        <div class="inspector-host">
          <Inspector
            tool={toolSelected}
            todos={board.todos}
            warnings={board.warnings}
            diagnostics={board.diagnostics}
            onClose={closeInspector}
          />
        </div>
      {/if}
    </div>

    <div class="sr-only" aria-live="polite" aria-atomic="true">{board.announcement}</div>

    {#if workspaceModalOpen}
      <WorkspaceModal
        currentPath={board.workspacePath}
        busy={workspaceBusy}
        error={workspaceError}
        onCancel={closeWorkspaceDialog}
        onSubmit={submitWorkspace}
      />
    {/if}

    {#if updateModalOpen}
      <UpdateModal
        update={updateState}
        currentVersion={appVersion}
        busy={board.busy}
        onCheck={() => void handleCheckUpdates()}
        onRequestInstall={handleRequestInstall}
        onCancelInstall={handleCancelInstall}
        onConfirmInstall={() => void handleConfirmInstall()}
        onClose={closeUpdateDialog}
      />
    {/if}

    {#if permissionRequest}
      {@const activePermission = permissionRequest}
      {#key activePermission.id}
        <PermissionModal
          request={activePermission}
          onDecide={(decision) => handlePermissionDecision(activePermission, decision)}
        />
      {/key}
    {/if}

    <div class="toast-region" aria-live="polite">
      {#each toasts as toast (toast.id)}
        <div class={`toast toast-${toast.kind}`}>{toast.text}</div>
      {/each}
    </div>
  </div>
{/if}

<style>
  /* ---------------------------------------------------------------- Boot -- */
  .boot {
    display: flex;
    align-items: center;
    justify-content: center;
    height: 100%;
    padding: 24px;
    background-color: var(--ink);
    background-image:
      linear-gradient(to right, var(--line-faint) 1px, transparent 1px),
      linear-gradient(to bottom, var(--line-faint) 1px, transparent 1px);
    background-size: 32px 32px;
  }

  .boot-inner {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    width: min(360px, 100%);
    padding: 26px 26px 24px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--panel);
    box-shadow: var(--shadow);
  }

  .boot-brand {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-bottom: 24px;
  }

  .boot-word {
    font-size: 20px;
    font-weight: 660;
    letter-spacing: -0.025em;
    line-height: 1.15;
    color: var(--text);
  }

  .boot-tag {
    margin-top: 3px;
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-weight: 600;
    letter-spacing: 0.17em;
    color: var(--muted);
  }

  .boot-track {
    position: relative;
    width: 100%;
    height: 2px;
    margin-bottom: 16px;
    overflow: hidden;
    background: var(--line);
  }

  .boot-track span {
    position: absolute;
    top: 0;
    left: 0;
    width: 30%;
    height: 100%;
    background: var(--copper);
    animation: tc-sweep 1.35s ease-in-out infinite;
  }

  .boot-status {
    margin: 0 0 6px;
    color: var(--text);
    font-size: 13px;
    font-weight: 550;
  }

  .boot-hint {
    margin: 0;
    color: var(--muted);
    font-size: 11.5px;
    line-height: 1.55;
  }

  /* ----------------------------------------------------------- Shell ----- */
  .workbench {
    position: relative;
    height: 100%;
    overflow: hidden;
    background: var(--ink);
  }

  .app-frame {
    display: grid;
    grid-template-columns: var(--rail-w) minmax(0, 1fr) var(--inspector-w);
    height: 100%;
    min-height: 0;
    overflow: hidden;
  }

  .app-frame.inspector-collapsed {
    grid-template-columns: var(--rail-w) minmax(0, 1fr);
  }

  .ledger-column {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    height: 100%;
    overflow: hidden;
    background-color: var(--ink);
    background-image:
      linear-gradient(to right, var(--line-faint) 1px, transparent 1px),
      linear-gradient(to bottom, var(--line-faint) 1px, transparent 1px);
    background-size: 28px 28px;
  }

  .inspector-host {
    min-width: 0;
    min-height: 0;
    height: 100%;
    overflow: hidden;
  }

  /* ---------------------------------------------------------- Header ----- */
  .ledger-header {
    flex: none;
    padding: 12px 18px 9px;
    border-bottom: 1px solid var(--line);
    background: rgba(15, 18, 24, 0.92);
  }

  .header-main {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 8px 12px;
  }

  .title-block {
    flex: 1 1 180px;
    min-width: 0;
  }

  .title-eyebrow {
    display: flex;
    align-items: center;
    gap: 5px;
    margin-bottom: 4px;
    color: var(--muted-2);
  }

  .title-sep {
    color: var(--line-strong);
  }

  .session-id {
    color: var(--muted);
    letter-spacing: 0.08em;
  }

  .title-row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }

  .session-title {
    margin: 0;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 17px;
    font-weight: 650;
    letter-spacing: -0.022em;
    line-height: 1.25;
    color: var(--text);
  }

  .subagent-chip {
    flex: none;
    padding: 1px 5px;
    border: 1px solid var(--mint-line);
    border-radius: 2px;
    color: var(--mint);
    font-family: var(--font-mono);
    font-size: 7.5px;
    font-weight: 600;
    letter-spacing: 0.1em;
  }

  .busy-chip {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    flex: none;
    padding: 2px 6px;
    border: 1px solid var(--copper-line);
    border-radius: 2px;
    background: var(--copper-dim);
    color: var(--copper-soft);
    font-family: var(--font-mono);
    font-size: 7.5px;
    font-weight: 600;
    letter-spacing: 0.1em;
  }

  .busy-dot {
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: var(--copper);
    animation: tc-pulse 1.1s ease-in-out infinite;
  }

  .header-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    justify-content: flex-end;
  }

  .mode-toggle {
    display: inline-flex;
    gap: 2px;
    padding: 2px;
    border: 1px solid var(--line);
    border-radius: 5px;
    background: var(--ink);
  }

  .mode-toggle button {
    min-height: 26px;
    padding: 0 9px;
    border: 1px solid transparent;
    border-radius: 3px;
    background: transparent;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 9px;
    font-weight: 600;
    letter-spacing: 0.11em;
    cursor: pointer;
    transition:
      color 110ms ease,
      background-color 110ms ease,
      border-color 110ms ease;
  }

  .mode-toggle button:hover:not(:disabled) {
    color: var(--text);
    background: var(--panel-raised);
  }

  .mode-toggle button:disabled {
    opacity: 0.5;
    cursor: default;
  }

  .mode-toggle button.active {
    border-color: var(--copper-line);
    background: var(--copper-dim);
    color: var(--copper-soft);
  }

  .mode-toggle button:nth-child(2).active {
    border-color: var(--mint-line);
    background: var(--mint-dim);
    color: var(--mint);
  }

  .explore-chip {
    padding: 2px 6px;
    border: 1px solid var(--line-strong);
    border-radius: 2px;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8px;
    font-weight: 600;
    letter-spacing: 0.1em;
  }

  .header-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    min-height: 30px;
    padding: 0 8px;
    border: 1px solid var(--line);
    border-radius: 4px;
    background: transparent;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 9px;
    font-weight: 600;
    letter-spacing: 0.04em;
    cursor: pointer;
    transition:
      color 110ms ease,
      border-color 110ms ease,
      background-color 110ms ease;
  }

  .header-btn:hover:not(:disabled) {
    border-color: var(--line-strong);
    background: var(--panel-raised);
    color: var(--text);
  }

  .header-btn.on {
    border-color: var(--copper-line);
    background: var(--copper-dim);
    color: var(--copper-soft);
  }

  .header-btn:disabled {
    opacity: 0.4;
    cursor: default;
  }

  .header-btn-glyph {
    font-size: 11px;
    line-height: 1;
  }

  .header-sub {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 6px 12px;
    margin-top: 9px;
  }

  .telemetry {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: 3px 12px;
    min-width: 0;
  }

  .metric {
    display: inline-flex;
    align-items: baseline;
    gap: 4px;
    font-family: var(--font-mono);
    white-space: nowrap;
  }

  .metric-label {
    color: var(--muted-2);
    font-size: 7.5px;
    font-weight: 600;
    letter-spacing: 0.13em;
  }

  .metric-value {
    color: var(--text-soft);
    font-size: 10px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }

  .metric-warn .metric-value {
    color: var(--warning);
  }

  .run-status {
    display: flex;
    align-items: center;
    gap: 7px;
    min-height: 26px;
    margin-left: auto;
  }

  .run-status-text {
    max-width: 220px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--copper-soft);
    font-family: var(--font-mono);
    font-size: 9px;
    letter-spacing: 0.03em;
  }

  .run-status-text.idle {
    color: var(--muted-2);
  }

  /* ------------------------------------------------------ Transcript ----- */
  .transcript-wrap {
    position: relative;
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }

  .transcript {
    flex: 1;
    min-height: 0;
    padding: 18px 20px 26px;
    overflow-x: hidden;
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  .transcript:focus-visible {
    outline: 2px solid var(--copper);
    outline-offset: -2px;
  }

  .transcript-content {
    width: 100%;
    max-width: 860px;
    margin: 0 auto;
  }

  .turns {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .alert-stack {
    display: flex;
    flex: none;
    flex-direction: column;
    gap: 6px;
    padding: 9px 18px 0;
  }

  .alert {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 8px 9px 8px 11px;
    border: 1px solid var(--line);
    border-left: 3px solid var(--line-strong);
    border-radius: 5px;
    background: var(--panel-raised);
    color: var(--text-soft);
    font-size: 12px;
    line-height: 1.5;
  }

  .alert-error {
    border-color: var(--danger-line);
    border-left-color: var(--danger);
    background: var(--danger-dim);
    color: #ffd7d7;
  }

  .alert-warning {
    border-color: rgba(232, 194, 122, 0.32);
    border-left-color: var(--warning);
    background: var(--warning-dim);
    color: #f6e3bb;
  }

  .alert-success {
    border-left-color: var(--success);
    background: var(--success-dim);
  }

  .alert-info {
    border-left-color: var(--mint);
    background: var(--mint-dim);
  }

  .alert-glyph {
    flex: none;
    width: 12px;
    margin-top: 2px;
    font-family: var(--font-mono);
    font-size: 9px;
    text-align: center;
  }

  .alert-text {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
    white-space: pre-wrap;
  }

  .alert-dismiss,
  .notice-dismiss {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    width: 22px;
    height: 22px;
    padding: 0;
    border: 1px solid transparent;
    border-radius: 3px;
    background: transparent;
    color: inherit;
    opacity: 0.6;
    font-family: var(--font-mono);
    font-size: 9px;
    cursor: pointer;
  }

  .alert-dismiss:hover,
  .notice-dismiss:hover {
    border-color: var(--line-strong);
    background: rgba(0, 0, 0, 0.18);
    opacity: 1;
  }

  .ledger-notices {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 14px 0 0;
    padding: 0;
    list-style: none;
  }

  .ledger-notice {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 7px 8px 7px 10px;
    border: 1px solid var(--line);
    border-left: 2px solid var(--line-strong);
    border-radius: 0 4px 4px 0;
    background: rgba(19, 25, 34, 0.72);
    color: var(--text-soft);
    font-size: 12px;
    line-height: 1.5;
  }

  .ledger-notice.notice-error {
    border-left-color: var(--danger);
    background: var(--danger-dim);
    color: #ffd7d7;
  }

  .ledger-notice.notice-warning {
    border-left-color: var(--warning);
  }

  .ledger-notice.notice-success {
    border-left-color: var(--success);
  }

  .ledger-notice.notice-info {
    border-left-color: var(--mint);
  }

  .notice-glyph {
    flex: none;
    width: 12px;
    margin-top: 2px;
    font-family: var(--font-mono);
    font-size: 9px;
    text-align: center;
  }

  .notice-text {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
    white-space: pre-wrap;
  }

  .jump-latest {
    position: absolute;
    bottom: 12px;
    left: 50%;
    z-index: 5;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 6px 12px;
    transform: translateX(-50%);
    border: 1px solid var(--copper-line);
    border-radius: 20px;
    background: var(--panel-raised);
    color: var(--copper-soft);
    font-family: var(--font-mono);
    font-size: 9px;
    font-weight: 600;
    letter-spacing: 0.05em;
    cursor: pointer;
    box-shadow: 0 8px 22px rgba(0, 0, 0, 0.4);
    transition:
      background-color 120ms ease,
      border-color 120ms ease;
  }

  .jump-latest:hover {
    border-color: var(--copper);
    background: var(--copper-dim);
  }

  .jump-arrow {
    font-size: 10px;
    line-height: 1;
  }

  /* ---------------------------------------------------------- Toasts ----- */
  .toast-region {
    position: fixed;
    right: 16px;
    bottom: 16px;
    z-index: 70;
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 6px;
    max-width: min(380px, calc(100vw - 32px));
    pointer-events: none;
  }

  .toast {
    pointer-events: auto;
    padding: 8px 11px;
    border: 1px solid var(--line-strong);
    border-left: 2px solid var(--mint);
    border-radius: 5px;
    background: var(--panel-raised);
    color: var(--text);
    font-size: 11.5px;
    line-height: 1.45;
    box-shadow: var(--shadow);
    animation: tc-rise 160ms ease both;
    overflow-wrap: anywhere;
  }

  .toast-success {
    border-left-color: var(--success);
  }

  .toast-warning {
    border-left-color: var(--warning);
  }

  .toast-error {
    border-left-color: var(--danger);
  }

  /* ------------------------------------------------------- Responsive ---- */
  @media (max-width: 1259px) {
    .app-frame,
    .app-frame.inspector-collapsed {
      grid-template-columns: 224px minmax(0, 1fr);
    }

    .inspector-host {
      position: fixed;
      top: 0;
      right: 0;
      bottom: 0;
      z-index: 30;
      width: min(392px, calc(100vw - 72px));
      height: auto;
      box-shadow: var(--shadow);
    }

    .ledger-header {
      padding: 10px 14px 8px;
    }

    .alert-stack {
      padding: 8px 14px 0;
    }

    .transcript {
      padding: 16px 14px 22px;
    }
  }

  @media (max-width: 1040px) {
    .header-btn-label {
      display: none;
    }

    .header-btn {
      padding: 0 8px;
    }
  }
</style>
