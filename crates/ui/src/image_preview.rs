//! Large preview of a picture (an inline Kitty image, a chat image): a modal over the whole
//! window. Click the picture to switch between fit-to-window and 100 % (drag or wheel pans),
//! click outside or press Esc to close. The view that shows it keeps an `Option<ImagePreview>`
//! and draws [`render`] with accessors to it.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    AnyElement, Bounds, ClipboardItem, Context, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Point, RenderImage,
    ScrollWheelEvent, SharedString, StatefulInteractiveElement as _, Styled as _, Window, anchored,
    canvas, deferred, div, point, px, size,
};

use crate::Theme;
use crate::color::Color;

/// Space kept around the picture; the bottom leaves room for the toolbar.
const MARGIN: Pixels = px(40.);
const TOOLBAR: Pixels = px(64.);
/// Pointer travel that turns a press on the picture into a pan instead of a zoom toggle.
const DRAG_SLOP: f32 = 4.;

/// What "Copy image" puts on the clipboard.
pub(crate) enum CopySource {
    /// Raw RGBA pixels, encoded to PNG on copy.
    Rgba(Arc<Vec<u8>>),
    /// An encoded image, copied as it is.
    Encoded(Arc<gpui_kit::Image>),
}

/// The picture: decoded pixels, or an encoded image GPUI decodes while drawing (it can only
/// load images then).
enum Source {
    Render(Arc<RenderImage>),
    Encoded(Arc<gpui_kit::Image>),
}

pub(crate) struct ImagePreview {
    source: Source,
    /// Size in image pixels; an encoded image's is known once it has decoded.
    width: Cell<u32>,
    height: Cell<u32>,
    /// The file it came from, for "Open file".
    path: Option<PathBuf>,
    copy: CopySource,
    /// Showing actual pixels (true) or the whole picture fit to the window.
    actual: bool,
    /// Offset of the picture's centre from the area's centre at 100 %.
    pan: Point<Pixels>,
    drag: Option<Drag>,
    /// Where the last frame drew: the area and the picture inside it.
    geometry: Rc<Cell<(Bounds<Pixels>, Bounds<Pixels>)>>,
}

struct Drag {
    from: Point<Pixels>,
    pan: Point<Pixels>,
    moved: bool,
}

impl ImagePreview {
    pub(crate) fn new(
        render: Arc<RenderImage>,
        width: u32,
        height: u32,
        path: Option<PathBuf>,
        copy: CopySource,
    ) -> Self {
        Self {
            source: Source::Render(render),
            width: Cell::new(width),
            height: Cell::new(height),
            path,
            copy,
            actual: false,
            pan: Point::default(),
            drag: None,
            geometry: Rc::default(),
        }
    }

    /// A preview of an encoded image (a chat picture), decoded when the modal draws.
    pub(crate) fn of_image(image: Arc<gpui_kit::Image>, path: Option<PathBuf>) -> Self {
        Self {
            source: Source::Encoded(image.clone()),
            width: Cell::new(0),
            height: Cell::new(0),
            path,
            copy: CopySource::Encoded(image),
            actual: false,
            pan: Point::default(),
            drag: None,
            geometry: Rc::default(),
        }
    }

    /// The decoded pixels, None while an encoded image still loads (GPUI redraws when it has).
    fn pixels(&self, window: &mut Window, cx: &mut gpui_kit::App) -> Option<Arc<RenderImage>> {
        let render = match &self.source {
            Source::Render(r) => r.clone(),
            Source::Encoded(image) => image.clone().use_render_image(window, cx)?,
        };
        let s = render.size(0);
        self.width.set(s.width.0.max(1) as u32);
        self.height.set(s.height.0.max(1) as u32);
        Some(render)
    }

