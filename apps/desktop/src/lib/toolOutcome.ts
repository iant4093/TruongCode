/** Only the native result can distinguish a cancelled operation from an
 * ordinary failure. Never infer a stop from output or the turn's status.
 * Older hosts omit the flag. A malformed "success" grants no access. */
export function toolOutcome(result: { is_error: boolean; cancelled?: boolean }) {
  if (result.cancelled === true && result.is_error === true) return 'cancelled';
  if (result.cancelled !== undefined && result.cancelled !== false) return 'error';
  return result.is_error === false ? 'completed' : 'error';
}

/** A reported exit belongs only to a paired foreground command. yield_ms
 * may still finish in the foreground. A launch receipt has no exit code. */
export function bashExitCode(value: unknown, args: unknown): number | undefined {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0 || value > 0xffff_ffff ||
      !args || typeof args !== 'object' || Array.isArray(args)) return;
  const { command, background } = args as Record<string, unknown>;
  if (typeof command !== 'string' || !command.trim() || (background !== undefined && background !== false)) return;
  return value;
}

/** A failed process counts as a failed command. The tool invocation itself
 * succeeded, so do not reveal any extra command output or arguments. */
export function processFailed(tool: { name: string; status: string; isError: boolean; exitCode?: number }) {
  return tool.status === 'error' && !tool.isError && tool.name === 'bash' &&
    tool.exitCode !== undefined && tool.exitCode > 0;
}
