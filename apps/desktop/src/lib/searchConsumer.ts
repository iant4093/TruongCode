/** One independent consumer per mounted surface. */
export function searchConsumerId(): string {
  if (typeof crypto.randomUUID === 'function') return crypto.randomUUID();
  // Some WebViews expose getRandomValues alone on custom URL schemes.
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6]! & 15) | 64;
  bytes[8] = (bytes[8]! & 63) | 128;
  const id = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
  return [id.slice(0, 8), id.slice(8, 12), id.slice(12, 16), id.slice(16, 20), id.slice(20)].join('-');
}
