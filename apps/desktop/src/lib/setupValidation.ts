import type { SetupProvider } from '../contract';

type KeyPolicy = Pick<SetupProvider, 'env_only' | 'key_required' | 'key_source'>;

/** Older hosts omit the flag. An unexpected value must not enable a key editor. */
export function environmentOnly(provider: KeyPolicy): boolean {
  return provider.env_only !== undefined && provider.env_only !== false;
}

export function validKeyPolicy(provider: KeyPolicy): boolean {
  return !environmentOnly(provider) || (provider.env_only === true && provider.key_required === true &&
    (provider.key_source === 'missing' || provider.key_source === 'environment'));
}

export function missingEnvironment(provider: KeyPolicy): boolean {
  return environmentOnly(provider) && (!validKeyPolicy(provider) || provider.key_source !== 'environment');
}

export function environmentName(name?: string): string {
  return typeof name === 'string' && /^[A-Za-z_][A-Za-z0-9_]{0,127}$/.test(name)
    ? name : 'the configured environment variable';
}

export function environmentHelp(name?: string): string {
  return `Set ${environmentName(name)} and restart TruongCode, or choose another provider.`;
}
