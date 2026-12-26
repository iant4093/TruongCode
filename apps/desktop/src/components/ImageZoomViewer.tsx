// T113 — zoomable/pannable image stage for the FileViewer image preview, plus
// the fullscreen overlay. The pure zoom/pan math lives in `lib/imageViewer.ts`;
// the zoom/pan state lives in FileViewer so Preview↔Source keeps it and file
// switches / refreshes can reset it.
//
// Layout: the image is absolutely centred in a fixed-size stage and moved with
// `translate(-50%, -50%) translate(pan) scale(scale)` — panning is a pixel
// translation clamped to half the overflow, never native scrolling, so the
// panel/dock never overflows. Pointer drag pans only while the image exceeds
// the stage; the image is `draggable={false}` and `pointer-events: none` so a
// drag can never start an image drag or text selection. A native non-passive
// wheel listener consumes Ctrl/⌘ + wheel (zooming around the pointer) and
// plain wheel only while the image can pan. Keyboard shortcuts are handled on
// the viewer scope only, so they never fire when focus is elsewhere.
//
// The fullscreen overlay is rendered through a portal (like T75's
// ImageLightbox) so it can cover the whole window; Esc / backdrop / close
// button close it (FileViewer's capture handler owns Esc/Tab while it is up),
// focus moves to the close button on open and returns to the expand button on
// close.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type {
  KeyboardEvent as ReactKeyboardEvent,
  MouseEvent as ReactMouseEvent,
  PointerEvent as ReactPointerEvent,
  ReactNode,
  RefObject,
  SyntheticEvent,
} from 'react';
import { createPortal } from 'react-dom';
import { Check, Copy, Download, Maximize2, X, ZoomIn, ZoomOut } from 'lucide-react';
import { copyableRaster, copyImagePng, displayedRaster, type ImageCopyResult } from '../lib/imageClipboard';
import type { SaveImageResult, SaveOriginal } from '../lib/chatImage';
import type { LoadedPicture } from '../lib/markdownImage';
import {
  actualImageZoom,
  accumulateImageWheelZoom,
  canZoomIn,
  canZoomOut,
  clampImagePan,
  formatImageZoomPercent,
  imagePanBounds,
  imageViewerKeyAction,
  imageWheelIntent,
  imageZoomPercent,
  imageZoomScale,
  initialImageZoom,
  panImageByArrow,
  scaledImageSize,
  stepZoomPercent,
  zoomImageToPercent,
  type ImagePan,
  type ImagePanDirection,
  type ImageSize,
  type ImageZoomDirection,
  type ImageZoomState,
} from '../lib/imageViewer';

const actionLabels = {
  copying: 'Copying PNG…',
  copied: 'Image copied as PNG',
  unavailable: 'PNG copy is unavailable here. Copy the image from another app.',
  blocked: 'Clipboard access blocked. Allow access and try again.',
  large: 'Too large to copy. Use an image up to 16 megapixels and 8192 px per side.',
  failed: 'Couldn’t copy the image. Try again or copy from another app.',
  stale: 'Image copy interrupted. Try again.',
  saving: 'Saving image…',
  saved: 'Image saved',
  saveBusy: 'Finish saving the other image and try again.',
  saveFailed: 'Couldn’t save this image. Reopen the chat and try again.',
  invalidImage: 'This image is too large, incomplete or unsupported.',
  chooseNew: 'Choose a new file with the suggested extension. Existing files are never replaced.',
};

