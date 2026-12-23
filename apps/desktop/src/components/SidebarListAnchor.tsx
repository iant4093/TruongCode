import { Component, type ReactElement, type RefObject } from 'react';
import { readSidebarPlace, restoreSidebarPlace, type SidebarPlace } from '../lib/sidebarAnchor';

interface Props {
  children: ReactElement;
  sidebar: RefObject<HTMLElement | null>;
  scope: string;
  revision: object;
  resyncing: boolean;
  blocked: boolean;
}

/** Capture just before React changes the DOM, then place the exact same row
 * before paint. A layout effect cleanup would already see reordered rows. */
export class SidebarListAnchor extends Component<Props, object, SidebarPlace | null> {
  private disabled?: { place: SidebarPlace; cancel: () => void };

  getSnapshotBeforeUpdate(previous: Props) {
    const { sidebar, revision, resyncing, blocked, scope } = this.props;
    if (blocked || previous.blocked || scope !== previous.scope ||
        (revision === previous.revision && resyncing === previous.resyncing)) return null;
    const list = sidebar.current?.querySelector<HTMLElement>('.session-list');
    if (!list) return null;
    if (previous.resyncing && !resyncing && this.disabled?.place.list === list &&
        document.activeElement === document.body) return this.disabled.place;
    return readSidebarPlace(list);
  }

  componentDidUpdate(previous: Props, _state: object, place: SidebarPlace | null) {
    const { resyncing, blocked, scope } = this.props;
    if (!resyncing || blocked || previous.scope !== scope) this.disabled?.cancel();
    if (!place) return;
    restoreSidebarPlace(place, !resyncing);
    if (!previous.resyncing && resyncing && place.control) {
      // Both browser engines can defer the focusout until after this commit.
      const focus = document.activeElement;
      if (focus === document.body || (focus instanceof HTMLButtonElement && focus.disabled &&
          focus === place.points[0].node.querySelector(place.control))) this.remember(place);
    }
  }

  // A refresh temporarily disables the buttons. Browsers drop focus to the
  // document body. Only resume it if the user hasn't moved on in the interim.
  private remember(place: SidebarPlace) {
    this.disabled?.cancel();
    const controller = new AbortController();
    const cancel = () => {
      controller.abort();
      this.disabled = undefined;
    };
    this.disabled = { place, cancel };
    const options = { capture: true, signal: controller.signal };
    for (const name of ['pointerdown', 'wheel', 'touchstart', 'keydown', 'focusin', 'visibilitychange']) {
      document.addEventListener(name, cancel, options);
    }
    const top = place.list.scrollTop;
    place.list.addEventListener('scroll', () => {
      if (Math.abs(place.list.scrollTop - top) >= 1) cancel();
    }, options);
    window.addEventListener('blur', cancel, { signal: controller.signal });
  }

  componentWillUnmount() {
    this.disabled?.cancel();
  }

  render() {
    return this.props.children;
  }
}
