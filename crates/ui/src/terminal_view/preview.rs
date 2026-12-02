//! Large preview of an inline Kitty image ([`crate::image_preview`]) showing the stored
//! full-resolution pixels.

use gpui_kit::{AnyElement, Context, Window};

use super::TerminalView;
use crate::image_preview::{self, CopySource, ImagePreview};

pub(super) type Preview = ImagePreview;

impl TerminalView {
    /// Opens the preview for image `id` if the pane has it on screen.
    pub(super) fn open_preview(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(image) = self.session.image(id) else {
            return;
        };
        let Some(render) = self.pane.borrow().images.render_image(id) else {
            return;
        };
        self.preview = Some(ImagePreview::new(
            render,
            image.width,
            image.height,
            image.path.clone(),
            CopySource::Rgba(image.rgba.clone()),
        ));
        cx.notify();
    }

    pub(super) fn close_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn render_preview(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let preview = self.preview.as_ref()?;
        Some(image_preview::render(
            preview,
            |v: &mut Self| v.preview.as_mut(),
            |v, cx| v.close_preview(cx),
            window,
            cx,
        ))
    }
}
