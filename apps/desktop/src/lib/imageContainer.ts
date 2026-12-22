/** Image MIME types the host accepts (mirrors `ALLOWED_IMAGE_TYPES` in attachments). */
export type OptimizedImageMime = 'image/png' | 'image/jpeg' | 'image/webp' | 'image/gif';

type Decode = (data: string) => Uint8Array<ArrayBuffer>;

/** Native conversion avoids a long intermediate binary string on large images. */
export function nativeBase64Decoder(): Decode | undefined {
  const decode = (Uint8Array as unknown as { fromBase64?: Decode }).fromBase64;
  return typeof decode === 'function' ? decode : undefined;
}

const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const GIF_SIGNATURES = ['GIF87a', 'GIF89a'];

/**
 * Match the magic signatures accepted by the native attachment reader.
 * This identifies the format only. It does not guarantee a decodable image.
 */
export function sniffImageBytes(bytes: Uint8Array): OptimizedImageMime | null {
  if (bytes.length >= 8 && PNG_SIGNATURE.every((byte, index) => bytes[index] === byte)) {
    return 'image/png';
  }
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return 'image/jpeg';
  }
  if (bytes.length >= 6) {
    const head = String.fromCharCode(...bytes.slice(0, 6));
    if (GIF_SIGNATURES.includes(head)) return 'image/gif';
  }
  if (
    bytes.length >= 12 &&
    String.fromCharCode(...bytes.slice(0, 4)) === 'RIFF' &&
    String.fromCharCode(...bytes.slice(8, 12)) === 'WEBP'
  ) {
    return 'image/webp';
  }
  return null;
}

interface Size { width: number; height: number }

/** Require a single static image. Walk only bounded headers and skip
 * compressed pixels by their declared lengths. Null preserves original
 * playback, including APNG, GIF and animated WebP. The browser handles
 * orientation-sensitive images unless the caller explicitly supports EXIF. */
export function staticImageSize(bytes: Uint8Array, mime: string, { allowExif = false } = {}): Size | null {
  if (sniffImageBytes(bytes) !== mime) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (mime === 'image/webp') return webpSize(bytes, view, allowExif);
  if (mime === 'image/png') {
    let offset = 8;
    let size: Size | undefined;
    let pixels = false;
    for (let i = 0; i < 2048 && offset + 12 <= bytes.length; i++) {
      const n = view.getUint32(offset);
      if (offset + 12 + n > bytes.length) return null;
      const type = String.fromCharCode(...bytes.subarray(offset + 4, offset + 8));
      if (type === 'acTL' || type === 'fcTL' || type === 'fdAT' || (type === 'eXIf' && !allowExif)) return null;
      if (type === 'IHDR') {
        if (i !== 0 || n !== 13) return null;
        size = { width: view.getUint32(offset + 8), height: view.getUint32(offset + 12) };
        if (!size.width || !size.height) return null;
      }
      if (type === 'IDAT' && n > 0) pixels = true;
      offset += 12 + n;
      if (type === 'IEND') return n === 0 && offset === bytes.length && pixels && size ? size : null;
    }
  } else if (mime === 'image/jpeg') {
    let offset = 2;
    let size: Size | null = null;
    for (let i = 0; i < 256 && offset + 4 <= bytes.length; i++) {
      if (bytes[offset] !== 0xff) return null;
      const marker = bytes[offset + 1];
      const n = view.getUint16(offset + 2);
      if (n < 2 || offset + 2 + n > bytes.length || (marker === 0xe1 && !allowExif)) return null;
      if (marker === 0xda) return size;
      if (marker === 0xc0 || marker === 0xc2) {
        if (n < 8 || size) return null;
        size = { width: view.getUint16(offset + 7), height: view.getUint16(offset + 5) };
        if (!size.width || !size.height) return null;
      }
      offset += 2 + n;
    }
  }
  return null;
}

// A simple WebP has exactly one VP8/VP8L chunk. An extended image may
// include a profile, alpha and metadata. A second frame, ANIM/ANMF or
// unknown layout is deliberately left in the original container.
function webpSize(bytes: Uint8Array, view: DataView, allowExif: boolean): Size | null {
  if (view.getUint32(4, true) + 8 !== bytes.length) return null;
  let start = 12;
  let canvas: Size | undefined;
  let size: Size | undefined;
  for (let i = 0; i < 8 && start + 8 <= bytes.length; i++) {
    const type = String.fromCharCode(...bytes.subarray(start, start + 4));
    const n = view.getUint32(start + 4, true);
    const payload = start + 8;
    start = payload + n + (n & 1);
    if (start > bytes.length) return null;
    if (type === 'VP8X' && i === 0 && n === 10) {
      const flags = bytes[payload];
      if (flags & 0x02 || (!allowExif && flags & 0x08)) return null;
      canvas = {
        width: (view.getUint32(payload + 4, true) & 0xffffff) + 1,
        height: (view.getUint32(payload + 6, true) >>> 8) + 1,
      };
      continue;
    }
    if (canvas && !size && (type === 'ICCP' || type === 'ALPH')) continue;
    if (canvas && size && (type === 'XMP ' || (allowExif && type === 'EXIF'))) continue;
    if (size) return null;
    if (type === 'VP8L' && n >= 5 && bytes[payload] === 0x2f) {
      const header = view.getUint32(payload + 1, true);
      if (header >>> 29) return null;
      size = { width: (header & 0x3fff) + 1, height: ((header >>> 14) & 0x3fff) + 1 };
    } else if (type === 'VP8 ' && n >= 10 && !(bytes[payload] & 1) &&
        (view.getUint32(payload + 2) & 0xffffff) === 0x9d012a) {
      const width = view.getUint16(payload + 6, true) & 0x3fff;
      const height = view.getUint16(payload + 8, true) & 0x3fff;
      if (!width || !height) return null;
      size = { width, height };
    } else return null;
  }
  if (!size || start !== bytes.length) return null;
  if (canvas && (canvas.width !== size.width || canvas.height !== size.height)) return null;
  return size;
}
