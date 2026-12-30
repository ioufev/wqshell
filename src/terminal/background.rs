use std::fs::File;
use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, ensure};
use gpui_kit::{
    App, Bounds, Corners, Hsla, IntoElement, ObjectFit, ParentElement as _, Pixels, Point,
    RenderImage, ShapedLine, SharedString, Styled as _, TextAlign, TextRun, Window, canvas, div,
    point, px, size,
};
use image::{DynamicImage, Frame, ImageFormat, ImageReader, Limits};

use crate::settings::{BackgroundFit, TerminalVisuals};

pub fn directory() -> anyhow::Result<PathBuf> {
    Ok(dirs::data_dir()
        .context("user data directory is unavailable")?
        .join("wqshell")
        .join("terminal-backgrounds"))
}

fn managed_path(directory: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let id = name
        .strip_suffix(".png")
        .context("invalid terminal background name")?;
    ensure!(
        uuid::Uuid::parse_str(id).is_ok(),
        "invalid terminal background name"
    );
    Ok(directory.join(name))
}

fn read_image_bytes(path: &Path) -> anyhow::Result<Vec<u8>> {
    const MAX_BYTES: u64 = 32 * 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_BYTES,
        "background image exceeds 32 MiB"
    );
    Ok(bytes)
}

fn decode(path: &Path) -> anyhow::Result<DynamicImage> {
    decode_bytes(read_image_bytes(path)?)
}

fn decode_bytes(bytes: Vec<u8>) -> anyhow::Result<DynamicImage> {
    let format = image::guess_format(&bytes)?;
    ensure!(
        matches!(
            format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
        ),
        "choose a PNG, JPEG, or WebP image"
    );
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(160 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode()?)
}

fn render_image(image: DynamicImage) -> Arc<RenderImage> {
    let mut rgba = image.into_rgba8();
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new([Frame::new(rgba)]))
}

pub fn import(source: &Path, directory: &Path) -> anyhow::Result<(String, Arc<RenderImage>)> {
    let image = fit_for_storage(decode(source)?);
    let name = store_image(&image, directory)?;
    Ok((name, render_image(image)))
}

fn fit_for_storage(image: DynamicImage) -> DynamicImage {
    if image.width() > 2048 || image.height() > 2048 {
        image.thumbnail(2048, 2048)
    } else {
        image
    }
}

fn store_image(image: &DynamicImage, directory: &Path) -> anyhow::Result<String> {
    std::fs::create_dir_all(directory)?;
    let name = format!("{}.png", uuid::Uuid::new_v4());
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    image.write_to(file.as_file_mut(), ImageFormat::Png)?;
    file.persist_noclobber(directory.join(&name))?;
    Ok(name)
}

pub fn load(name: &str) -> anyhow::Result<Arc<RenderImage>> {
    Ok(render_image(decode(&managed_path(&directory()?, name)?)?))
}

pub fn remove(name: &str) {
    if let Ok(path) = directory().and_then(|directory| managed_path(&directory, name)) {
        let _ = std::fs::remove_file(path);
    }
}

pub fn layer(image: Arc<RenderImage>, settings: &TerminalVisuals) -> impl IntoElement {
    let fit = settings.fit;
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .opacity(f32::from(settings.opacity.min(100)) / 100.)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                        return;
                    }
                    let image_size = image.size(0);
                    if fit != BackgroundFit::Tile {
                        let fit = if fit == BackgroundFit::Cover {
                            ObjectFit::Cover
                        } else {
                            ObjectFit::Contain
                        };
                        let _ = window.paint_image(
                            bounds,
                            fit.get_bounds(bounds, image_size),
                            Corners::default(),
                            image,
                            0,
                            false,
                        );
                        return;
                    }
                    let native = image_size.map(|side| px(u32::from(side) as f32));
                    let scale = (bounds.size.width / native.width / 32.)
                        .max(bounds.size.height / native.height / 32.)
                        .max(1.);
                    let tile = size(native.width * scale, native.height * scale);
                    let mut y = bounds.top();
                    while y < bounds.bottom() {
                        let mut x = bounds.left();
                        while x < bounds.right() {
                            let _ = window.paint_image(
                                bounds,
                                Bounds::new(point(x, y), tile),
                                Corners::default(),
                                image.clone(),
                                0,
                                false,
                            );
                            x += tile.width;
                        }
                        y += tile.height;
                    }
                },
            )
            .size_full(),
        )
}

