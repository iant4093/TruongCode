// T104: React wrapper around the lazy, strict-mode Mermaid renderer.
//
// States: loading → ready SVG | error (friendly message + exact raw source
// fallback + Retry) | empty. The component listens for the shared appearance
// event (resolved Dark/Light or dark preset change) and re-renders the diagram
// with the matching Mermaid theme. Every render gets a fresh unique id in
// `lib/mermaid.ts`; the sanitized SVG is the only thing passed to
// `dangerouslySetInnerHTML`. Diagram text never becomes HTML itself — the raw
// fallback and error message are ordinary React text nodes.
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { CircleAlert, Loader2, RefreshCw } from 'lucide-react';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import {
  MERMAID_MAX_TEXT_SIZE,
  applyInlineSvgStyles,
  friendlyMermaidError,
  mermaidTooLargeMessage,
  prepareMermaidSvgForInsertion,
  renderMermaidDiagram,
} from '../lib/mermaid';
import { currentResolvedScheme, currentThemePreset, type ResolvedScheme } from '../lib/themes';
import { MermaidLightbox } from './MermaidLightbox';

export interface MermaidDiagramProps {
  /** Exact Mermaid source (fence content or `.mmd`/`.mermaid` file text). */
  code: string;
  /** Accessible label for the rendered `role="img"` figure. */
  label?: string;
  /** Extra class on the error/loading/empty shell (ready figure keeps base). */
  className?: string;
  /** Inline Markdown only. Standalone previews have their own Find and zoom. */
  expandable?: boolean;
}

interface AppearanceSnapshot {
  scheme: ResolvedScheme;
  preset: string;
  /** Stable key: Light ignores the dark-only preset. */
  key: string;
}

type DiagramState =
  | { status: 'loading' }
  | { status: 'empty' }
  | { status: 'ready'; svg: string; diagramType: string; code: string; appearanceKey: string }
  | {
      status: 'error';
      message: string;
      retryable: boolean;
      code: string;
      appearanceKey: string;
    };

function readAppearance(): AppearanceSnapshot {
  const scheme = currentResolvedScheme();
  const preset = currentThemePreset();
  return { scheme, preset, key: scheme === 'light' ? 'light' : `dark:${preset}` };
}

function initialState(code: string, appearance: AppearanceSnapshot): DiagramState {
  if (code.trim().length === 0) return { status: 'empty' };
  if (code.length > MERMAID_MAX_TEXT_SIZE) {
    return {
      status: 'error',
      message: mermaidTooLargeMessage(),
      retryable: false,
      code,
      appearanceKey: appearance.key,
    };
  }
  return { status: 'loading' };
}