export function ImageZoomViewer({
  src,
  alt,
  name,
  meta,
  natural,
  zoom,
  onZoomChange,
  onNaturalSize,
  fullscreen,
  onFullscreenChange,
  galleryHeader,
  saveOriginal,
  picture,
}: {
  src: string;
  alt: string;
  name: string;
  natural: ImageSize | null;
  zoom: ImageZoomState;
  onZoomChange: (next: ImageZoomState) => void;
  onNaturalSize: (size: ImageSize) => void;
} & (
  | { meta: string; fullscreen: boolean; onFullscreenChange: (open: boolean) => void; galleryHeader?: never;
      saveOriginal?: never; picture?: never }
  // A chat gallery already owns the modal, focus and previous/next controls.
  | { galleryHeader: ReactNode; saveOriginal?: SaveOriginal | null; picture?: LoadedPicture;
      meta?: never; fullscreen?: never; onFullscreenChange?: never }
)) {
  const inlineStageRef = useRef<HTMLDivElement>(null);
  const fullscreenStageRef = useRef<HTMLDivElement>(null);
  const imageRef = useRef<HTMLImageElement>(null);
  const expandRef = useRef<HTMLButtonElement>(null);
  const fullscreenCloseRef = useRef<HTMLButtonElement>(null);
  const wheelAccumulatorRef = useRef<{ value: number }>({ value: 0 });
  const wasFullscreenRef = useRef(false);
  const dragRef = useRef<{
    pointerId: number;
    startX: number;
    startY: number;
    origin: ImagePan;
  } | null>(null);
  const [inlineSize, setInlineSize] = useState<ImageSize>({ width: 0, height: 0 });
  const [fullscreenSize, setFullscreenSize] = useState<ImageSize>({ width: 0, height: 0 });
  const [dragging, setDragging] = useState(false);
  const [failed, setFailed] = useState(false);
  const raster = useMemo(() => copyableRaster(src, picture), [src, picture]);
  const [notice, setNotice] = useState<ImageCopyResult | SaveImageResult | 'copying' | 'saving' | null>(null);
  const pending = useRef<symbol | null>(null);
  const busy = notice === 'copying' || notice === 'saving';
  useLayoutEffect(() => {
    setNotice(null);
    return () => { pending.current = null; };
  }, [src, name, picture, fullscreen, natural?.width, natural?.height]);
  useEffect(() => {
    if (!notice || busy) return;
    const timer = window.setTimeout(() => setNotice(null), notice === 'copied' || notice === 'saved' ? 2200 : 6000);
    return () => window.clearTimeout(timer);
  }, [notice, busy]);

  const stageSize = fullscreen ? fullscreenSize : inlineSize;
  const scale = imageZoomScale(zoom, natural, stageSize);
  const displayPercent = imageZoomPercent(zoom, natural, stageSize);
  const scaled = scaledImageSize(natural, scale);
  const bounds = imagePanBounds(scaled, stageSize);
  const canPan = bounds.maxX > 0 || bounds.maxY > 0;
  const effectivePan = clampImagePan(zoom.pan, scaled, stageSize);

  // Latest values for the native wheel listener / stable callbacks. Refs are
  // updated during render, so an event always reads the current zoom state.
  const ctxRef = useRef({
    zoom,
    natural,
    stageSize,
    scale,
    displayPercent,
    scaled,
    canPan,
    effectivePan,
  });
  ctxRef.current = {
    zoom,
    natural,
    stageSize,
    scale,
    displayPercent,
    scaled,
    canPan,
    effectivePan,
  };
  const onZoomChangeRef = useRef(onZoomChange);
  onZoomChangeRef.current = onZoomChange;
  const onNaturalSizeRef = useRef(onNaturalSize);
  onNaturalSizeRef.current = onNaturalSize;

  const applyZoom = useCallback((next: ImageZoomState) => {
    // A button/shortcut/drag action starts a fresh gesture: drop any partial
    // trackpad-pinch accumulation so the next small wheel delta cannot combine
    // with an earlier unconsumed pinch.
    wheelAccumulatorRef.current.value = 0;
    onZoomChangeRef.current(next);
  }, []);

  const zoomByStep = useCallback(
    (direction: ImageZoomDirection) => {
      const ctx = ctxRef.current;
      const target = stepZoomPercent(ctx.displayPercent, direction);
      if (target === ctx.displayPercent) return;
      applyZoom(zoomImageToPercent(ctx.zoom, target, ctx.natural, ctx.stageSize, null));
    },
    [applyZoom],
  );

  const applyFit = useCallback(() => {
    applyZoom(initialImageZoom());
  }, [applyZoom]);

  const applyActual = useCallback(() => {
    applyZoom(actualImageZoom());
  }, [applyZoom]);

  // --- Stage measurement ---------------------------------------------------
  // The fit scale depends on the real stage box. ResizeObserver keeps Fit
  // correct across window/viewer resizes and fullscreen; the window listener
  // is the fallback (and what jsdom tests drive, since ResizeObserver is not
  // available there). useLayoutEffect avoids a frame at the stale fit scale.
  useLayoutEffect(() => {
    const stage = fullscreen ? fullscreenStageRef.current : inlineStageRef.current;
    if (!stage) return undefined;
    const setSize = fullscreen ? setFullscreenSize : setInlineSize;
    const measure = () => {
      // Prefer the layout box (`clientWidth/Height`) over the transform-inclusive
      // bounding rect: the FileViewer panel animates in with a transform, and
      // `getBoundingClientRect` would capture a scaled-down stage that the
      // ResizeObserver never reports again (transforms do not trigger it).
      // jsdom has no layout (clientWidth = 0), so fall back to the rect there.
      const rect = stage.getBoundingClientRect();
      const width = Math.round((stage.clientWidth || rect.width || 0) * 100) / 100;
      const height = Math.round((stage.clientHeight || rect.height || 0) * 100) / 100;
      setSize((current) =>
        current.width === width && current.height === height ? current : { width, height },
      );
    };
    measure();
    window.addEventListener('resize', measure);
    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      observer = new ResizeObserver(() => measure());
      observer.observe(stage);
    }
    return () => {
      window.removeEventListener('resize', measure);
      observer?.disconnect();
    };
  }, [fullscreen]);

  // --- Focus: move into the fullscreen dialog on open, back to expand on close
  useEffect(() => {
    const restore = wasFullscreenRef.current;
    wasFullscreenRef.current = !!fullscreen;
    if (document.hidden || !document.hasFocus()) return;
    if (fullscreen) return fullscreenCloseRef.current?.focus({ preventScroll: true });
    const button = expandRef.current;
    if (!restore || !button?.isConnected || document.activeElement !== document.body ||
        button.closest('[inert], [hidden], [aria-hidden="true"]')) return;
    button.focus({ preventScroll: true });
  }, [fullscreen]);

  // A cached data URL can finish decoding before React's `onLoad` listener is
  // attached, and a same-payload Refresh can reset FileViewer's `dimensions`
  // without remounting the <img> (so no new load event fires). In both cases
  // Fit would stay stuck at 100%: re-check `complete` and report the real size
  // whenever the image or the parent's natural size changes.
  useLayoutEffect(() => {
    const image = imageRef.current;
    if (image === null || !image.complete || image.naturalWidth <= 0 || image.naturalHeight <= 0) {
      return;
    }
    const width = image.naturalWidth;
    const height = image.naturalHeight;
    if (natural !== null && natural.width === width && natural.height === height) return;
    onNaturalSizeRef.current({ width, height });
  }, [src, fullscreen, natural]);

  // --- Wheel: native non-passive listener so preventDefault really works ----
  const wheelHandlerRef = useRef<(event: WheelEvent) => void>(() => undefined);
  wheelHandlerRef.current = (event: WheelEvent) => {
    const ctx = ctxRef.current;
    const intent = imageWheelIntent(
      {
        deltaX: event.deltaX,
        deltaY: event.deltaY,
        ctrlKey: event.ctrlKey,
        metaKey: event.metaKey,
        altKey: event.altKey,
        shiftKey: event.shiftKey,
      },
      ctx.canPan,
    );
    if (intent.kind === 'zoom') {
      // Always consume Ctrl/⌘ + wheel, even while the accumulator is filling,
      // so the WebView never applies its own page zoom.
      event.preventDefault();
      const direction = accumulateImageWheelZoom(wheelAccumulatorRef.current, event.deltaY);
      if (direction === 0) return;
      const target = stepZoomPercent(ctx.displayPercent, direction);
      if (target === ctx.displayPercent) return;
      const stage = event.currentTarget as HTMLElement | null;
      const rect = stage?.getBoundingClientRect();
      const cursor =
        rect !== undefined && rect !== null
          ? {
              x: event.clientX - rect.left - rect.width / 2,
              y: event.clientY - rect.top - rect.height / 2,
            }
          : { x: 0, y: 0 };
      applyZoom(zoomImageToPercent(ctx.zoom, target, ctx.natural, ctx.stageSize, cursor));
      return;
    }
    if (intent.kind === 'pan') {
      event.preventDefault();
      const nextPan = clampImagePan(
        {
          x: ctx.effectivePan.x - intent.dx,
          y: ctx.effectivePan.y - intent.dy,
        },
        ctx.scaled,
        ctx.stageSize,
      );
      if (nextPan.x === ctx.effectivePan.x && nextPan.y === ctx.effectivePan.y) return;
      applyZoom({ ...ctx.zoom, pan: nextPan });
    }
  };
  useEffect(() => {
    const stage = fullscreen ? fullscreenStageRef.current : inlineStageRef.current;
    if (!stage) return undefined;
    const onWheel = (event: WheelEvent) => wheelHandlerRef.current(event);
    stage.addEventListener('wheel', onWheel, { passive: false });
    return () => stage.removeEventListener('wheel', onWheel);
  }, [fullscreen]);

  // --- Keyboard (scope-local; Ctrl/⌘/Alt chords pass through) ---------------
  function handleKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
        (event.shiftKey && event.key.startsWith('Arrow'))) return;
    const action = imageViewerKeyAction({
      key: event.key,
      ctrlKey: event.ctrlKey,
      metaKey: event.metaKey,
      altKey: event.altKey,
    });
    if (action === null) return;
    const ctx = ctxRef.current;
    if (action.startsWith('pan-')) {
      if (!ctx.canPan) return;
      event.preventDefault();
      event.stopPropagation();
      const direction = action.slice(4) as ImagePanDirection;
      const nextPan = panImageByArrow(ctx.zoom.pan, direction, ctx.scaled, ctx.stageSize);
      if (nextPan.x === ctx.effectivePan.x && nextPan.y === ctx.effectivePan.y) return;
      applyZoom({ ...ctx.zoom, pan: nextPan });
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    switch (action) {
      case 'zoom-in':
        zoomByStep(1);
        break;
      case 'zoom-out':
        zoomByStep(-1);
        break;
      case 'fit':
        applyFit();
        break;
      case 'actual':
        applyActual();
        break;
      default:
        break;
    }
  }

  // --- Pointer drag pan -----------------------------------------------------
  function endDrag(pointerId: number) {
    if (dragRef.current === null || dragRef.current.pointerId !== pointerId) return;
    dragRef.current = null;
    setDragging(false);
  }

  function handlePointerDown(event: ReactPointerEvent<HTMLDivElement>) {
    if (event.button !== 0) return;
    const stage = event.currentTarget;
    // Focus the stage so the +/−/0/1/arrow shortcuts work right after a click.
    // jsdom / older WebViews may not accept options; the no-arg form is fine.
    try {
      stage.focus({ preventScroll: true });
    } catch {
      stage.focus();
    }
    const ctx = ctxRef.current;
    if (!ctx.canPan) return;
    dragRef.current = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      origin: ctx.effectivePan,
    };
    try {
      stage.setPointerCapture?.(event.pointerId);
    } catch {
      // Pointer capture is a progressive enhancement; drag still works via
      // the pointermove events inside the stage.
    }
    setDragging(true);
    event.preventDefault();
  }

  function handlePointerMove(event: ReactPointerEvent<HTMLDivElement>) {
    const drag = dragRef.current;
    if (drag === null || drag.pointerId !== event.pointerId) return;
    event.preventDefault();
    const ctx = ctxRef.current;
    const nextPan = clampImagePan(
      {
        x: drag.origin.x + (event.clientX - drag.startX),
        y: drag.origin.y + (event.clientY - drag.startY),
      },
      ctx.scaled,
      ctx.stageSize,
    );
    if (nextPan.x === ctx.effectivePan.x && nextPan.y === ctx.effectivePan.y) return;
    applyZoom({ ...ctx.zoom, pan: nextPan });
  }

  function handlePointerUp(event: ReactPointerEvent<HTMLDivElement>) {
    const drag = dragRef.current;
    if (drag === null || drag.pointerId !== event.pointerId) return;
    try {
      if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
        event.currentTarget.releasePointerCapture?.(event.pointerId);
      }
    } catch {
      // Ignore capture-release failures; the drag state is cleared regardless.
    }
    endDrag(event.pointerId);
  }

  function handlePointerCancel(event: ReactPointerEvent<HTMLDivElement>) {
    endDrag(event.pointerId);
  }

  function handleLostPointerCapture(event: ReactPointerEvent<HTMLDivElement>) {
    endDrag(event.pointerId);
  }

  function handleDoubleClick(event: ReactMouseEvent<HTMLDivElement>) {
    event.preventDefault();
    if (zoom.mode === 'fit') applyActual();
    else applyFit();
  }

  function handleImageLoad(event: SyntheticEvent<HTMLImageElement>) {
    const image = event.currentTarget;
    if (image.naturalWidth > 0 && image.naturalHeight > 0) {
      onNaturalSizeRef.current({ width: image.naturalWidth, height: image.naturalHeight });
    }
  }

  async function exportImage(event: ReactMouseEvent<HTMLButtonElement>, save?: SaveOriginal) {
    const image = imageRef.current;
    const button = event.currentTarget;
    if (!raster || !image || !natural || pending.current || event.defaultPrevented || !event.isTrusted ||
        event.button || event.detail > 1 || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
    const token = Symbol();
    pending.current = token;
    setNotice(save ? 'saving' : 'copying');
    const current = () => {
      const stage = (fullscreen ? fullscreenStageRef : inlineStageRef).current;
      if (pending.current !== token || !button.isConnected || !stage || imageRef.current !== image ||
          natural.width !== image.naturalWidth || natural.height !== image.naturalHeight) return false;
      // A dialog may have covered a still-mounted preview during encoding.
      const { left, top, width, height } = stage.getBoundingClientRect();
      return width > 0 && height > 0 &&
        stage.contains(document.elementFromPoint(left + width / 2, top + height / 2));
    };
    const result = await (save ? save(() => current() && displayedRaster(image, src))
      : copyImagePng(image, src, current, picture));
    if (pending.current !== token) return;
    pending.current = null;
    setNotice(result);
  }

  function guardExportKey(event: ReactKeyboardEvent<HTMLButtonElement>) {
    if ((event.key === 'Enter' || event.key === ' ') && (event.repeat || event.nativeEvent.isComposing ||
        event.keyCode === 229 || event.altKey || event.shiftKey || event.metaKey || event.ctrlKey)) {
      event.preventDefault();
    }
  }

  // --- Shared UI ------------------------------------------------------------
  function renderToolbar() {
    const percentLabel = formatImageZoomPercent(displayPercent);
    const zoomOutDisabled = !canZoomOut(displayPercent);
    const zoomInDisabled = !canZoomIn(displayPercent);
    return (
      <div
        className="image-viewer-toolbar"
        role="toolbar"
        aria-label="Image zoom controls"
        data-image-toolbar
        onMouseDown={event => {
          if (event.button || !(event.target as Element).closest('button:enabled')) return;
          // WebKit drops keyboard focus on a mouse-activated button, and a
          // zoom limit can disable that button. Keep shortcuts in the stage.
          event.preventDefault();
          (fullscreen ? fullscreenStageRef : inlineStageRef).current?.focus({ preventScroll: true });
        }}
      >
        <button
          type="button"
          className="icon-button image-viewer-tool"
          onClick={() => zoomByStep(-1)}
          disabled={zoomOutDisabled}
          aria-label="Zoom out"
          title="Zoom out (−)"
          data-image-zoom-out
        >
          <ZoomOut size={15} aria-hidden="true" />
        </button>
        <span
          className="image-viewer-percent mono"
          data-image-zoom-percent
          aria-live="polite"
          aria-label={`Zoom ${percentLabel}`}
        >
          {percentLabel}
        </span>
        <button
          type="button"
          className="icon-button image-viewer-tool"
          onClick={() => zoomByStep(1)}
          disabled={zoomInDisabled}
          aria-label="Zoom in"
          title="Zoom in (+)"
          data-image-zoom-in
        >
          <ZoomIn size={15} aria-hidden="true" />
        </button>
        <span className="image-viewer-divider" aria-hidden="true" />
        <button
          type="button"
          className="button button-quiet image-viewer-option"
          aria-pressed={zoom.mode === 'fit'}
          onClick={applyFit}
          title="Fit image to the stage (0)"
          data-image-fit
        >
          Fit
        </button>
        <button
          type="button"
          className="button button-quiet image-viewer-option"
          aria-pressed={zoom.mode === 'custom' && zoom.percent === 100}
          onClick={applyActual}
          title="Actual size — 100% (1)"
          data-image-actual
        >
          1:1
        </button>
        {raster && <button
          type="button"
          className="icon-button image-viewer-tool"
          data-image-copy
          disabled={!natural}
          aria-disabled={busy || undefined}
          aria-busy={notice === 'copying' || undefined}
          aria-label="Copy image as PNG"
          title="Copy image as PNG (one frame for animations)"
          onKeyDown={guardExportKey}
          onClick={event => exportImage(event)}
        >
          {notice === 'copied' ? <Check size={15} aria-hidden="true" /> : <Copy size={15} aria-hidden="true" />}
        </button>}
        {raster && !picture && saveOriginal && <button
          type="button"
          className="icon-button image-viewer-tool"
          data-image-save
          disabled={!natural}
          aria-disabled={busy || undefined}
          aria-busy={notice === 'saving' || undefined}
          aria-label="Save image as…"
          title="Save image as… (original chat file, including metadata)"
          onKeyDown={guardExportKey}
          onClick={event => exportImage(event, saveOriginal)}
        >
          <Download size={15} aria-hidden="true" />
        </button>}
      </div>
    );
  }

  function renderStage(ref: RefObject<HTMLDivElement | null>) {
    const percentLabel = formatImageZoomPercent(displayPercent);
    return (
      <div
        ref={ref}
        className={`image-viewer-stage${canPan ? ' is-pannable' : ''}${
          dragging ? ' is-dragging' : ''
        }`}
        data-image-stage
        data-image-pan={`${effectivePan.x},${effectivePan.y}`}
        data-image-pannable={canPan ? 'true' : 'false'}
        data-image-dragging={dragging ? 'true' : 'false'}
        tabIndex={0}
        role="region"
        aria-label={`Image preview of ${name} at ${percentLabel}${
          zoom.mode === 'fit' ? ' (fit)' : ''
        }. Drag or use arrow keys to pan when zoomed; + and − zoom, 0 fits, 1 shows actual size.`}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerCancel}
        onLostPointerCapture={handleLostPointerCapture}
        onDoubleClick={handleDoubleClick}
      >
        <img
          ref={imageRef}
          className="image-viewer-image"
          src={src}
          alt={alt}
          draggable={false}
          data-image-preview
          style={{
            // Never paint the unscaled original while a new gallery item
            // is still decoding or its first fitted size is being measured.
            visibility: galleryHeader && (!natural || !stageSize.width || !stageSize.height) ? 'hidden' : undefined,
            transform: `translate(-50%, -50%) translate(${effectivePan.x}px, ${effectivePan.y}px) scale(${scale})`,
          }}
          onLoad={handleImageLoad}
          onError={galleryHeader ? () => setFailed(true) : undefined}
        />
        {notice && <span data-image-copy-status className="image-viewer-copy-status" role="status">
          {actionLabels[notice]}
        </span>}
      </div>
    );
  }

  if (fullscreen) {
    return createPortal(
      <div
        className="image-fullscreen-backdrop"
        data-image-fullscreen-backdrop
        onClick={(event) => {
          if (event.target === event.currentTarget) onFullscreenChange(false);
        }}
      >
        <div
          className="image-fullscreen"
          role="dialog"
          aria-modal="true"
          aria-label={`Image fullscreen: ${alt}`}
          data-image-fullscreen
          data-image-zoom={displayPercent}
          data-image-zoom-mode={zoom.mode}
          onKeyDown={handleKeyDown}
        >
          <div className="image-fullscreen-head">
            <span className="image-fullscreen-name" title={name}>
              {name}
            </span>
            {renderToolbar()}
            <button
              ref={fullscreenCloseRef}
              type="button"
              className="icon-button image-viewer-tool image-fullscreen-close"
              onClick={() => onFullscreenChange(false)}
              aria-label="Close fullscreen image"
              title="Close fullscreen (Esc)"
              data-image-fullscreen-close
            >
              <X size={17} aria-hidden="true" />
            </button>
          </div>
          {renderStage(fullscreenStageRef)}
          <div className="image-fullscreen-caption mono">{meta}</div>
        </div>
      </div>,
      document.body,
    );
  }

  return (
    <div
      className="image-viewer"
      data-image-viewer
      data-image-zoom={displayPercent}
      data-image-zoom-mode={zoom.mode}
      onKeyDown={handleKeyDown}
    >
      {galleryHeader}
      {galleryHeader && (failed
        ? <span className="image-lightbox-failed" role="status">Image preview unavailable.</span>
        : renderStage(inlineStageRef))}
      {!failed && <div className="image-viewer-bar">
        {renderToolbar()}
        {onFullscreenChange && <>
          <span className="image-viewer-hint">Drag to pan · Ctrl/⌘ + scroll to zoom</span>
          <button
            ref={expandRef}
            type="button"
            className="icon-button image-viewer-tool image-viewer-expand"
            onClick={() => onFullscreenChange(true)}
            aria-label="Open image fullscreen"
            title="Fullscreen"
            data-image-fullscreen-toggle
          >
            <Maximize2 size={15} aria-hidden="true" />
          </button>
        </>}
      </div>}
      {!galleryHeader && renderStage(inlineStageRef)}
    </div>
  );
}
