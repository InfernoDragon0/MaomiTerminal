//! Quick look: a file from the drawer in a modal over the window. Pictures use the shared
//! [`crate::image_preview`]; text shows read-only with line numbers and syntax colours.

use std::io::{Cursor, Read as _};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, DismissEvent, EventEmitter, FocusHandle, Hsla, Image,
    ImageFormat, InteractiveElement as _, IntoElement, KeyDownEvent, ListHorizontalSizingBehavior,
    MouseButton, ParentElement as _, Render, SharedString, Styled as _, StyledText,
    UniformListScrollHandle, Window, anchored, deferred, div, point, px, uniform_list,
};

use crate::color::Color;
use crate::image_preview::{self, ImagePreview, button};
use crate::repo::diff::display_text;
use crate::repo::diff::syntax::{self, Spans};
use crate::{Palette, TERMINAL_FAMILY, Theme};

const MAX_IMAGE_BYTES: u64 = 50 * 1024 * 1024;
/// Four bytes each once decoded.
const MAX_IMAGE_PIXELS: u64 = 100_000_000;
/// Longer files show their start.
const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;
/// Longer lines are cut; drawing them would stall the window.
const MAX_LINE_CHARS: usize = 2000;
const LINE_HEIGHT: f32 = 20.;
const MAX_WIDTH: f32 = 1100.;
const MARGIN: f32 = 40.;

/// Types that are never text, so the menu leaves quick look out. Any other file is tried.
const BINARY: &[&str] = &[
    "exe", "dll", "so", "dylib", "lib", "a", "o", "obj", "pdb", "ilk", "rlib", "rmeta", "class",
    "pyc", "wasm", "bin", "dat", "db", "sqlite", "zip", "7z", "rar", "gz", "xz", "zst", "bz2",
    "tar", "tgz", "jar", "nupkg", "msi", "iso", "img", "vhd", "vhdx", "cab", "pdf", "doc", "docx",
    "xls", "xlsx", "ppt", "pptx", "odt", "ods", "mp3", "wav", "ogg", "flac", "m4a", "mp4", "mkv",
    "avi", "mov", "webm", "ttf", "otf", "woff", "woff2", "eot", "psd", "blend", "fbx", "heic",
    "avif",
];

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_image(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff" | "svg"
    )
}

/// Whether the menu offers quick look for `path`.
pub fn supports(path: &Path) -> bool {
    !BINARY.contains(&extension(path).as_str())
}

enum Content {
    Loading,
    Image(Box<ImagePreview>),
    Text(Rc<Text>),
    Failed(SharedString),
}

enum Loaded {
    Image(Image),
    Text(Text),
}

struct Text {
    lines: Vec<SharedString>,
    /// Per line; empty when the file is not coloured.
    colors: Vec<Spans>,
    /// The longest line, which sets how far the list scrolls sideways.
    widest: usize,
    /// What "Copy text" copies.
    source: String,
    /// Only the start of the file was read.
    cut: bool,
}

/// Emits [`DismissEvent`] when closed; the drawer then drops it.
pub struct QuickLook {
    path: PathBuf,
    name: SharedString,
    content: Content,
    focus: FocusHandle,
    /// Gets the focus back on close.
    previous: Option<FocusHandle>,
    scroll: UniformListScrollHandle,
}

impl EventEmitter<DismissEvent> for QuickLook {}