pub(crate) fn uses_text_outline(background: Hsla) -> bool {
    background.l < 0.5
}

pub(crate) fn outline_strength(palette: &super::theme::Palette) -> f32 {
    if *palette == super::theme::Palette::WQSHELL_DARK {
        0.45
    } else if uses_text_outline(super::theme::to_hsla(palette.background)) {
        1.
    } else {
        0.
    }
}

pub(crate) struct TerminalTextLine {
    text: ShapedLine,
    outline: Outline,
}

enum Outline {
    Off,
    Reuse,
    Adjusted(Box<ShapedLine>),
}

impl TerminalTextLine {
    pub(crate) fn shape(
        window: &Window,
        text: SharedString,
        font_size: Pixels,
        runs: &[TextRun],
        cell_width: Option<Pixels>,
        strength: f32,
    ) -> Self {
        let text = window
            .text_system()
            .shape_line(text, font_size, runs, cell_width);
        let outline = if strength <= 0. {
            Outline::Off
        } else if strength == 1.
            && runs.iter().all(|run| {
                run.underline.is_none()
                    && run.strikethrough.is_none()
                    && run.background_color.is_none()
            })
        {
            Outline::Reuse
        } else {
            Outline::Adjusted(Box::new(text.glyph_only_pass(strength)))
        };
        Self { text, outline }
    }

    pub(super) fn outline_line(&self) -> Option<&ShapedLine> {
        match &self.outline {
            Outline::Off => None,
            Outline::Reuse => Some(&self.text),
            Outline::Adjusted(line) => Some(line),
        }
    }

    pub(crate) fn paint(
        &self,
        origin: Point<Pixels>,
        row_height: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(outline) = self.outline_line() {
            let _ = window.paint_glyph_outlines(|window| {
                outline.paint(origin, row_height, TextAlign::Left, None, window, cx)
            });
        }
        let _ = self
            .text
            .paint(origin, row_height, TextAlign::Left, None, window, cx);
    }
}

pub fn adjust_text(color: gpui_kit::Hsla, brightness: u8) -> gpui_kit::Hsla {
    let factor = f32::from(brightness.clamp(50, 150)) / 100.;
    if factor == 1. {
        return color;
    }
    let mut value = color.to_rgb();
    let adjust = |channel: f32| {
        if factor < 1. {
            channel * factor
        } else {
            channel + (1. - channel) * (factor - 1.)
        }
    };
    value.r = adjust(value.r);
    value.g = adjust(value.g);
    value.b = adjust(value.b);
    value.into()
}

#[cfg(test)]
mod tests {
    use super::{adjust_text, decode, import, managed_path};

    #[test]
    fn an_imported_image_survives_deleting_the_original() {
        let base = tempfile::tempdir().unwrap();
        let source = base.path().join("source.png");
        image::RgbaImage::from_pixel(4, 3, image::Rgba([220, 102, 20, 255]))
            .save(&source)
            .unwrap();
        let copied = base.path().join("copies");
        let (name, render) = import(&source, &copied).unwrap();
        std::fs::remove_file(source).unwrap();
        let stored = decode(&managed_path(&copied, &name).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(stored.dimensions(), (4, 3));
        assert_eq!(stored.get_pixel(0, 0).0, [220, 102, 20, 255]);
        assert_eq!(&render.as_bytes(0).unwrap()[..4], &[20, 102, 220, 255]);
        assert!(managed_path(&copied, "../source.png").is_err());
    }

    #[test]
    fn text_brightness_preserves_alpha_and_has_a_neutral_default() {
        let mut color = gpui_kit::rgb(0x4080c0);
        color.a = 0.65;
        let color: gpui_kit::Hsla = color.into();
        assert_eq!(adjust_text(color, 100), color);
        let dark = adjust_text(color, 50).to_rgb();
        let light = adjust_text(color, 150).to_rgb();
        assert!(dark.r < color.to_rgb().r && light.r > color.to_rgb().r);
        assert_eq!(dark.a, color.a);
        assert_eq!(light.a, color.a);
    }
}
