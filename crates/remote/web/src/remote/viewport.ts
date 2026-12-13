/**
 * Keeps the app box on the visible part of the screen. Phone keyboards cover the layout viewport (iOS never shrinks
 * it), so the composer would sit under the keyboard. `visualViewport` gives the visible height and offset; they go
 * to `--app-h` / `--app-top` on <html>, which `app.css` uses for the app box.
 */
export function trackViewport(win: Window): () => void {
  const vv = win.visualViewport;
  const root = win.document.documentElement;
  if (!vv) return () => {};
  let frame = 0;
  const apply = (): void => {
    frame = 0;
    root.style.setProperty("--app-h", `${Math.round(vv.height)}px`);
    root.style.setProperty("--app-top", `${Math.round(vv.offsetTop)}px`);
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
