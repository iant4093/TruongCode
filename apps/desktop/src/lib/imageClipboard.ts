import { OPTIMIZED_MAX_BYTES, sniffBase64ImageMime } from './imageOptimize';
import { liveReplyPicture, type LoadedPicture } from './markdownImage';

const PNG = 'image/png';
const MAX_EDGE = 8192;
const MAX_PIXELS = 16 * 1024 * 1024;

export function rasterByteLength(data: string) {
  const padding = data.endsWith('==') ? 2 : data.endsWith('=') ? 1 : 0;
  return data.length * 3 / 4 - padding;
}

export function copyableRaster(src: string, picture?: LoadedPicture): boolean {
  if (picture) return liveReplyPicture(picture, src);
  const header = /^data:(image\/(?:jpeg|png|gif|webp));base64,/.exec(src);
  if (!header || src.length > header[0].length + Math.ceil(OPTIMIZED_MAX_BYTES / 3) * 4) return false;
  const data = src.slice(header[0].length);
  return data.length % 4 === 0 && rasterByteLength(data) <= OPTIMIZED_MAX_BYTES &&
    sniffBase64ImageMime(data) === header[1] && /^[A-Za-z0-9+/]+={0,2}$/.test(data);
}

export type ImageCopyResult = 'copied' | 'unavailable' | 'blocked' | 'large' | 'failed' | 'stale';

export function displayedRaster(image: HTMLImageElement, src: string) {
  return !document.hidden && document.hasFocus() && image.isConnected && image.ownerDocument === document &&
    !image.hasAttribute('srcset') && image.getAttribute('src') === src && image.currentSrc === src &&
    image.complete && image.naturalWidth > 0 && image.naturalHeight > 0 &&
    !image.closest('[hidden], [inert], [aria-hidden="true"]') &&
    image.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false;
}

/** Only sample the existing, decoded image. Never load a URL, fetch a file,
 * copy source text or include image metadata. Canvas snapshots one frame
 * of an animation and retains alpha at the image's natural resolution. */
export async function copyImagePng(
  image: HTMLImageElement,
  src: string,
  current: () => boolean,
  picture?: LoadedPicture,
): Promise<ImageCopyResult> {
  let interrupted = false;
  const interrupt = () => { interrupted = true; };
  const { naturalWidth: width, naturalHeight: height } = image;
  const active = () => !interrupted && current() && (!picture || liveReplyPicture(picture, src)) &&
    displayedRaster(image, src) &&
    image.naturalWidth === width && image.naturalHeight === height;
  if (!active() || !copyableRaster(src, picture)) return 'stale';
  if (width > MAX_EDGE || height > MAX_EDGE || width * height > MAX_PIXELS) return 'large';

  let encodingFailed = false;
  const canvas = document.createElement('canvas');
  try {
    if (!navigator.clipboard?.write || typeof ClipboardItem === 'undefined' ||
        ClipboardItem.supports?.(PNG) === false || !canvas.toBlob) return 'unavailable';
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext('2d');
    if (!context) return 'failed';
    context.drawImage(image, 0, 0, width, height);
    window.addEventListener('blur', interrupt);
    document.addEventListener('visibilitychange', interrupt);
    // WebKit requires write() in the activating event. Resolve the promised
    // payload only if this viewer still owns the image after PNG encoding.
    const blob = new Promise<Blob>((resolve, reject) => {
      canvas.toBlob(value => {
        if (!active()) return reject();
        if (!value?.size || value.type !== PNG) {
          encodingFailed = true;
          return reject();
        }
        resolve(value);
      }, PNG);
    });
    // A rejected write or unsupported ClipboardItem can leave the promised
    // payload unconsumed. Also handle a late encoder rejection in that case.
    void blob.catch(() => {});
    const item = new ClipboardItem({ [PNG]: blob });
    if (!active()) return 'stale';
    await navigator.clipboard.write([item]);
    return active() ? 'copied' : 'stale';
  } catch (error) {
    if (!active()) return 'stale';
    return !encodingFailed && error instanceof DOMException && error.name === 'NotAllowedError'
      ? 'blocked' : 'failed';
  } finally {
    interrupted = true;
    window.removeEventListener('blur', interrupt);
    document.removeEventListener('visibilitychange', interrupt);
    canvas.width = canvas.height = 0;
  }
}
