<script lang="ts">
  // Renders one assistant Markdown block. `lib/markdown.ts` sanitizes the HTML
  // (raw HTML escaped + DOMPurify allowlist); code blocks are highlighted with
  // the lazy Shiki highlighter once it is ready and stay escaped plaintext
  // before that. A delegated listener powers the per-block copy buttons.
  import { onMount } from 'svelte';
  import { ensureHighlighter, highlightCode, isHighlighterReady } from '../lib/highlight';
  import { renderMarkdown } from '../lib/markdown';

  let { text }: { text: string } = $props();

  let ready = $state(isHighlighterReady());

  onMount(() => {
    if (ready) {
      return;
    }
    let cancelled = false;
    void ensureHighlighter().then((ok) => {
      if (!cancelled && ok) {
        ready = true;
      }
    });
    return () => {
      cancelled = true;
    };
  });

  const html = $derived(renderMarkdown(text, ready ? { highlight: highlightCode } : {}));

  async function copyText(value: string): Promise<boolean> {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(value);
        return true;
      }
    } catch {
      // Clipboard permission denied — fall through to the selection fallback.
    }
    try {
      const area = document.createElement('textarea');
      area.value = value;
      area.setAttribute('readonly', '');
      area.style.position = 'fixed';
      area.style.top = '-1000px';
      area.style.opacity = '0';
      document.body.appendChild(area);
      area.select();
      const ok = document.execCommand('copy');
      area.remove();
      return ok;
    } catch {
      return false;
    }
  }

  // Svelte action: delegate clicks on the injected copy buttons without
  // putting a non-interactive click handler on the container element.
  function codeCopy(node: HTMLElement) {
    const timers = new Set<ReturnType<typeof setTimeout>>();
    async function onClick(event: MouseEvent) {
      const target = event.target instanceof Element ? event.target : null;
      const button = target?.closest<HTMLButtonElement>('[data-code-copy]');
      if (!button || !node.contains(button)) {
        return;
      }
      const block = button.closest('.md-code');
      const code = block?.querySelector('code')?.textContent ?? '';
      const ok = await copyText(code);
      if (button.isConnected) {
        button.textContent = ok ? 'Copied' : 'Copy failed';
        button.dataset.copied = ok ? 'true' : 'false';
      }
      const timer = setTimeout(() => {
        if (button.isConnected) {
          button.textContent = 'Copy';
          delete button.dataset.copied;
        }
        timers.delete(timer);
      }, 1600);
      timers.add(timer);
    }
    node.addEventListener('click', onClick);
    return {
      destroy() {
        node.removeEventListener('click', onClick);
        for (const timer of timers) {
          clearTimeout(timer);
        }
      },
    };
  }
</script>

<div class="md-body" use:codeCopy>{@html html}</div>