    /// Keeps a 100 % picture covering the area where it is larger, centred where smaller.
    fn clamp_pan(&mut self, scale: f32) {
        let (area, _) = self.geometry.get();
        let (w, h) = self.logical_size(scale);
        let limit = |image: f32, area: Pixels| ((image - f32::from(area)) / 2.).max(0.);
        let (lx, ly) = (limit(w, area.size.width), limit(h, area.size.height));
        self.pan = point(
            px(f32::from(self.pan.x).clamp(-lx, lx)),
            px(f32::from(self.pan.y).clamp(-ly, ly)),
        );
    }

    /// The picture's size in logical pixels at 100 % (one image pixel per device pixel).
    fn logical_size(&self, scale: f32) -> (f32, f32) {
        (
            self.width.get().max(1) as f32 / scale,
            self.height.get().max(1) as f32 / scale,
        )
    }

    fn toggle_zoom(&mut self, scale: f32) {
        self.actual = !self.actual;
        self.pan = Point::default();
        self.clamp_pan(scale);
    }

    /// Puts the picture on the clipboard.
    fn copy(&self, cx: &mut gpui_kit::App) {
        match &self.copy {
            CopySource::Encoded(image) => cx.write_to_clipboard(ClipboardItem::new_image(image)),
            CopySource::Rgba(rgba) => {
                let Some(buffer) = ::image::RgbaImage::from_raw(
                    self.width.get(),
                    self.height.get(),
                    rgba.as_ref().clone(),
                ) else {
                    return;
                };
                let mut png = std::io::Cursor::new(Vec::new());
                if buffer
                    .write_to(&mut png, ::image::ImageFormat::Png)
                    .is_err()
                {
                    return;
                }
                let image =
                    gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png.into_inner());
                cx.write_to_clipboard(ClipboardItem::new_image(&image));
            }
        }
    }
}

/// Where the picture goes inside `area`.
fn picture_bounds(
    area: Bounds<Pixels>,
    image: (f32, f32),
    actual: bool,
    pan: Point<Pixels>,
) -> Bounds<Pixels> {
    let factor = if actual {
        1.
    } else {
        // Fit, enlarging small pictures too.
        (f32::from(area.size.width) / image.0).min(f32::from(area.size.height) / image.1)
    };
    let drawn = size(px(image.0 * factor), px(image.1 * factor));
    let center = area.center() + if actual { pan } else { Point::default() };
    Bounds::new(
        point(center.x - drawn.width / 2., center.y - drawn.height / 2.),
        drawn,
    )
}

/// Reaches the host's preview.
pub(crate) type Get<V> = fn(&mut V) -> Option<&mut ImagePreview>;
/// Closes the host's preview.
pub(crate) type Close<V> = fn(&mut V, &mut Context<V>);

