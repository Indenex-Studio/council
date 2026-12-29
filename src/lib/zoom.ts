// Zooming a picture the same way everywhere: click it or scroll to zoom, drag to move, pinch on a touch screen.
// `scale` counts from the size the picture opens at. `x` and `y` move it in screen pixels from the centre.
export interface Zoom { scale: number; x: number; y: number }
export interface Box { width: number; height: number }
export const FIT: Zoom = { scale: 1, x: 0, y: 0 };
export const MAX_ZOOM = 12;

/** Keeps a picture on the stage. `shown` is its own size before zooming, when it doesn't fill the stage. */
export function clampZoom(z: Zoom, width: number, height: number, shown: Box = { width, height }): Zoom {
  const scale = Math.min(MAX_ZOOM, Math.max(1, z.scale));
  const within = (v: number, size: number, stage: number) => {
    const most = Math.max(0, (size * scale - stage) / 2);
    return Math.min(most, Math.max(-most, v)) || 0;
  };
  return { scale, x: within(z.x, shown.width, width), y: within(z.y, shown.height, height) };
}
/** Zooms so that the point under the pointer (from the stage's centre) stays there. */
export function zoomAt(z: Zoom, factor: number, px: number, py: number, width: number, height: number, shown?: Box): Zoom {
  const scale = Math.min(MAX_ZOOM, Math.max(1, z.scale * factor)), k = scale / z.scale;
  return clampZoom({ scale, x: px - (px - z.x) * k, y: py - (py - z.y) * k }, width, height, shown);
}
/** The largest size with the picture's own proportions that fits. */
export function contain(natural: Box | undefined, stage: Box): Box {
  if (!natural?.width || !natural.height) return stage;
  const k = Math.min(stage.width / natural.width, stage.height / natural.height);
  return { width: natural.width * k, height: natural.height * k };
}
/** How large a picture opens in a window: all of it, and small ones up to double size instead of tiny or blurred. */
export function opening(natural: Box | undefined, stage: Box, vector = false): Box {
  const whole = contain(natural, stage);
  if (vector || !natural?.width) return whole;
  const fit = whole.width / natural.width, k = Math.min(fit, Math.max(1, Math.min(2, fit / 2)));
  return { width: natural.width * k, height: natural.height * k };
}
/** What one click zooms to: the picture's real pixels when that is a clear step up, or else 2.5 times. */
export function clickScale(natural: Box | undefined, shown: Box): number {
  const real = natural?.width && shown.width ? natural.width / shown.width : 0;
  return real >= 1.5 ? Math.min(real, 6) : 2.5;
}
/** Where the zoomed stage lies, for finding points in the picture. */
export function zoomBox<T extends Box & { x: number; y: number }>(z: Zoom, r: T) {
  const width = r.width * z.scale, height = r.height * z.scale;
  return { x: r.x + (r.width - width) / 2 + z.x, y: r.y + (r.height - height) / 2 + z.y, width, height };
}
