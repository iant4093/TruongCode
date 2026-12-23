// Fixed, read-only first-run check. Only a boolean can leave the page.
(() => {
  if (window.top !== window || document.readyState !== 'complete') return false;
  const local = (location.protocol === 'tauri:' && location.host === 'localhost') ||
    ((location.protocol === 'http:' || location.protocol === 'https:') && location.host === 'tauri.localhost');
  if (!local) return false;
  const setup = document.querySelector('#root .onboarding-provider-view');
  const usable = (el) => {
    if (!el || el.disabled || el.closest('[inert], [hidden], [aria-hidden="true"]')) return false;
    const rect = el.getBoundingClientRect();
    const x = rect.left + rect.width / 2;
    const y = rect.top + rect.height / 2;
    if (rect.width < 8 || rect.height < 8 || x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) return false;
    for (let node = el; node; node = node.parentElement) {
      const style = getComputedStyle(node);
      if (style.visibility !== 'visible' || style.display === 'none' || Number(style.opacity) === 0) return false;
    }
    const hit = document.elementFromPoint(x, y);
    return hit !== null && el.contains(hit);
  };
  return !!setup && usable(setup.querySelector('input#onboarding-provider-search')) &&
    Array.from(setup.querySelectorAll('button.provider-row[data-provider]')).some(usable);
})()
