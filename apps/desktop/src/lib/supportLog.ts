import { captureJson, checkedCapture, type DiagnosticCapture } from './diagnostics';

const fields = [
  'turns_completed', 'turns_cancelled', 'turns_failed', 'turns_at_step_limit',
  'tool_results', 'tool_errors', 'tool_previews', 'context_compactions',
  'retry_network', 'retry_rate_limit', 'retry_server', 'retry_other',
] as const;

type Counts = Readonly<Record<typeof fields[number], number> & { tool_cancellations?: number }>;
export type SupportLogPreview = Readonly<{ ticket: string; contents: string; events: Counts }>;

function invalid() {
  return new Error('Invalid support log preview.');
}

export function checkedSupportTicket(value: unknown): string {
  if (typeof value !== 'string' || value.length !== 36 ||
      !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(value)) {
    throw invalid();
  }
  return value;
}

function counter(value: unknown): number {
  if (typeof value !== 'number' || !Number.isInteger(value) ||
      value < 0 || value > 0xffffffff || Object.is(value, -0)) throw invalid();
  return value;
}

/** Display only the exact bytes the host proposes to save. Rebuild the report
 * from explicitly allowed values. Byte comparison also rejects duplicate keys,
 * hidden fields and a different (e.g. previously opened) capture. */
export function checkedSupportLog(value: unknown, source: DiagnosticCapture): SupportLogPreview {
  if (!value || typeof value !== 'object' || Reflect.ownKeys(value).length !== 2) throw invalid();
  const ticket = checkedSupportTicket(Object.getOwnPropertyDescriptor(value, 'ticket')?.value);
  const contents: unknown = Object.getOwnPropertyDescriptor(value, 'contents')?.value;
  if (typeof contents !== 'string' || contents.length > 4096) throw invalid();
  let parsed;
  try {
    parsed = JSON.parse(contents);
  } catch {
    throw invalid();
  }
  const format = 'truongcode.support.v1';
  if (!parsed || parsed.format !== format || !parsed.events ||
      !['x64', 'arm64', 'other'].includes(parsed.architecture) || typeof parsed.debug_build !== 'boolean') {
    throw invalid();
  }
  const capture = checkedCapture(parsed.capture);
  if (capture.runtime !== 'desktop' || captureJson(capture) !== captureJson(source)) throw invalid();
  const cancellations = Object.hasOwn(parsed.events, 'tool_cancellations')
    ? counter(parsed.events.tool_cancellations) : 0;
  const events = Object.freeze({
    ...Object.fromEntries(fields.map((key) => [key, counter(parsed.events[key])])),
    ...(cancellations ? { tool_cancellations: cancellations } : {}),
  }) as Counts;
  if (Math.min(0xffffffff, events.tool_errors + cancellations) > events.tool_results ||
      events.tool_previews > events.tool_results) throw invalid();
  const report = {
    format,
    architecture: parsed.architecture,
    debug_build: parsed.debug_build,
    uptime_minutes: counter(parsed.uptime_minutes),
    capture,
    events,
  };
  if (JSON.stringify(report, null, 2) !== contents) throw invalid();
  return Object.freeze({ ticket, contents, events });
}
