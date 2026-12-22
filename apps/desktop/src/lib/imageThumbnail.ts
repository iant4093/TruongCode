import { MAX_IMAGE_BYTES } from './attachments';
import { nativeBase64Decoder, staticImageSize } from './imageContainer';

interface Size { width: number; height: number }

export interface ImageSource {
  mime: string;
  data: string;
}

export function canScale(source: ImageSource) {
  return (source.mime === 'image/png' || source.mime === 'image/jpeg' || source.mime === 'image/webp') &&
    source.data.length <= Math.ceil(MAX_IMAGE_BYTES / 3) * 4 && nativeBase64Decoder() !== undefined &&
    typeof createImageBitmap === 'function';
}

/** Match object-fit: cover using the measured tile, including display scale. */
export function thumbnailTarget(tile: Size, scale: number) {
  const factor = Math.min(4, Math.max(1, scale || 1));
  return {
    width: Math.min(1536, Math.ceil(tile.width * factor)),
    height: Math.min(1536, Math.ceil(tile.height * factor)),
  };
}

export function thumbnailCrop(size: Size, target: Size) {
  if (!(target.width > 0 && target.height > 0)) return null;
  const ratio = Math.min(size.width / target.width, size.height / target.height);
  if (ratio < 1 || size.width * size.height <= 2 * target.width * target.height) return null;
  const width = Math.round(target.width * ratio);
  const height = Math.round(target.height * ratio);
  return { x: Math.floor((size.width - width) / 2), y: Math.floor((size.height - height) / 2), width, height };
}

async function render(source: ImageSource, canvas: HTMLCanvasElement, target: Size, current: () => boolean) {
  if (!current() || !canScale(source)) return false;
  const bytes = nativeBase64Decoder()?.(source.data);
  if (!bytes || bytes.length > MAX_IMAGE_BYTES) return false;
  const size = staticImageSize(bytes, source.mime);
  const crop = size && thumbnailCrop(size, target);
  if (!crop) return false;
  const bitmap = await createImageBitmap(new Blob([bytes], { type: source.mime }),
    crop.x, crop.y, crop.width, crop.height, {
      resizeWidth: target.width, resizeHeight: target.height, resizeQuality: 'high',
    });
  try {
    if (!current() || bitmap.width !== target.width || bitmap.height !== target.height) return false;
    const context = canvas.getContext('2d');
    if (!context) return false;
    canvas.width = target.width;
    canvas.height = target.height;
    context.drawImage(bitmap, 0, 0);
    return true;
  } finally {
    bitmap.close();
  }
}

// Limit simultaneous full-size decoders. A rapid scroll may supersede a
// queued request before it starts, in which case its bytes are never read.
let previous = Promise.resolve();

export function paintThumbnail(source: ImageSource, canvas: HTMLCanvasElement, target: Size, current: () => boolean) {
  const next = previous.then(() => render(source, canvas, target, current)).catch(() => false);
  previous = next.then(() => undefined);
  return next;
}
