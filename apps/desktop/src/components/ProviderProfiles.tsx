import { useId, useLayoutEffect, useRef, useState } from 'react';
import type { ProviderProfileGroup, SetupProvider } from '../contract';
import type { ProfileSwitchFailure, ProviderProfileControl } from '../lib/settings';
import { Spinner } from './ui';

const errors: Record<ProfileSwitchFailure, string> = {
  busy: 'Wait for running chats to finish before switching accounts.',
  changed: 'Saved accounts changed. Refresh Settings and choose the account again.',
  failed: 'The previous account is still selected. Check the provider and try again.',
  reload: 'The account switched. Refresh Settings to see the current selection.',
  unknown: 'Could not confirm the switch. Refresh Settings to check the current account.',
};

export function ProviderProfiles({ control, provider, name, visible, onRefresh }: {
  control: ProviderProfileControl;
  provider: SetupProvider;
  name: string;
  visible: () => boolean;
  onRefresh: () => void;
}) {
  const id = useId();
  const select = useRef<HTMLSelectElement>(null);
  const action = useRef<HTMLButtonElement>(null);
  const returnFocus = useRef(false);
  const [draft, setDraft] = useState<{
    group: ProviderProfileGroup; revision: string; provider: SetupProvider; name: string; failure?: ProfileSwitchFailure;
  } | null>(null);
  const group = control.groups.get(provider.id);
  const edit = draft && draft.group === group && draft.provider === provider && draft.revision === control.revision
    ? draft : null;
  const pending = control.pending === provider.id;
  const disabled = control.locked || control.busy || control.pending !== null;
  const failure = edit?.failure;
  const refresh = failure === 'changed' || failure === 'reload' || failure === 'unknown';

  useLayoutEffect(() => {
    if (disabled || !returnFocus.current) return;
    returnFocus.current = false;
    if (document.activeElement === document.body && !document.querySelector('[aria-modal="true"]')) {
      (refresh ? action : select).current?.focus({ preventScroll: true });
    }
  }, [disabled, edit, refresh]);

  if (!group) return null;
  const value = edit?.name ?? group.active;
  async function apply() {
    if (disabled || !group || !visible()) return;
    if (refresh) {
      onRefresh();
      return;
    }
    if (!edit || edit.name === group.active || !group.choices.includes(edit.name)) return;
    returnFocus.current = true;
    const failed = await control.apply(group, edit.name);
    setDraft(failed ? { ...edit, failure: failed } : null);
  }

  return (
    <div className="settings-provider-profiles">
      <div className="settings-pref-copy">
        <label htmlFor={id} className="settings-provider-name">Saved account</label>
        <p className="muted settings-provider-desc" id={id + '-help'}>
          Applies across projects for this provider.
          {group.environment_override && ' The environment key takes precedence over the saved account.'}
        </p>
      </div>
      <div className="row settings-profile-actions">
        <select id={id} ref={select} className="settings-select" value={value}
          aria-label={'Saved account for ' + name} aria-describedby={id + '-help'}
          disabled={disabled || refresh} onChange={event => {
            const name = event.target.value;
            if (disabled || refresh || !visible() || !group.choices.includes(name)) return;
            setDraft({ group, revision: control.revision, provider, name });
          }}>
          {group.choices.map(choice => (
            <option value={choice} key={choice}>{choice === group.active ? choice + ' (current)' : choice}</option>
          ))}
        </select>
        <button type="button" ref={action} className="button" data-profile-action=""
          aria-label={refresh ? 'Refresh saved accounts for ' + name : 'Switch saved account for ' + name}
          aria-busy={pending || undefined} disabled={disabled || (!refresh && value === group.active)}
          onKeyDown={event => {
            if ((event.key === 'Enter' || event.key === ' ') &&
                (event.repeat || event.nativeEvent.isComposing || event.keyCode === 229)) event.preventDefault();
          }}
          onClick={apply}>
          {pending ? <><Spinner size={12} /> Switching…</> : refresh ? 'Refresh' : 'Switch'}
        </button>
      </div>
      {failure && <div className="error-banner" role="alert">{errors[failure]}</div>}
    </div>
  );
}