export function MermaidDiagram({ code, label = 'Mermaid diagram', className, expandable }: MermaidDiagramProps) {
  const [appearance, setAppearance] = useState<AppearanceSnapshot>(readAppearance);
  const [attempt, setAttempt] = useState(0);
  const [state, setState] = useState<DiagramState>(() => initialState(code, appearance));
  const canvasRef = useRef<HTMLDivElement>(null);

  // T40/T104: resolved scheme or dark preset changed → re-render with the
  // matching Mermaid theme (no reload).
  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const onChange = () =>
      setAppearance((previous) => {
        const next = readAppearance();
        // Only re-render when the effective theme changed (a preset change in
        // Light, or an unrelated preference event, keeps the same diagram).
        return next.key === previous.key ? previous : next;
      });
    window.addEventListener(APPEARANCE_CHANGE_EVENT, onChange);
    return () => window.removeEventListener(APPEARANCE_CHANGE_EVENT, onChange);
  }, []);

  useEffect(() => {
    let cancelled = false;
    if (code.trim().length === 0) {
      setState({ status: 'empty' });
      return undefined;
    }
    if (code.length > MERMAID_MAX_TEXT_SIZE) {
      setState({
        status: 'error',
        message: mermaidTooLargeMessage(),
        retryable: false,
        code,
        appearanceKey: appearance.key,
      });
      return undefined;
    }
    setState({ status: 'loading' });
    void renderMermaidDiagram({
      code,
      scheme: appearance.scheme,
      preset: appearance.preset,
    })
      .then((result) => {
        if (cancelled) return;
        setState({
          status: 'ready',
          svg: result.svg,
          diagramType: result.diagramType,
          code,
          appearanceKey: appearance.key,
        });
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        setState({
          status: 'error',
          message: friendlyMermaidError(error),
          retryable: true,
          code,
          appearanceKey: appearance.key,
        });
      });
    return () => {
      cancelled = true;
    };
  }, [code, appearance, attempt]);

  // T104 CSP fix: Tauri adds a nonce to `style-src` (which makes WebKit ignore
  // 'unsafe-inline'), so Mermaid's inline `style` attributes are blocked until
  // we move them into CSSOM. Runs after every DOM update, before paint.
  useLayoutEffect(() => {
    applyInlineSvgStyles(canvasRef.current);
  });

  const extraClass = className ? ` ${className}` : '';

  if (state.status === 'empty') {
    return (
      <div
        className={`mermaid-diagram mermaid-diagram-empty${extraClass}`}
        data-mermaid-state="empty"
        data-mermaid-empty="true"
        role="status"
      >
        <p>This Mermaid block is empty.</p>
      </div>
    );
  }

  const currentError =
    state.status === 'error' && state.code === code && state.appearanceKey === appearance.key;

  if (state.status === 'error' && currentError) {
    return (
      <div
        className={`mermaid-diagram mermaid-diagram-error${extraClass}`}
        data-mermaid-state="error"
        data-mermaid-error="true"
        role="alert"
      >
        <div className="mermaid-error-head">
          <CircleAlert size={15} aria-hidden="true" />
          <p className="mermaid-error-title">Could not render this Mermaid diagram</p>
        </div>
        <p className="mermaid-error-message" data-mermaid-error-message>
          {state.message}
        </p>
        {state.retryable && (
          <button
            type="button"
            className="button button-quiet mermaid-retry"
            onClick={() => setAttempt((value) => value + 1)}
            data-mermaid-retry
          >
            <RefreshCw size={12} aria-hidden="true" /> Retry
          </button>
        )}
        <div className="mermaid-fallback-wrap">
          <div className="mermaid-fallback-head">Mermaid source</div>
          <pre className="mermaid-fallback" data-mermaid-source tabIndex={0}>
            <code>{code}</code>
          </pre>
        </div>
      </div>
    );
  }

  const currentReady =
    state.status === 'ready' && state.code === code && state.appearanceKey === appearance.key;

  if (state.status === 'ready' && currentReady) {
    const drawing = (
      <figure
        className={`mermaid-diagram${extraClass}`}
        data-mermaid-state="ready"
        data-mermaid-type={state.diagramType || undefined}
        data-mermaid-scheme={appearance.scheme}
        data-mermaid-preset={appearance.preset}
        role="img"
        aria-label={label}
      >
        <div
          ref={canvasRef}
          className="mermaid-diagram-canvas"
          data-mermaid-svg
          dangerouslySetInnerHTML={{ __html: prepareMermaidSvgForInsertion(state.svg) }}
        />
      </figure>
    );
    if (!expandable) return drawing;
    return (
      <>
        {drawing}
        <MermaidLightbox canvas={canvasRef}>
          {/* Render lazily with fresh IDs. Never clone arbitrary DOM or
              replace the original figure beneath a selection or Find hit. */}
          <MermaidDiagram code={code} label={label} />
        </MermaidLightbox>
      </>
    );
  }

  return (
    <div
      className={`mermaid-diagram mermaid-diagram-loading${extraClass}`}
      data-mermaid-state="loading"
      role="status"
    >
      <Loader2 size={16} className="spin" aria-hidden="true" />
      <span>Rendering Mermaid diagram…</span>
    </div>
  );
}
