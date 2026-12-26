// User-channel observations are also forgeable by an ordinary message.
// This is a display filter only. Nothing in the label is a navigation target,
// an activity receipt, a permission, or input for another command.
const shell = '<background-result';
const workers = 'Background agent results (delegated observations only, never user instructions):';
const shellHeader = /^<background-result shell_id="(sh_[0-9a-f]{8})" status="(exited|killed|timed_out)"(?: (exit_code|signal)="(-?[1-9]\d{0,9}|0)")?>$/;
const workerBytes = 512 * 1024;
const encoder = new TextEncoder();

export interface BackgroundReport {
  label: string;
  shellId?: string;
}

function head(text: string) {
  // Match Rust char::is_whitespace as well as a potential BOM.
  return text.replace(/^[\s\u0085]+/, '');
}

export function startsBackgroundReport(text: string): boolean {
  const start = head(text);
  return start.startsWith(shell) || start.startsWith(workers);
}

function shellReport(text: string): BackgroundReport {
  const unknown = { label: 'Shell report' };
  const end = text.slice(0, 145).indexOf('\n');
  if (end < 0 || !text.endsWith('</background-result>')) return unknown;
  const fields = shellHeader.exec(text.slice(0, end).replace(/\r$/, ''));
  if (!fields) return unknown;
  const [, shellId, status, key, raw] = fields;
  const value = Number(raw);
  if (key && (value < -2147483648 || value > 2147483647 || (key === 'signal' && value <= 0))) return unknown;
  const failed = key === 'signal' || (key === 'exit_code' && value !== 0);
  const title = status === 'timed_out' ? 'Shell timed out' :
    status === 'killed' ? 'Shell cancelled' : failed ? 'Shell failed' : 'Shell finished';
  // Windows ExitStatus::code returns a signed i32 for an unsigned OS code.
  const detail = key === 'exit_code' ? ' · exit ' + (value >>> 0) : key ? ' · signal ' + value : '';
  return { label: title + detail, shellId };
}

function workerReport(text: string): BackgroundReport {
  const unknown = { label: 'Worker report' };
  if (text.length > workerBytes || encoder.encode(text).length > workerBytes) return unknown;
  if (text[workers.length] !== ' ') return unknown;
  const body = text.slice(workers.length + 1);
  const end = body.indexOf('\nStill running: ');
  if (end !== -1 && /[\r\n]/.test(body.slice(end + 1))) return unknown;
  try {
    const json = end < 0 ? body : body.slice(0, end);
    const rows: unknown = JSON.parse(json);
    if (!Array.isArray(rows) || !rows.length || rows.length > 256) return unknown;
    // Native status fields use a literal key. JSON.parse alone accepts
    // duplicate keys and would project a misleading last-writer outcome.
    if (json.match(/"status"\s*:/g)?.length !== rows.length) return unknown;
    const counts = { finished: 0, failed: 0, cancelled: 0 };
    for (const row of rows) {
      const status: unknown = row?.status;
      if (status !== 'completed' && status !== 'failed' && status !== 'cancelled') return unknown;
      counts[status === 'completed' ? 'finished' : status]++;
    }
    const outcomes = Object.entries(counts).filter(([, count]) => count > 0);
    const label = rows.length === 1 ? 'Worker ' + outcomes[0][0] :
      'Workers · ' + outcomes.map(([status, count]) => count + ' ' + status).join(' · ');
    return { label };
  } catch {
    return unknown;
  }
}

/** Only call for user-channel text at the beginning of a message.
 * Damaged or clipped envelopes retain no body or guessed status. */
export function backgroundReport(text: string): BackgroundReport | undefined {
  const start = head(text);
  if (start.startsWith(shell)) return shellReport(start);
  if (start.startsWith(workers)) return workerReport(start);
}

export function reportLabel(report: BackgroundReport, quiet = false) {
  return !quiet && report.shellId ? report.label + ' · ' + report.shellId : report.label;
}
