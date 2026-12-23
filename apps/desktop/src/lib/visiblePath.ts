import { filePaths } from './filePathCopy';

// The host owns file access. Only render a normal workspace-relative label
// from its bounded projection. Reject malformed lists as a unit.
export function visibleWorkspacePath(workspace: string, path: string): boolean {
  if (typeof path !== 'string' || !filePaths(workspace, path) || path.includes('\uFFFD') ||
      new TextEncoder().encode(path).length > 4096) return false;
  // Mirror the host's visible_path and protected_component checks. FilePaths also
  // rejects controls, bidi aliases and platform-specific device names.
  const parts = path.split('/');
  return parts.length <= 128 && parts.every(part =>
    part === part.trim() && !part.startsWith('.') && !part.endsWith('.') &&
    !/^(?:con|prn|aux|nul|com[1-9]|lpt[1-9]|node_modules|credentials|secrets?|id_rsa|id_ed25519|id_dsa|id_ecdsa|env)\s*(?:\.|$)/i.test(part) &&
    !/^(?:artifact\.json|authorized_keys|known_hosts|desktop\.ini|auth\.(?:toml|json|ya?ml|ini))$/i.test(part) &&
    !/(?:^|\.)(?:env|key|pem|p12|pfx|jks|kdbx|credentials|secrets)(?:\.|$)/i.test(part));
}