/// The modal for the preview `get` returns, drawn over the whole window.
pub(crate) fn render<V: 'static>(
    preview: &ImagePreview,
    get: Get<V>,
    close: Close<V>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> AnyElement {
    let p = Theme::current(cx).palette();
    let viewport = window.viewport_size();
    let scale = window.scale_factor();
    let geometry = preview.geometry.clone();
    let render = preview.pixels(window, cx);
    let (actual, pan) = (preview.actual, preview.pan);
    let image_size = preview.logical_size(scale);

    let picture = canvas(
        |_, _, _| {},
        move |area, (), window, _| {
            let drawn = picture_bounds(area, image_size, actual, pan);
            geometry.set((area, drawn));
            if let Some(render) = render {
                let _ = window.paint_image(area, drawn, Default::default(), render, 0, false);
            }
        },
    )
    .absolute()
    .top(MARGIN)
    .left(MARGIN)
    .right(MARGIN)
    .bottom(TOOLBAR);

    let zoom_label = if actual {
        "Fit to window"
    } else {
        "Zoom to 100%"
    };
    let mut toolbar = div()
        .absolute()
        .bottom(px(16.))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .gap(px(8.))
        .child(button(
            "preview-zoom",
            zoom_label,
            p,
            cx,
            move |v, window, cx| {
                if let Some(preview) = get(v) {
                    preview.toggle_zoom(window.scale_factor());
                    cx.notify();
                }
            },
        ))
        .child(button(
            "preview-copy",
            "Copy image",
            p,
            cx,
            move |v, _, cx| {
                if let Some(preview) = get(v) {
                    preview.copy(cx);
                }
            },
        ));
    if preview.path.is_some() {
        toolbar = toolbar.child(button(
            "preview-open",
            "Open file",
            p,
            cx,
            move |v, _, cx| {
                if let Some(path) = get(v).and_then(|pv| pv.path.clone()) {
                    cx.open_with_system(&path);
                }
            },
        ));
    }

    let overlay = div()
        .id("image-preview")
        .occlude()
        .relative()
        .w(viewport.width)
        .h(viewport.height)
        .bg(Color::new(0, 0, 0, 214).to_hsla())
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let Some(preview) = get(v) else {
                    return;
                };
                let (area, drawn) = preview.geometry.get();
                if area.contains(&event.position) && drawn.contains(&event.position) {
                    preview.drag = Some(Drag {
                        from: event.position,
                        pan: preview.pan,
                        moved: false,
                    });
                } else {
                    close(v, cx);
                }
            }),
        )
        .on_mouse_move(cx.listener(move |v, event: &MouseMoveEvent, window, cx| {
            let Some(preview) = get(v) else {
                return;
            };
            let Some(drag) = &mut preview.drag else {
                return;
            };
            let delta = event.position - drag.from;
            if f32::from(delta.x).abs().max(f32::from(delta.y).abs()) > DRAG_SLOP {
                drag.moved = true;
            }
            if drag.moved && preview.actual {
                preview.pan = drag.pan + delta;
                preview.clamp_pan(window.scale_factor());
                cx.notify();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |v, _, window, cx| {
                let Some(preview) = get(v) else {
                    return;
                };
                if preview.drag.take().is_some_and(|drag| !drag.moved) {
                    preview.toggle_zoom(window.scale_factor());
                }
                cx.notify();
            }),
        )
        .on_scroll_wheel(cx.listener(move |v, event: &ScrollWheelEvent, window, cx| {
            cx.stop_propagation();
            let Some(preview) = get(v) else {
                return;
            };
            if preview.actual {
                preview.pan += event.delta.pixel_delta(px(20.));
                preview.clamp_pan(window.scale_factor());
                cx.notify();
            }
        }))
        .child(picture)
        .child(toolbar)
        .child(div().absolute().top(px(12.)).right(px(16.)).child(button(
            "preview-close",
            "\u{2715}",
            p,
            cx,
            move |v, _, cx| close(v, cx),
        )));

    deferred(anchored().position(point(px(0.), px(0.))).child(overlay))
        .with_priority(10)
        .into_any_element()
}

pub(crate) fn button<V: 'static>(
    id: &'static str,
    label: &'static str,
    p: &crate::Palette,
    cx: &mut Context<V>,
    on_click: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> impl IntoElement {
    let hover = p.surface_3.to_hsla();
    div()
        .id(id)
        .px(px(12.))
        .py(px(6.))
        .rounded(px(8.))
        .text_size(px(12.))
        .text_color(p.fg_emph.to_hsla())
        .bg(p.surface_2.to_hsla())
        .border_1()
        .border_color(p.line_strong.to_hsla())
        .hover(move |s| s.bg(hover))
        // The backdrop closes on press; a press here must not reach it.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |v, _, window, cx| on_click(v, window, cx)))
        .child(SharedString::from(label))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(400.), px(200.)))
    }

    #[test]
    fn fit_enlarges_and_centres() {
        let drawn = picture_bounds(area(), (100., 100.), false, Point::default());
        assert_eq!(drawn.size, size(px(200.), px(200.)));
        assert_eq!(drawn.origin, point(px(100.), px(0.)));
    }

    #[test]
    fn actual_size_follows_pan() {
        let drawn = picture_bounds(area(), (800., 100.), true, point(px(50.), px(0.)));
        assert_eq!(drawn.size, size(px(800.), px(100.)));
        assert_eq!(drawn.origin, point(px(-150.), px(50.)));
    }
}