impl QuickLook {
    pub fn new(
        path: PathBuf,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The context menu hands the focus back when it closes, so take it after that.
        cx.on_next_frame(window, |this, window, cx| {
            this.previous = window.focused(cx);
            this.focus.focus(window, cx);
        });
        let theme = if Theme::current(cx).effective_mode() == crate::Mode::Dark {
            HighlightTheme::default_dark()
        } else {
            HighlightTheme::default_light()
        };
        let file = path.clone();
        let loading = cx
            .background_executor()
            .spawn(async move { load(&file, &theme) });
        cx.spawn(async move |this, cx| {
            let loaded = loading.await;
            _ = this.update(cx, |this, cx| {
                this.content = match loaded {
                    Ok(Loaded::Image(image)) => Content::Image(Box::new(ImagePreview::of_image(
                        Arc::new(image),
                        Some(this.path.clone()),
                    ))),
                    Ok(Loaded::Text(text)) => Content::Text(Rc::new(text)),
                    Err(err) => Content::Failed(err.into()),
                };
                cx.notify();
            });
        })
        .detach();
        Self {
            path,
            name,
            content: Content::Loading,
            focus: cx.focus_handle(),
            previous: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn image(&mut self) -> Option<&mut ImagePreview> {
        match &mut self.content {
            Content::Image(preview) => Some(preview),
            _ => None,
        }
    }

    /// Gives the focus back to what had it before; the drawer calls this on close.
    pub fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(previous) = self.previous.take() {
            previous.focus(window, cx);
        }
    }

    /// The text card (also "Loading" and errors) over a dimmed window.
    fn render_card(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = Theme::current(cx).palette();
        let viewport = window.viewport_size();
        let text = match &self.content {
            Content::Text(text) => Some(text.clone()),
            _ => None,
        };
        let info: Option<SharedString> = text.as_ref().map(|text| match text.cut {
            true => format!("first {} lines", text.lines.len()).into(),
            false if text.lines.len() == 1 => "1 line".into(),
            false => format!("{} lines", text.lines.len()).into(),
        });
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .py(px(8.))
            .border_b_1()
            .border_color(p.line.to_hsla())
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(p.fg_emph.to_hsla())
                    .child(self.name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(p.muted.to_hsla())
                    .children(info),
            )
            .when_some(text.clone(), |d, text| {
                d.child(button("look-copy", "Copy text", p, cx, move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.source.clone()));
                }))
            })
            .child(button("look-open", "Open file", p, cx, |v, _, cx| {
                crate::editor::open_file(&v.path, None, cx);
            }))
            .child(button("look-close", "\u{2715}", p, cx, |_, _, cx| {
                cx.emit(DismissEvent)
            }));
        let body = match (&self.content, text) {
            (_, Some(text)) => self.render_text(text, cx),
            (Content::Failed(err), _) => note(err.clone(), p.err.to_hsla()),
            _ => note("Loading…", p.muted.to_hsla()),
        };
        let card = div()
            .occlude()
            .flex()
            .flex_col()
            .w(px(
                (f32::from(viewport.width) - 2. * MARGIN).clamp(0., MAX_WIDTH)
            ))
            .h(px((f32::from(viewport.height) - 2. * MARGIN).max(0.)))
            .overflow_hidden()
            .rounded(px(10.))
            .border_1()
            .border_color(p.line_strong.to_hsla())
            .bg(p.surface.to_hsla())
            .text_size(px(12.))
            .text_color(p.fg.to_hsla())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(body);
        let overlay = div()
            .id("quick-look")
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .w(viewport.width)
            .h(viewport.height)
            .bg(Color::new(0, 0, 0, 160).to_hsla())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(DismissEvent);
                }),
            )
            .child(card);
        deferred(anchored().position(point(px(0.), px(0.))).child(overlay))
            .with_priority(10)
            .into_any_element()
    }

    fn render_text(&self, text: Rc<Text>, cx: &mut Context<Self>) -> AnyElement {
        let gutter = px(text.lines.len().to_string().len() as f32 * 8. + 24.);
        let (count, widest) = (text.lines.len(), text.widest);
        uniform_list(
            "quick-look-lines",
            count,
            cx.processor(move |_, range: Range<usize>, _, cx| {
                let p = Theme::current(cx).palette();
                range
                    .map(|ix| line(&text, ix, gutter, p))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .with_width_from_item(Some(widest))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .flex_1()
        .min_h_0()
        .py(px(6.))
        .font_family(TERMINAL_FAMILY)
        .into_any_element()
    }
}

impl Render for QuickLook {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let modal = match &self.content {
            Content::Image(preview) => image_preview::render(
                preview,
                Self::image,
                |_, cx| cx.emit(DismissEvent),
                window,
                cx,
            ),
            _ => self.render_card(window, cx),
        };
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(DismissEvent);
                }
            }))
            .child(modal)
    }
}

fn line(text: &Text, ix: usize, gutter: gpui_kit::Pixels, p: &Palette) -> AnyElement {
    let content = text.lines[ix].clone();
    let colors = text.colors.get(ix).cloned().unwrap_or_default();
    div()
        .flex()
        .items_center()
        .h(px(LINE_HEIGHT))
        .whitespace_nowrap()
        .child(
            div()
                .flex_none()
                .w(gutter)
                .pr(px(12.))
                .text_right()
                .text_color(p.muted.to_hsla())
                .child((ix + 1).to_string()),
        )
        .child(
            div()
                .flex_none()
                .pr(px(16.))
                .child(StyledText::new(content).with_highlights(colors)),
        )
        .into_any_element()
}

fn note(text: impl Into<SharedString>, color: Hsla) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(20.))
        .text_color(color)
        .child(text.into())
        .into_any_element()
}

fn load(path: &Path, theme: &HighlightTheme) -> Result<Loaded, String> {
    let ext = extension(path);
    if is_image(&ext) {
        load_image(path, &ext).map(Loaded::Image)
    } else {
        load_text(path, theme).map(Loaded::Text)
    }
}

