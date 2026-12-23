// T74: quiet auto-accept.
//
// When a chat's access mode auto-approves a permission request (per-chat
// Accept edits / Accept all, the legacy global `autoAcceptPermissions`
// fallback, or a subagent child / background session inheriting an
// auto-approving mode), the request is answered `allow` once with **no**
// per-action feedback: no info toast, no permission chime and no OS
// notification. The composer's Access shield/badge (Accept edits / Accept all)
// is the quiet indicator that the mode is on; real prompts still chime/notify
// and still open the modal.
//
// Only a failed auto-approval is surfaced: one error toast per burst of
// overlapping auto-approvals (several requests in flight when the host bridge
// fails collapse into one message; a later failure after they settle toasts
// again). A stale request (`replyPermission` resolving `false`) stays silent
// because the runtime already resolved it.
//
// Pure/DI so Vitest can prove the silence without React or Tauri.

import type { PermissionDecision, PermissionRequest } from '../contract';
import { permissionAutoApproved } from './accessMode';
import type { ToastKind } from './toastBus';

type AutoAcceptRequest = Pick<PermissionRequest, 'id' | 'action' | 'target'>;

/** Error toast copy when an auto-approval IPC call rejects (unchanged from T60). */
export const AUTO_ACCEPT_ERROR_TOAST =
  'Could not auto-accept the permission request — try again.';

export interface AutoAcceptRuntime {
  /** Host reply wrapper (`replyPermission`): resolves to whether it was delivered. */
  reply: (requestId: string, decision: PermissionDecision) => Promise<boolean>;
  /** Toast sink for the single failure message (App's `pushToast`). */
  toast: (kind: ToastKind, text: string) => void;
}

export interface AutoAcceptController {
  /**
   * Answer an already-approved request `allow` once, silently. Never rejects:
   * an IPC failure toasts once per in-flight burst and resolves `false`; a
   * stale request (`false`) stays silent.
   */
  accept: (request: AutoAcceptRequest) => Promise<boolean>;
  /** How many auto-approvals are awaiting the host (tests/diagnostics). */
  inFlight: () => number;
}

/**
 * Create one quiet auto-accept sender. State is scoped to the controller so
 * App can keep it in a ref for the lifetime of the window.
 */
export function createAutoAcceptController(runtime: AutoAcceptRuntime): AutoAcceptController {
  let inFlight = 0;
  let failureReported = false;
  return {
    async accept(request: AutoAcceptRequest): Promise<boolean> {
      if (!permissionAutoApproved('acceptAll', request)) return false;
      inFlight += 1;
      try {
        return await runtime.reply(request.id, 'allow');
      } catch {
        if (!failureReported) {
          failureReported = true;
          runtime.toast('error', AUTO_ACCEPT_ERROR_TOAST);
        }
        return false;
      } finally {
        inFlight -= 1;
        if (inFlight === 0) failureReported = false;
      }
    },
    inFlight: () => inFlight,
  };
}
