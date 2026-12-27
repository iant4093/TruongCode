import { generateTitle, type TitleTarget } from '../contract';
import { hasCommandControl } from './composer';
import { SESSION_TITLE_MAX_CHARS, validateSessionTitle } from './sessions';

function owner(target: TitleTarget): string {
  return JSON.stringify([target.workspace, target.session_id]);
}

/** Closing Rename retires the result, not the native model request. A later
 * dialog can wait for completion without inheriting the previous preview. */
export class TitleSuggestions {
  private readonly pending = new Map<string, Promise<void>>();

  waitingFor(target: TitleTarget) {
    return this.pending.get(owner(target));
  }

  async request(target: TitleTarget, current: () => boolean): Promise<string | null> {
    const key = owner(target);
    if (this.pending.has(key) || !current()) return null;

    // Reserve the owner before dispatch. Never include the unsaved title field.
    const request = Promise.resolve().then(() => current() ? generateTitle(target) : null);
    this.pending.set(key, request.then(() => undefined, () => undefined));
    try {
      const title = await request;
      if (!current() || typeof title !== 'string' || title.length > 2 * SESSION_TITLE_MAX_CHARS ||
          hasCommandControl(title) || validateSessionTitle(title)) return null;
      return title.trim();
    } catch {
      return null;
    } finally {
      this.pending.delete(key);
    }
  }
}
