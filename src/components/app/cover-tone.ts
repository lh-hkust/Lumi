/**
 * The cover dominant-tone lane (M6 T6.5 A3, PB-3/PB-8): a tiny canvas
 * sample of an already-cached cover becomes a CSS color field — the
 * placeholder's ground and night's ambient tint. No thumbhash/blurhash
 * dependency, no extra IPC: the bytes are the cover lane's own cached
 * data URL, sampled once per path and kept in a bounded LRU.
 *
 * The averaging math and the cache are pure/table-tested; the sampling
 * itself needs a browser (Image + canvas) and answers null everywhere
 * else (SSR, a decode failure) — the placeholder simply keeps its
 * theme-tinted ground.
 */

/** One sampled color, 0–255 per channel. */
export interface Rgb {
  r: number;
  g: number;
  b: number;
}

/** The sample edge: an 8×8 draw is 64 pixels — enough for a dominant tone. */
const SAMPLE_EDGE = 8;

/** The tone cache's cap (the cover cache's own order of magnitude). */
const TONE_CACHE_MAX = 200;

/**
 * The alpha-weighted mean of RGBA quadruplets. Fully transparent pixels
 * contribute nothing; an image with no opaque pixel answers null (there
 * is no tone to speak of). Pure.
 */
export function averageTone(pixels: ArrayLike<number>): Rgb | null {
  let weight = 0;
  let r = 0;
  let g = 0;
  let b = 0;
  for (let index = 0; index + 3 < pixels.length; index += 4) {
    const alpha = (pixels[index + 3] ?? 0) / 255;
    if (alpha <= 0) continue;
    weight += alpha;
    r += (pixels[index] ?? 0) * alpha;
    g += (pixels[index + 1] ?? 0) * alpha;
    b += (pixels[index + 2] ?? 0) * alpha;
  }
  if (weight <= 0) return null;
  return {
    r: Math.round(r / weight),
    g: Math.round(g / weight),
    b: Math.round(b / weight),
  };
}

/** The CSS color string of a sampled tone (data-derived, not authored). */
export function toneCss(tone: Rgb): string {
  return `rgb(${tone.r} ${tone.g} ${tone.b})`;
}

// ---------------------------------------------------------------------------
// The bounded tone cache + the ambient's first-tone subscription
// ---------------------------------------------------------------------------

const toneCache = new Map<string, string>();
let firstTone: string | null = null;
const listeners = new Set<() => void>();

/** The cached tone of a cover path, when it was sampled before. */
export function cachedTone(path: string): string | null {
  return toneCache.get(path) ?? null;
}

/** Records a sampled tone; the first one ever is the ambient's seed. */
export function rememberTone(path: string, css: string): void {
  if (toneCache.has(path)) toneCache.delete(path);
  toneCache.set(path, css);
  while (toneCache.size > TONE_CACHE_MAX) {
    const oldest = toneCache.keys().next();
    if (oldest.done) break;
    toneCache.delete(oldest.value);
  }
  if (firstTone === null) {
    firstTone = css;
    for (const listener of listeners) listener();
  }
}

/**
 * The first cover tone sampled this session — night's ambient field
 * seeds from it (a calm, once-set mood rather than a flicker per cover).
 */
export function firstCoverTone(): string | null {
  return firstTone;
}

/** Subscribes to the first-tone arrival (the ambient's store seam). */
export function subscribeCoverTones(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Test seam: clears the cache and the first tone (never used by the UI). */
export function resetCoverTones(): void {
  toneCache.clear();
  firstTone = null;
}

/**
 * Samples one cached cover data URL into its dominant tone. Browser-only:
 * an 8×8 canvas draw of the decoded image, then the pure average. Any
 * failure (no DOM, a decode error, a lost context) answers null — the
 * caller keeps the theme-tinted placeholder ground.
 */
export async function sampleCoverTone(dataUrl: string): Promise<string | null> {
  if (typeof Image === "undefined" || typeof document === "undefined") return null;
  try {
    const image = new Image();
    image.src = dataUrl;
    await image.decode();
    const canvas = document.createElement("canvas");
    canvas.width = SAMPLE_EDGE;
    canvas.height = SAMPLE_EDGE;
    const context = canvas.getContext("2d", { willReadFrequently: true });
    if (!context) return null;
    context.drawImage(image, 0, 0, SAMPLE_EDGE, SAMPLE_EDGE);
    const tone = averageTone(context.getImageData(0, 0, SAMPLE_EDGE, SAMPLE_EDGE).data);
    return tone === null ? null : toneCss(tone);
  } catch {
    return null;
  }
}