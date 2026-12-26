import type { FileTarget } from './fileNavigation';
import type { ToolStepView } from './ledger';
import { diagnosticFile } from './lspDiagnostic';
import { visibleWorkspacePath } from './visiblePath';

// Keep request details short and numeric. A limit is not a count of returned
// lines. Negative offsets count back from EOF, without revealing file length.
const smallInteger = (value: unknown): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value) && value !== 0 && Math.abs(value) <= 999_999;

/** Decoration only, after the existing file action has verified a text target.
 * Never offer an action, infer a range from output or reveal omitted defaults. */
export function readRequestLabel(tool: ToolStepView, workspace: string, file?: FileTarget | null) {
  if (tool.name !== 'read' || tool.status !== 'completed' || tool.isError || tool.truncated ||
      !tool.messageId || !tool.callId || tool.images.length || tool.changeChecked || tool.diff !== null ||
      !file?.line || !tool.arguments || typeof tool.arguments !== 'object' || Array.isArray(tool.arguments)) return;
  const args = tool.arguments as Record<string, unknown>;
  if (typeof args.path !== 'string' || Object.keys(args).some(key => !['path', 'offset', 'limit'].includes(key))) return;
  const parts: string[] = [];
  if (Object.hasOwn(args, 'offset')) {
    if (!smallInteger(args.offset) || (args.offset > 0 && args.offset !== file.line)) return;
    parts.push('offset ' + args.offset);
  }
  if (Object.hasOwn(args, 'limit')) {
    if (!smallInteger(args.limit) || args.limit < 1) return;
    parts.push('limit ' + args.limit);
  }
  if (!parts.length || diagnosticFile(workspace, args.path.replace(/^(?:\.\/)+/, '')) !== file.path ||
      !visibleWorkspacePath(workspace, file.path)) return;
  const fields = ' · ' + parts.join(' · ');
  const characters = Array.from(file.path);
  const budget = 84 - fields.length;
  const path = characters.length > budget ? characters.slice(0, budget - 1).join('') + '…' : file.path;
  return { path, fields, label: path + fields };
}
