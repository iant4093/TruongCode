import type { PlatformKind } from './openIn';
import { countDiagnostics } from './ledger';
import type { WorkbenchState } from './workbench';

export type DiagnosticAction = 'inspect' | 'open' | 'save' | 'support';

const FORMAT = 'truongcode.diagnostics.v1';
const MAX_COUNT = 65535;

function oneOf<const T extends string>(...allowed: T[]) {
  return (value: unknown): value is T => typeof value === 'string' && allowed.includes(value as T);
}

function version(value: unknown): value is string {
  return typeof value === 'string' && (value === 'unavailable' ||
    (value.length <= 17 && /^(?:0|[1-9]\d{0,4})(?:\.(?:0|[1-9]\d{0,4})){2}$/.test(value)));
}

const count = (value: unknown): value is number => typeof value === 'number' &&
  Number.isInteger(value) && value >= 0 && value <= MAX_COUNT && !Object.is(value, -0);
const flag = (value: unknown): value is boolean => typeof value === 'boolean';

// A closed set of scalars, also checked by diagnostics_capture.rs before
// saving and after reading. There are no extension fields or free-form labels.
const schema = {
  format: oneOf(FORMAT),
  version,
  platform: oneOf('mac', 'windows', 'other'),
  runtime: oneOf('desktop', 'preview'),
  layout: oneOf('compact', 'regular'),
  activity: oneOf('idle', 'running', 'cancelling'),
  running: count,
  warnings: count,
  models: count,
  agents: count,
  lsp_errors: count,
  lsp_warnings: count,
  thinking: flag,
  caching: flag,
  fast: flag,
};

export type DiagnosticCapture = Readonly<{
  [K in keyof typeof schema]: typeof schema[K] extends (value: unknown) => value is infer T ? T : never;
}>;

const keys = Object.keys(schema) as (keyof DiagnosticCapture)[];

/** Copy only validated properties. Never stringify the received object or
 * evaluate an accessor, inherited value or toJSON override. */
export function checkedCapture(value: unknown): DiagnosticCapture {
  const invalid = () => new Error('Invalid diagnostics capture.');
  if (!value || typeof value !== 'object' || Reflect.ownKeys(value).length !== keys.length ||
      (Object.getPrototypeOf(value) !== Object.prototype && Object.getPrototypeOf(value) !== null)) {
    throw invalid();
  }
  const clean: Record<string, unknown> = {};
  for (const key of keys) {
    const field = Object.getOwnPropertyDescriptor(value, key);
    if (!field?.enumerable || !('value' in field) || !schema[key](field.value)) throw invalid();
    clean[key] = field.value;
  }
  return Object.freeze(clean) as DiagnosticCapture;
}

export function captureJson(capture: DiagnosticCapture): string {
  return JSON.stringify(checkedCapture(capture), null, 2);
}

type Observations = Pick<WorkbenchState, 'cancelling' | 'warnings' | 'models' | 'agents' | 'diagnostics'>;
type Environment = {
  appVersion: string | null;
  platform: PlatformKind;
  desktop: boolean;
  narrow: boolean;
  running: number;
};

/** A single explicit observation of state already in memory. Do not spread
 * a settings, model, transcript or session object into the capture. */
export function createDiagnosticCapture(board: Observations, env: Environment): DiagnosticCapture {
  const bounded = (size: number) => Math.min(size, MAX_COUNT);
  const { errors, warnings } = countDiagnostics(board.diagnostics);
  return checkedCapture({
    format: FORMAT,
    version: version(env.appVersion) ? env.appVersion : 'unavailable',
    platform: schema.platform(env.platform) ? env.platform : 'other',
    runtime: env.desktop ? 'desktop' : 'preview',
    layout: env.narrow ? 'compact' : 'regular',
    activity: board.cancelling ? 'cancelling' : env.running > 0 ? 'running' : 'idle',
    running: bounded(env.running),
    warnings: bounded(board.warnings.length),
    models: bounded(board.models.length),
    agents: bounded(board.agents.length),
    lsp_errors: bounded(errors),
    lsp_warnings: bounded(warnings),
    thinking: board.models.some((model) => model.supports_thinking === true),
    caching: board.models.some((model) => model.supports_caching === true),
    fast: board.models.some((model) => model.supports_fast === true),
  } satisfies DiagnosticCapture);
}