fn load_image(path: &Path, ext: &str) -> Result<Image, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_IMAGE_BYTES {
        return Err("This picture is over 50 MB.".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if ext == "svg" {
        return Ok(Image::from_bytes(ImageFormat::Svg, bytes));
    }
    // By content: files are often saved under another type's extension.
    let reader = ::image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let format = match reader.format() {
        Some(::image::ImageFormat::Png) => ImageFormat::Png,
        Some(::image::ImageFormat::Jpeg) => ImageFormat::Jpeg,
        Some(::image::ImageFormat::Gif) => ImageFormat::Gif,
        Some(::image::ImageFormat::WebP) => ImageFormat::Webp,
        Some(::image::ImageFormat::Bmp) => ImageFormat::Bmp,
        Some(::image::ImageFormat::Ico) => ImageFormat::Ico,
        Some(::image::ImageFormat::Tiff) => ImageFormat::Tiff,
        _ => return Err("This file is not a picture quick look can show.".into()),
    };
    let (width, height) = reader
        .into_dimensions()
        .map_err(|e| format!("This picture could not be read: {e}"))?;
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(format!(
            "This picture is too large to show ({width} × {height})."
        ));
    }
    Ok(Image::from_bytes(format, bytes))
}

fn load_text(path: &Path, theme: &HighlightTheme) -> Result<Text, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_TEXT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let cut = bytes.len() as u64 > MAX_TEXT_BYTES;
    if cut {
        // Back to the last whole line, so no line or character is shown in half.
        let end = bytes.iter().rposition(|&b| b == b'\n');
        bytes.truncate(end.unwrap_or(MAX_TEXT_BYTES as usize));
    }
    let source = decode(&bytes).ok_or("This file is not text.")?;
    let lines: Vec<SharedString> = match source.is_empty() {
        true => vec!["".into()],
        false => source.lines().map(display_line).collect(),
    };
    let widest = lines
        .iter()
        .enumerate()
        .max_by_key(|(_, line)| line.chars().count())
        .map_or(0, |(ix, _)| ix);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(Text {
        colors: syntax::highlight_lines(&name, &lines, theme),
        lines,
        widest,
        source,
        cut,
    })
}

fn display_line(line: &str) -> SharedString {
    match line.char_indices().nth(MAX_LINE_CHARS) {
        Some((end, _)) => format!("{}…", display_text(&line.as_bytes()[..end])).into(),
        None => display_text(line.as_bytes()),
    }
}

/// UTF-8, or UTF-16 with a byte order mark (Windows PowerShell's `>` writes it). None for
/// binary data.
fn decode(bytes: &[u8]) -> Option<String> {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unit(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => Some(utf16(rest, u16::from_le_bytes)),
        [0xfe, 0xff, rest @ ..] => Some(utf16(rest, u16::from_be_bytes)),
        _ if bytes.contains(&0) => None,
        _ => {
            let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
            Some(String::from_utf8_lossy(bytes).into_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_offered_and_known_binaries_are_not() {
        for name in ["a.rs", "Makefile", ".gitignore", "x.PNG", "build.log"] {
            assert!(supports(Path::new(name)), "{name}");
        }
        for name in ["a.exe", "b.ZIP", "c.pdf"] {
            assert!(!supports(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn text_encodings() {
        assert_eq!(decode(b"\xef\xbb\xbfhi").as_deref(), Some("hi"));
        assert_eq!(decode(b"\xff\xfeh\0i\0").as_deref(), Some("hi"));
        assert_eq!(decode(b"\xfe\xff\0h\0i").as_deref(), Some("hi"));
        assert_eq!(decode(b"MZ\0\0"), None);
    }

    #[test]
    fn long_files_and_lines_are_cut() {
        let tmp = std::env::temp_dir().join(format!("maomi-look-{}.txt", std::process::id()));
        let line = "x".repeat(MAX_LINE_CHARS + 50);
        std::fs::write(&tmp, format!("{line}\n").repeat(1100)).unwrap();
        let text = load_text(&tmp, &HighlightTheme::default_dark()).unwrap();
        assert!(text.cut && text.lines.len() < 1100);
        assert_eq!(text.lines[0].chars().count(), MAX_LINE_CHARS + 1);
        std::fs::write(&tmp, "").unwrap();
        let text = load_text(&tmp, &HighlightTheme::default_dark()).unwrap();
        assert!(!text.cut && text.lines.len() == 1);
        _ = std::fs::remove_file(tmp);
    }

    #[test]
    fn pictures_are_recognised_by_content() {
        let tmp = std::env::temp_dir().join(format!("maomi-look-{}.jpg", std::process::id()));
        let picture = ::image::RgbaImage::new(2, 3);
        picture
            .save_with_format(&tmp, ::image::ImageFormat::Png)
            .unwrap();
        assert_eq!(load_image(&tmp, "jpg").unwrap().format, ImageFormat::Png);
        std::fs::write(&tmp, "not a picture").unwrap();
        assert!(load_image(&tmp, "jpg").is_err());
        _ = std::fs::remove_file(tmp);
    }
}
