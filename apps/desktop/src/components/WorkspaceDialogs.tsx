// These workbench tools share one local entry point. Do not put
// credential entry, approval prompts or keyboard pickers behind this load.
import { DiagnosticsDialog } from './DiagnosticsDialog';
import { SessionJobsDialog } from './SessionJobsDialog';
import { WorkerActivityDialog } from './WorkerActivityDialog';

export const WorkspaceDialogs = {
  DiagnosticsDialog,
  SessionJobsDialog,
  WorkerActivityDialog,
};
