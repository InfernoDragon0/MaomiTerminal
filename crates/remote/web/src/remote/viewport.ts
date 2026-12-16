/**
 * Keeps the app box on the visible part of the screen. Phone keyboards cover the layout viewport (iOS never shrinks
 * it), so the composer would sit under the keyboard. `visualViewport` gives the visible height and offset; they go
 * to `--app-h` / `--app-top` on <html>, which `app.css` uses for the app box. While a keyboard is up, <html> also
 * gets `mw-kb`, which hides the chat's secondary rows so the transcript keeps some room.
 */

/** Visible height this much below the layout height means a keyboard (browser bars move less than this). */
const KEYBOARD_MIN_PX = 150;

export function keyboardOpen(layoutHeight: number, visibleHeight: number, scale: number): boolean {
  // A pinch zoom also shrinks the visible height; that is not a keyboard.
  return scale < 1.01 && layoutHeight - visibleHeight > KEYBOARD_MIN_PX;
}

export function trackViewport(win: Window): () => void {
  const vv = win.visualViewport;
  const root = win.document.documentElement;
  if (!vv) return () => {};
  let frame = 0;
  const apply = (): void => {
    frame = 0;
    root.style.setProperty("--app-h", `${Math.round(vv.height)}px`);
    root.style.setProperty("--app-top", `${Math.round(vv.offsetTop)}px`);
    root.classList.toggle("mw-kb", keyboardOpen(win.innerHeight, vv.height, vv.scale));
  };
  const schedule = (): void => {
    if (!frame) frame = win.requestAnimationFrame(apply);
  };
  vv.addEventListener("resize", schedule);
  vv.addEventListener("scroll", schedule);
  apply();
  return () => {
    vv.removeEventListener("resize", schedule);
    vv.removeEventListener("scroll", schedule);
  };
}
