/** Only the native result can distinguish a cancelled operation from an
 * ordinary failure. Never infer a stop from output or the turn's status.
 * Older hosts omit the flag. A malformed "success" grants no access. */
export function toolOutcome(result: { is_error: boolean; cancelled?: boolean }) {
  if (result.cancelled === true && result.is_error === true) return 'cancelled';
  if (result.cancelled !== undefined && result.cancelled !== false) return 'error';
  return result.is_error === false ? 'completed' : 'error';
}
