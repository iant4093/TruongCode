import { localFeature } from './localFeature';

export function panel<T, K extends keyof T>(load: () => Promise<T>, url: string, key: K) {
  return localFeature(async (attempt) => {
    // Both webviews cache module load errors for the lifetime of a document.
    // A new query gets a fresh module record for the same bundled asset on
    // explicit retry, without reloading the workbench or reading error URLs.
    const module: T = attempt && import.meta.env.PROD
      ? await import(/* @vite-ignore */ url + '?retry=' + attempt)
      : await load();
    return module[key];
  });
}
