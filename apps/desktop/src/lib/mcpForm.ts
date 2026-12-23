import type { PendingQuestion, QuestionPrompt } from '../contract';
import type { QuestionPage } from './questionDrafts';
import { activeSteer, steerOwner } from './steering';
import type { WorkbenchState } from './workbench';

type Origin = NonNullable<PendingQuestion['mcp']>;

function name(value: unknown) {
  return typeof value === 'string' && value === value.trim() && /^[A-Za-z0-9._ -]{1,64}$/.test(value);
}

function bounded(text: string, max: number) {
  return text.length > 0 && text.length <= 2 * max && Array.from(text).length <= max;
}

// Called only after the common question guards. A malformed origin or
// decision prompt must never fall through to ordinary one-step submission.
export function validMcpForm(origin: unknown, prompts: QuestionPrompt[]): origin is Origin {
  if (!origin || typeof origin !== 'object' || Array.isArray(origin)) return false;
  const { server, tool, transport } = origin as Origin;
  if (!name(server) || !name(tool) || (transport !== 'stdio' && transport !== 'streamable_http')) return false;
  const decision = prompts.at(-1);
  if (!decision || decision.custom !== false || decision.multiple !== false ||
      decision.options.length !== 2 || decision.options[0]?.label !== 'Decline' ||
      decision.options[1]?.label !== 'Send to ' + server ||
      decision.options.some(option => option.description !== undefined)) return false;
  return Array.from(prompts).every(prompt => !!prompt && bounded(prompt.question, 500) &&
    (prompt.header === undefined || bounded(prompt.header, 30)) &&
    typeof prompt.multiple === 'boolean' && typeof prompt.custom === 'boolean' &&
    (prompt.custom || prompt.options.length > 0) &&
    Array.from(prompt.options).every(option => !!option && bounded(option.label, 80) &&
      (option.description === undefined || bounded(option.description, 200))));
}

/** The broker binds each request to a live invocation. Only its exact
 * running primary can display it. A child also needs a verified ancestry
 * and a live launch receipt from this primary. */
export function mcpFormOwner(
  board: WorkbenchState, request: PendingQuestion, owner: { root: string; workspace: string } | null,
): string | null {
  const chat = steerOwner(board);
  if (!chat || owner?.root !== chat.session_id || owner.workspace !== chat.workspace_path) return null;
  const launch = activeSteer(board);
  const source = request.session_id;
  if (board.steering && !launch) return null;
  if (source === chat.session_id) return JSON.stringify([chat, launch?.turn.turn_id]);
  const rows = board.sessions.filter(row => row.id === source);
  const child = rows[0];
  if (!launch || rows.length !== 1 || !child.parent_id || !Number.isSafeInteger(child.created_at)) return null;
  return JSON.stringify([launch.turn, child.id, child.parent_id, child.created_at]);
}

/** Keep field drafts in memory, but never restore a sharing choice. */
export function unconfirmed(page: QuestionPage): QuestionPage {
  const last = page.drafts.length - 1;
  return {
    index: Math.min(page.index, last),
    drafts: page.drafts.map((draft, i) => i === last ? { selected: [], custom: '', other: false } : draft),
  };
}

const failures = new Set([
  'Use plain text only. Do not enter credentials or URLs in an MCP form.',
  'Enter a number within the requested range, without rounding.',
  'Check the length of your text against the requested range.',
  'Choose the requested number of options, or leave an optional field out.',
]);

export function mcpFormFailure(reason: unknown) {
  const message = typeof reason === 'string' ? reason.replace(/^invalid answer: /, '') : '';
  return failures.has(message) ? message : 'Check your answers and review the sharing choice again.';
}
