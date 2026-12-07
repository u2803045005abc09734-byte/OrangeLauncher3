use std::io::Cursor;
use std::path::PathBuf;

use freya::elements::image::{AspectRatio, ImageHandle, image};
use freya::prelude::*;

use crate::components::{
    Button, ButtonSize, ButtonVariant, ColorPicker, Icon, IconType, LocalImage, PlayerModel,
    ScrollArea, Segment, SegmentedControl, TooltipPlacement,
};
use crate::orange_api::{self, OrangeSession};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;

// Minecraft cape texture: 64x32 PNG (times the detail level). Only the top-left 22x17 area is used by the game.
const BASE_W: usize = 64;
const BASE_H: usize = 32;
const GRID_W: usize = 22;
const GRID_H: usize = 17;
/// Largest detail level: 8192x4096, the biggest cape the Orange server accepts.
const MAX_SCALE: usize = 128;
/// Detail levels offered in the editor (the cape area at 16x is 352x272 pixels).
const DETAIL_STEPS: [usize; 8] = [1, 2, 4, 8, 16, 32, 64, 128];
/// The server rejects cape PNGs above this size.
const MAX_PNG_BYTES: usize = 16 * 1024 * 1024;
/// Pictures larger than this (per side / in total) are not opened.
const MAX_IMPORT_EDGE: u32 = 16384;
const MAX_IMPORT_PIXELS: u64 = 80_000_000;
const MAX_IMPORT_BYTES: usize = 96 * 1024 * 1024;

/// Size of the editor canvas in launcher pixels (the cape area has the proportions 22:17).
const VIEW_W: usize = 440;
const VIEW_H: usize = 340;
/// The canvas picture is drawn with this many pixels per launcher pixel so it stays sharp on sharp screens.
const RENDER_SCALE: usize = 2;
const OUT_W: usize = VIEW_W * RENDER_SCALE;
const OUT_H: usize = VIEW_H * RENDER_SCALE;

/// The 3D preview never needs more than this detail level.
const PREVIEW_MAX_SCALE: usize = 16;
/// While painting, the preview is refreshed live up to this many pixels; bigger capes update when the stroke ends.
const LIVE_PREVIEW_MAX_PIXELS: usize = 4_000_000;

const MAX_HISTORY: usize = 200;
const HISTORY_BUDGET_BYTES: usize = 384 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Paint,
    Erase,
    Fill,
    Pick,
    Pan,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BrushShape {
    Square,
    Round,
}

/// What the chosen picture is: the whole texture file, only the cape area, an OptiFine cape, or just the front.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Layout {
    Atlas,
    OptiFine,
    Cutout,
    Front,
}

impl Layout {
    /// Proportions of the picture in cape pixels.
    fn base(self) -> (usize, usize) {
        match self {
            Layout::Atlas => (BASE_W, BASE_H),
            Layout::OptiFine => (46, 22),
            Layout::Cutout => (GRID_W, GRID_H),
            Layout::Front => (10, 16),
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Layout::Atlas => "full cape file (64×32 layout)",
            Layout::OptiFine => "OptiFine cape (46×22 layout)",
            Layout::Cutout => "cape cut-out (22×17 layout)",
            Layout::Front => "front picture",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImportAs {
    Auto,
    Atlas,
    Cutout,
    OptiFine,
    Front,
}

impl ImportAs {
    fn layout(self) -> Option<Layout> {
        match self {
            ImportAs::Auto => None,
            ImportAs::Atlas => Some(Layout::Atlas),
            ImportAs::Cutout => Some(Layout::Cutout),
            ImportAs::OptiFine => Some(Layout::OptiFine),
            ImportAs::Front => Some(Layout::Front),
        }
    }
}

/// The six faces of a cape inside the texture: (x, y, width, height) in cape pixels.
const FACES: [(usize, usize, usize, usize); 6] = [
    (1, 1, 10, 16),  // outside (what other players see on your back)
    (12, 1, 10, 16), // inside
    (1, 0, 10, 1),   // top edge
    (11, 0, 10, 1),  // bottom edge
    (0, 1, 1, 16),   // right edge
    (11, 1, 1, 16),  // left edge
];

fn face_of(x: usize, y: usize) -> Option<(usize, usize, usize, usize)> {
    FACES
        .iter()
        .copied()
        .find(|&(fx, fy, fw, fh)| x >= fx && x < fx + fw && y >= fy && y < fy + fh)
}

/// The face containing a texel, in texels.
fn face_rect(x: usize, y: usize, scale: usize) -> Option<(usize, usize, usize, usize)> {
    let (fx, fy, fw, fh) = face_of(x / scale, y / scale)?;
    Some((fx * scale, fy * scale, fw * scale, fh * scale))
}

fn pack(color: Color) -> u32 {
    ((color.a() as u32) << 24)
        | ((color.r() as u32) << 16)
        | ((color.g() as u32) << 8)
        | color.b() as u32
}

fn unpack(value: u32) -> Color {
    Color::from_argb(
        (value >> 24) as u8,
        (value >> 16) as u8,
        (value >> 8) as u8,
        value as u8,
    )
}

fn darken(value: u32) -> u32 {
    let channel = |shift: u32| (((value >> shift) & 255) * 3 / 5) << shift;
    (value & 0xFF00_0000) | channel(16) | channel(8) | channel(0)
}

// ---- the picture being edited -------------------------------------------------------------------------------------

/// A cape texture of any detail level: `scale` 1 is the classic 64x32, 16 is 1024x512, 128 is 8192x4096.
#[derive(Clone)]
struct CapeDoc {
    scale: usize,
    /// ARGB, row by row.
    pixels: Vec<u32>,
}

impl CapeDoc {
    fn blank(scale: usize) -> Self {
        Self {
            scale,
            pixels: vec![0; BASE_W * scale * BASE_H * scale],
        }
    }

    /// Template colours follow Mojang's cape template: every face has its own colour.
    fn template(scale: usize) -> Self {
        let mut doc = Self::blank(scale);
        let colors = [
            pack(Color::from_argb(255, 86, 168, 78)),  // outside: green
            pack(Color::from_argb(255, 201, 74, 74)),  // inside: red
            pack(Color::from_argb(255, 74, 120, 214)), // top: blue
            pack(Color::from_argb(255, 225, 205, 80)), // bottom: yellow
            pack(Color::from_argb(255, 150, 84, 205)), // right edge: purple
            pack(Color::from_argb(255, 72, 190, 205)), // left edge: cyan
        ];
        for (index, &(fx, fy, fw, fh)) in FACES.iter().enumerate() {
            doc.fill_rect(
                fx * scale,
                fy * scale,
                fw * scale,
                fh * scale,
                colors[index],
            );
        }
        doc
    }

    fn width(&self) -> usize {
        BASE_W * self.scale
    }

    fn height(&self) -> usize {
        BASE_H * self.scale
    }

    fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, value: u32) {
        let stride = self.width();
        for row in y..y + h {
            self.pixels[row * stride + x..row * stride + x + w].fill(value);
        }
    }

    /// The same picture at another detail level: pixels are repeated when growing, averaged when shrinking.
    fn rescaled(&self, to: usize) -> CapeDoc {
        let from = self.scale;
        if to == from {
            return self.clone();
        }
        let source_w = self.width();
        let (target_w, target_h) = (BASE_W * to, BASE_H * to);
        let mut out = vec![0u32; target_w * target_h];
        if to > from && to % from == 0 {
            let factor = to / from;
            for y in 0..target_h {
                let source_row = (y / factor) * source_w;
                let target_row = y * target_w;
                for x in 0..target_w {
                    out[target_row + x] = self.pixels[source_row + x / factor];
                }
            }
        } else if from > to && from % to == 0 {
            let factor = from / to;
            let blocks = (factor * factor) as u64;
            for y in 0..target_h {
                for x in 0..target_w {
                    let (mut alpha, mut red, mut green, mut blue) = (0u64, 0u64, 0u64, 0u64);
                    for sy in 0..factor {
                        let row = (y * factor + sy) * source_w + x * factor;
                        for sx in 0..factor {
                            let value = self.pixels[row + sx];
                            let a = (value >> 24) as u64;
                            alpha += a;
                            red += a * ((value >> 16) & 255) as u64;
                            green += a * ((value >> 8) & 255) as u64;
                            blue += a * (value & 255) as u64;
                        }
                    }
                    out[y * target_w + x] = if alpha == 0 {
                        0
                    } else {
                        let a = (alpha + blocks / 2) / blocks;
                        let r = (red + alpha / 2) / alpha;
                        let g = (green + alpha / 2) / alpha;
                        let b = (blue + alpha / 2) / alpha;
                        ((a << 24) | (r << 16) | (g << 8) | b) as u32
                    };
                }
            }
        } else if let Ok(rgba) = doc_to_rgba(self) {
            let resized = image::imageops::resize(
                &rgba,
                target_w as u32,
                target_h as u32,
                image::imageops::FilterType::CatmullRom,
            );
            return doc_from_rgba(&resized, to);
        }
        CapeDoc {
            scale: to,
            pixels: out,
        }
    }
}

fn doc_to_rgba(doc: &CapeDoc) -> Result<image::RgbaImage, String> {
    let mut raw = Vec::with_capacity(doc.pixels.len() * 4);
    for &value in &doc.pixels {
        raw.extend_from_slice(&[
            (value >> 16) as u8,
            (value >> 8) as u8,
            value as u8,
            (value >> 24) as u8,
        ]);
    }
    image::RgbaImage::from_raw(doc.width() as u32, doc.height() as u32, raw)
        .ok_or_else(|| "Could not create the image.".to_string())
}

/// The image must be exactly 64·scale × 32·scale pixels.
fn doc_from_rgba(img: &image::RgbaImage, scale: usize) -> CapeDoc {
    let pixels = img
        .pixels()
        .map(|p| ((p[3] as u32) << 24) | ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32)
        .collect();
    CapeDoc { scale, pixels }
}

fn encode_png(doc: &CapeDoc) -> Result<Vec<u8>, String> {
    let rgba = doc_to_rgba(doc)?;
    let mut out = Vec::new();
    rgba.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|_| "Could not create the PNG.".to_string())?;
    Ok(out)
}

/// A PNG the server will accept. A cape that is too big for the 16 MiB limit is made a bit smaller until it fits;
/// the detail level that was finally used is returned too.
fn encode_within_limit(doc: &CapeDoc) -> Result<(Vec<u8>, usize), String> {
    let mut current = doc.clone();
    loop {
        let png = encode_png(&current)?;
        if png.len() <= MAX_PNG_BYTES {
            return Ok((png, current.scale));
        }
        if current.scale <= 1 {
            return Err(
                "This cape is too big even at the smallest size (16 MiB limit).".to_string(),
            );
        }
        let next = (current.scale * 3 / 4).max(1).min(current.scale - 1);
        current = current.rescaled(next);
    }
}

/// A small PNG for the 3D preview.
fn preview_png(doc: &CapeDoc) -> Option<bytes::Bytes> {
    let small;
    let source = if doc.scale > PREVIEW_MAX_SCALE {
        small = doc.rescaled(PREVIEW_MAX_SCALE);
        &small
    } else {
        doc
    };
    encode_png(source).ok().map(bytes::Bytes::from)
}

/// A smaller copy of a cape texture for the community list, so very big capes do not slow the page down.
fn gallery_copy(data: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(data).ok()?.to_rgba8();
    if img.width() <= 512 {
        return Some(data.to_vec());
    }
    let small = image::imageops::resize(&img, 512, 256, image::imageops::FilterType::Triangle);
    let mut out = Vec::new();
    small
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

// ---- importing pictures ----------------------------------------------------------------------------------------------

fn decode_image(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err("That file is too big (96 MB limit).".to_string());
    }
    let invalid = || "That file is not a valid PNG or JPG image.".to_string();
    let (w, h) = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| invalid())?
        .into_dimensions()
        .map_err(|_| invalid())?;
    if w == 0
        || h == 0
        || w > MAX_IMPORT_EDGE
        || h > MAX_IMPORT_EDGE
        || w as u64 * h as u64 > MAX_IMPORT_PIXELS
    {
        return Err(format!(
            "That picture is too big ({w}×{h}). The limit is {MAX_IMPORT_EDGE} pixels per side."
        ));
    }
    let decoded = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| invalid())?
        .decode()
        .map_err(|_| invalid())?;
    Ok(decoded.to_rgba8())
}

/// Finds the cape layout that has the proportions of a picture.
fn detect_layout(w: usize, h: usize) -> Option<Layout> {
    const ALL: [Layout; 4] = [
        Layout::Atlas,
        Layout::OptiFine,
        Layout::Cutout,
        Layout::Front,
    ];
    for layout in ALL {
        let (bw, bh) = layout.base();
        if w * bh == h * bw {
            return Some(layout);
        }
    }
    let ratio = w as f32 / h as f32;
    let mut best: Option<(f32, Layout)> = None;
    for layout in ALL {
        let (bw, bh) = layout.base();
        let error = (ratio / (bw as f32 / bh as f32) - 1.0).abs();
        if error <= 0.02 && best.is_none_or(|(known, _)| error < known) {
            best = Some((error, layout));
        }
    }
    best.map(|(_, layout)| layout)
}

/// Fills the back, the edges and the top/bottom of a cape from its front picture.
fn derive_from_front(doc: &mut CapeDoc) {
    let k = doc.scale;
    let stride = doc.width();
    for y in 0..16 * k {
        for x in 0..10 * k {
            let value = doc.pixels[(k + y) * stride + k + x];
            doc.pixels[(k + y) * stride + 12 * k + x] = darken(value);
        }
    }
    for y in 0..k {
        for x in 0..10 * k {
            doc.pixels[y * stride + k + x] = doc.pixels[k * stride + k + x];
            doc.pixels[y * stride + 11 * k + x] = doc.pixels[(17 * k - 1) * stride + k + x];
        }
    }
    for y in 0..16 * k {
        for x in 0..k {
            doc.pixels[(k + y) * stride + x] = doc.pixels[(k + y) * stride + k];
            doc.pixels[(k + y) * stride + 11 * k + x] = doc.pixels[(k + y) * stride + 11 * k - 1];
        }
    }
}

/// Turns a picture of any size into a cape texture. `wanted` forces a layout; `None` guesses it from the proportions.
fn import_cape(
    img: &image::RgbaImage,
    wanted: Option<Layout>,
) -> Result<(CapeDoc, String), String> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        return Err("The picture is empty.".to_string());
    }
    let (layout, guessed) = match wanted {
        Some(layout) => (layout, false),
        None => match detect_layout(w, h) {
            Some(layout) => (layout, true),
            None => (Layout::Front, true),
        },
    };
    let (bw, bh) = layout.base();
    let exact_proportions = w * bh == h * bw;
    let close_proportions = {
        let error = (w as f32 / h as f32) / (bw as f32 / bh as f32) - 1.0;
        error.abs() <= 0.02
    };

    // Detail level: as many cape pixels as the picture has, but not more than the server accepts.
    let by_width = (w as f32 / bw as f32).round() as usize;
    let by_height = (h as f32 / bh as f32).round() as usize;
    let scale = if exact_proportions || close_proportions {
        by_width
    } else {
        by_width.min(by_height)
    }
    .clamp(1, MAX_SCALE);
    let (target_w, target_h) = ((bw * scale) as u32, (bh * scale) as u32);

    let fitted;
    let source = if (img.width(), img.height()) == (target_w, target_h) {
        img
    } else {
        let growing = target_w > img.width() && target_h > img.height();
        let filter = if growing {
            image::imageops::FilterType::Nearest
        } else {
            image::imageops::FilterType::CatmullRom
        };
        fitted = image::imageops::resize(img, target_w, target_h, filter);
        &fitted
    };

    let mut doc = CapeDoc::blank(scale);
    let stride = doc.width();
    let source_w = source.width() as usize;
    let copy_block = |doc: &mut CapeDoc,
                      from_x: usize,
                      from_y: usize,
                      to_x: usize,
                      to_y: usize,
                      bw: usize,
                      bh: usize| {
        for y in 0..bh {
            for x in 0..bw {
                let p = source.get_pixel((from_x + x) as u32, (from_y + y) as u32);
                doc.pixels[(to_y + y) * stride + to_x + x] = ((p[3] as u32) << 24)
                    | ((p[0] as u32) << 16)
                    | ((p[1] as u32) << 8)
                    | p[2] as u32;
            }
        }
    };
    match layout {
        Layout::Atlas => {
            doc = doc_from_rgba(source, scale);
        }
        Layout::OptiFine => {
            // The cape is the top-left part, the rest is the elytra
            copy_block(&mut doc, 0, 0, 0, 0, GRID_W * scale, GRID_H * scale);
        }
        Layout::Cutout => {
            copy_block(&mut doc, 0, 0, 0, 0, source_w, source.height() as usize);
        }
        Layout::Front => {
            copy_block(
                &mut doc,
                0,
                0,
                scale,
                scale,
                source_w,
                source.height() as usize,
            );
            derive_from_front(&mut doc);
        }
    }

    let mut text = format!(
        "Imported as {} · detail {}× ({}×{} pixels).",
        layout.describe(),
        scale,
        doc.width(),
        doc.height()
    );
    if guessed && wanted.is_none() && !(exact_proportions || close_proportions) {
        text.push_str(
            " The picture had no cape proportions, so it was stretched onto the cape's front.",
        );
    } else if !guessed && !(exact_proportions || close_proportions) {
        text.push_str(" The picture was stretched to fit this format.");
    }
    Ok((doc, text))
}

// ---- editor state -----------------------------------------------------------------------------------------------------

/// Which part of the cape area is visible on the canvas, in cape pixels.
#[derive(Clone, Copy)]
struct View {
    zoom: f32,
    cx: f32,
    cy: f32,
}

fn max_zoom(scale: usize) -> f32 {
    (scale as f32 * 0.8).clamp(8.0, 128.0)
}

impl View {
    fn fit() -> Self {
        Self {
            zoom: 1.0,
            cx: GRID_W as f32 / 2.0,
            cy: GRID_H as f32 / 2.0,
        }
    }

    fn size(&self) -> (f32, f32) {
        (GRID_W as f32 / self.zoom, GRID_H as f32 / self.zoom)
    }

    fn clamp(&mut self, max: f32) {
        self.zoom = self.zoom.clamp(1.0, max);
        let (vw, vh) = self.size();
        self.cx = self.cx.clamp(vw / 2.0, GRID_W as f32 - vw / 2.0);
        self.cy = self.cy.clamp(vh / 2.0, GRID_H as f32 - vh / 2.0);
    }

    /// The cape pixel under a canvas position (launcher pixels from the canvas' top-left corner).
    fn cell_at(&self, px: f32, py: f32) -> (f32, f32) {
        let (vw, vh) = self.size();
        (
            self.cx - vw / 2.0 + px / VIEW_W as f32 * vw,
            self.cy - vh / 2.0 + py / VIEW_H as f32 * vh,
        )
    }
}

enum Edit {
    /// A brush stroke or fill: (pixel index, old value, new value).
    Pixels(Vec<(u32, u32, u32)>),
    /// A change of the whole picture (import, detail level, reset): the picture from before / after.
    Doc(CapeDoc),
}

fn edit_cost(edit: &Edit) -> usize {
    match edit {
        Edit::Pixels(changes) => changes.len() * 12,
        Edit::Doc(doc) => doc.pixels.len() * 4,
    }
}

struct Editor {
    doc: CapeDoc,
    undo_stack: Vec<Edit>,
    redo_stack: Vec<Edit>,
    stroke: Vec<(u32, u32, u32)>,
    last: Option<(f32, f32)>,
    view: View,
    /// Brush size in texels.
    brush: usize,
    version: u64,
}

fn brush_sizes(scale: usize) -> Vec<usize> {
    let mut sizes: Vec<usize> = vec![
        1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128, 192, 256, 384, 512,
    ];
    for cells in [1usize, 2, 3, 4, 5, 6, 8, 10, 12, 16] {
        sizes.push(cells * scale);
    }
    sizes.retain(|&size| (1..=1024).contains(&size));
    sizes.sort_unstable();
    sizes.dedup();
    sizes
}

fn step_brush(current: usize, scale: usize, bigger: bool) -> usize {
    let sizes = brush_sizes(scale);
    if bigger {
        sizes
            .iter()
            .copied()
            .find(|&size| size > current)
            .unwrap_or(current)
    } else {
        sizes
            .iter()
            .rev()
            .copied()
            .find(|&size| size < current)
            .unwrap_or(current)
    }
}

impl Editor {
    fn new() -> Self {
        Self {
            doc: CapeDoc::template(1),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            stroke: Vec::new(),
            last: None,
            view: View::fit(),
            brush: 1,
            version: 0,
        }
    }

    fn bump(&mut self) {
        self.version = self.version.wrapping_add(1);
    }

    /// Paints a square or round dot. A brush that is a whole number of cape pixels stays on the cape pixel grid.
    fn stamp(&mut self, tx: f32, ty: f32, size: usize, round: bool, value: u32) {
        let k = self.doc.scale;
        let stride = self.doc.width();
        let (cut_w, cut_h) = ((GRID_W * k) as i64, (GRID_H * k) as i64);
        let (x0, y0) = if size % k == 0 {
            let first = ((size / k) as i64 - 1) / 2;
            (
                ((tx / k as f32).floor() as i64 - first) * k as i64,
                ((ty / k as f32).floor() as i64 - first) * k as i64,
            )
        } else {
            (
                (tx - size as f32 / 2.0).round() as i64,
                (ty - size as f32 / 2.0).round() as i64,
            )
        };
        let radius = size as f32 / 2.0;
        let (centre_x, centre_y) = (x0 as f32 + radius, y0 as f32 + radius);
        let size = size as i64;
        for y in y0.max(0)..(y0 + size).min(cut_h) {
            for x in x0.max(0)..(x0 + size).min(cut_w) {
                if round {
                    let (dx, dy) = (x as f32 + 0.5 - centre_x, y as f32 + 0.5 - centre_y);
                    if dx * dx + dy * dy > radius * radius {
                        continue;
                    }
                }
                if face_of(x as usize / k, y as usize / k).is_none() {
                    continue;
                }
                let index = y as usize * stride + x as usize;
                let old = self.doc.pixels[index];
                if old != value {
                    self.stroke.push((index as u32, old, value));
                    self.doc.pixels[index] = value;
                }
            }
        }
    }

    /// Continues a stroke up to a position (in texels), without gaps when the mouse moves fast.
    fn drag_to(&mut self, tx: f32, ty: f32, round: bool, value: u32, press: bool) {
        if press {
            self.last = None;
        }
        let size = self.brush;
        match self.last {
            Some((lx, ly)) => {
                let distance = ((tx - lx).powi(2) + (ty - ly).powi(2)).sqrt();
                let step = (size as f32 / 3.0).max(1.0);
                let steps = ((distance / step).ceil() as usize).clamp(1, 2048);
                for i in 1..=steps {
                    let t = i as f32 / steps as f32;
                    self.stamp(lx + (tx - lx) * t, ly + (ty - ly) * t, size, round, value);
                }
            }
            None => self.stamp(tx, ty, size, round, value),
        }
        self.last = Some((tx, ty));
        self.bump();
    }

    fn fill_face(&mut self, tx: f32, ty: f32, value: u32) {
        if tx < 0.0 || ty < 0.0 {
            return;
        }
        let k = self.doc.scale;
        let Some((fx, fy, fw, fh)) = face_rect(tx as usize, ty as usize, k) else {
            return;
        };
        let stride = self.doc.width();
        for y in fy..fy + fh {
            for x in fx..fx + fw {
                let index = y * stride + x;
                let old = self.doc.pixels[index];
                if old != value {
                    self.stroke.push((index as u32, old, value));
                    self.doc.pixels[index] = value;
                }
            }
        }
        self.finish_stroke();
        self.bump();
    }

    fn pick(&self, tx: f32, ty: f32) -> Option<u32> {
        if tx < 0.0 || ty < 0.0 {
            return None;
        }
        let k = self.doc.scale;
        let (x, y) = (tx as usize, ty as usize);
        if x >= GRID_W * k || y >= GRID_H * k {
            return None;
        }
        let value = self.doc.pixels[y * self.doc.width() + x];
        (value >> 24 != 0).then_some(value)
    }

    /// Ends the stroke that is being painted and makes it one undo step. Returns whether anything changed.
    fn finish_stroke(&mut self) -> bool {
        self.last = None;
        if self.stroke.is_empty() {
            return false;
        }
        let changes = std::mem::take(&mut self.stroke);
        self.push_edit(Edit::Pixels(changes));
        true
    }

    fn push_edit(&mut self, edit: Edit) {
        self.redo_stack.clear();
        self.undo_stack.push(edit);
        self.bump();
        self.trim_history();
    }

    fn trim_history(&mut self) {
        while self.undo_stack.len() > MAX_HISTORY {
            self.undo_stack.remove(0);
        }
        let mut total: usize = self
            .undo_stack
            .iter()
            .chain(self.redo_stack.iter())
            .map(edit_cost)
            .sum();
        while total > HISTORY_BUDGET_BYTES && self.undo_stack.len() > 1 {
            let dropped = self.undo_stack.remove(0);
            total = total.saturating_sub(edit_cost(&dropped));
        }
    }

    /// Swaps in another picture and keeps the brush the same size relative to the cape pixels.
    fn swap_doc(&mut self, other: CapeDoc) -> CapeDoc {
        let old_scale = self.doc.scale;
        let previous = std::mem::replace(&mut self.doc, other);
        self.brush = (self.brush * self.doc.scale / old_scale).max(1);
        previous
    }

    fn replace_doc(&mut self, doc: CapeDoc) {
        self.finish_stroke();
        let previous = self.swap_doc(doc);
        self.push_edit(Edit::Doc(previous));
    }

    fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn undo(&mut self) -> bool {
        self.finish_stroke();
        let Some(edit) = self.undo_stack.pop() else {
            return false;
        };
        match edit {
            Edit::Pixels(changes) => {
                for &(index, old, _) in changes.iter().rev() {
                    self.doc.pixels[index as usize] = old;
                }
                self.redo_stack.push(Edit::Pixels(changes));
            }
            Edit::Doc(before) => {
                let current = self.swap_doc(before);
                self.redo_stack.push(Edit::Doc(current));
            }
        }
        self.bump();
        true
    }

    fn redo(&mut self) -> bool {
        self.finish_stroke();
        let Some(edit) = self.redo_stack.pop() else {
            return false;
        };
        match edit {
            Edit::Pixels(changes) => {
                for &(index, _, new) in changes.iter() {
                    self.doc.pixels[index as usize] = new;
                }
                self.undo_stack.push(Edit::Pixels(changes));
            }
            Edit::Doc(after) => {
                let current = self.swap_doc(after);
                self.undo_stack.push(Edit::Doc(current));
            }
        }
        self.bump();
        true
    }

    fn zoom_at(&mut self, px: f32, py: f32, factor: f32) {
        let (u, v) = self.view.cell_at(px, py);
        let max = max_zoom(self.doc.scale);
        let zoom = (self.view.zoom * factor).clamp(1.0, max);
        self.view.zoom = zoom;
        let (vw, vh) = self.view.size();
        self.view.cx = u - (px / VIEW_W as f32 - 0.5) * vw;
        self.view.cy = v - (py / VIEW_H as f32 - 0.5) * vh;
        self.view.clamp(max);
    }

    fn pan_by(&mut self, dx: f32, dy: f32) {
        let (vw, vh) = self.view.size();
        self.view.cx -= dx / VIEW_W as f32 * vw;
        self.view.cy -= dy / VIEW_H as f32 * vh;
        self.view.clamp(max_zoom(self.doc.scale));
    }

    fn reset_view(&mut self) {
        self.view = View::fit();
    }
}

// ---- drawing the canvas -------------------------------------------------------------------------------------------------

/// Draws the visible part of the cape area as RGBA pixels: faces over a checkerboard, outlines and a pixel grid.
fn render_view(doc: &CapeDoc, view: &View, grid: bool) -> Vec<u8> {
    let k = doc.scale;
    let kf = k as f32;
    let stride = doc.width();
    let (cut_w, cut_h) = (GRID_W * k, GRID_H * k);
    let (vw, vh) = view.size();
    let (u0, v0) = (view.cx - vw / 2.0, view.cy - vh / 2.0);
    let (du, dv) = (vw / OUT_W as f32, vh / OUT_H as f32);
    let pixels_per_cell = OUT_W as f32 / vw;
    let supersample = kf * du >= 1.5;
    let show_grid = grid && pixels_per_cell >= 12.0;

    let at = |u: f32, v: f32| -> u32 {
        let x = ((u * kf) as isize).clamp(0, cut_w as isize - 1) as usize;
        let y = ((v * kf) as isize).clamp(0, cut_h as isize - 1) as usize;
        doc.pixels[y * stride + x]
    };

    let mut out = vec![255u8; OUT_W * OUT_H * 4];
    for oy in 0..OUT_H {
        let v = v0 + (oy as f32 + 0.5) * dv;
        let cell_y = v.floor();
        for ox in 0..OUT_W {
            let u = u0 + (ox as f32 + 0.5) * du;
            let cell_x = u.floor();
            let mut rgb = [22.0f32, 22.0, 26.0];
            if cell_x >= 0.0
                && cell_y >= 0.0
                && (cell_x as usize) < GRID_W
                && (cell_y as usize) < GRID_H
            {
                if let Some((fx, fy, fw, fh)) = face_of(cell_x as usize, cell_y as usize) {
                    rgb = if (ox / 16 + oy / 16) % 2 == 0 {
                        [70.0, 70.0, 78.0]
                    } else {
                        [92.0, 92.0, 100.0]
                    };

                    // The pixel itself, laid over the checkerboard
                    let (mut sum_a, mut sum_r, mut sum_g, mut sum_b, mut samples) =
                        (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
                    let mut add = |value: u32| {
                        let a = (value >> 24) as f32;
                        sum_a += a;
                        sum_r += a * ((value >> 16) & 255) as f32;
                        sum_g += a * ((value >> 8) & 255) as f32;
                        sum_b += a * (value & 255) as f32;
                        samples += 1.0;
                    };
                    if supersample {
                        for (sx, sy) in [
                            (-0.25f32, -0.25f32),
                            (0.25, -0.25),
                            (-0.25, 0.25),
                            (0.25, 0.25),
                        ] {
                            add(at(u + sx * du, v + sy * dv));
                        }
                    } else {
                        add(at(u, v));
                    }
                    if sum_a > 0.0 {
                        let coverage = sum_a / samples / 255.0;
                        let colour = [sum_r / sum_a, sum_g / sum_a, sum_b / sum_a];
                        for channel in 0..3 {
                            rgb[channel] =
                                rgb[channel] * (1.0 - coverage) + colour[channel] * coverage;
                        }
                    }

                    // Face outline, then the cape pixel grid
                    let edge = (u - fx as f32)
                        .min((fx + fw) as f32 - u)
                        .min(v - fy as f32)
                        .min((fy + fh) as f32 - v);
                    // Lines are two picture pixels wide, which is one launcher pixel
                    let mix = if edge < du * 2.0 {
                        0.45
                    } else if show_grid && (u - cell_x < du * 2.0 || v - cell_y < dv * 2.0) {
                        0.13
                    } else {
                        0.0
                    };
                    if mix > 0.0 {
                        for channel in rgb.iter_mut() {
                            *channel = *channel * (1.0 - mix) + 255.0 * mix;
                        }
                    }
                }
            }
            let index = (oy * OUT_W + ox) * 4;
            out[index] = rgb[0] as u8;
            out[index + 1] = rgb[1] as u8;
            out[index + 2] = rgb[2] as u8;
        }
    }
    out
}

/// Sets a state from a background task, ignoring it if the page has been closed in the meantime.
fn try_set<T: 'static>(mut state: State<T>, value: T) {
    if let Some(mut slot) = state.try_write() {
        *slot = value;
    }
}

/// Builds the 3D preview picture in the background. While painting (`live`), very big capes wait until the stroke ends.
fn refresh_preview(
    editor: State<Editor>,
    preview: State<Option<bytes::Bytes>>,
    preview_busy: State<bool>,
    live: bool,
) {
    if *preview_busy.peek() {
        return;
    }
    let (snapshot, version) = {
        let ed = editor.peek();
        if live && ed.doc.pixels.len() > LIVE_PREVIEW_MAX_PIXELS {
            return;
        }
        (ed.doc.clone(), ed.version)
    };
    try_set(preview_busy, true);
    spawn_global(async move {
        let bytes = tokio::task::spawn_blocking(move || preview_png(&snapshot))
            .await
            .ok()
            .flatten();
        if let Some(bytes) = bytes {
            try_set(preview, Some(bytes));
        }
        try_set(preview_busy, false);
        let changed = editor.try_peek().is_some_and(|ed| ed.version != version);
        if changed {
            refresh_preview(editor, preview, preview_busy, false);
        }
    });
}

// ---- saved capes ---------------------------------------------------------------------------------------------------------

fn saved_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("OrangeClient").join("saved-capes")
}

fn list_saved() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(saved_dir())
        .map(|dir| {
            dir.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "png"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

#[derive(Clone, PartialEq)]
struct GalleryEntry {
    username: String,
    updated_at: String,
    preview: PathBuf,
}

fn plain_error(error: String) -> String {
    error.trim_start_matches("AUTH:").trim().to_string()
}

#[derive(PartialEq)]
pub struct Capes;

impl Component for Capes {
    fn render(&self) -> impl IntoElement {
        let editor = use_state(Editor::new);
        let mut color = use_state(|| Color::from_argb(255, 255, 122, 0));
        let mut tool = use_state(|| Tool::Paint);
        let shape = use_state(|| BrushShape::Square);
        let mut grid = use_state(|| true);
        let import_as = use_state(|| ImportAs::Auto);
        let mut dragging = use_state(|| false);
        let mut panning = use_state(|| None::<(f64, f64)>);
        let mut canvas_area = use_state(Area::default);
        let preview_bytes = use_state(|| preview_png(&CapeDoc::template(1)));
        let preview_busy = use_state(|| false);
        let session = use_state(|| None::<OrangeSession>);
        let message = use_state(|| None::<String>);
        let busy = use_state(|| false);
        let gallery = use_state(Vec::<GalleryEntry>::new);
        let mut yaw = use_state(|| 2.64f32);
        let mut zoom = use_state(|| 1.0f32);
        let mut saved = use_state(list_saved);
        let equipped = use_state(|| None::<PathBuf>);

        orange_api::use_auto_session(session, message, busy, |_| {});
        let signed_in = session.read().clone();

        // Painting at a window position
        let apply = move |point: CursorPoint, press: bool| {
            let mut editor = editor;
            let area = canvas_area.peek().to_f64();
            let px = (point.x - area.min_x()) as f32;
            let py = (point.y - area.min_y()) as f32;
            let active = *tool.peek();
            let round = *shape.peek() == BrushShape::Round;
            let paint = pack(*color.peek());
            let mut picked = None;
            {
                let mut ed = editor.write();
                let (u, v) = ed.view.cell_at(px, py);
                let k = ed.doc.scale as f32;
                let (tx, ty) = (u * k, v * k);
                match active {
                    Tool::Paint => ed.drag_to(tx, ty, round, paint, press),
                    Tool::Erase => ed.drag_to(tx, ty, round, 0, press),
                    Tool::Fill => {
                        if press {
                            ed.fill_face(tx, ty, paint);
                        }
                    }
                    Tool::Pick => {
                        if press {
                            picked = ed.pick(tx, ty);
                        }
                    }
                    Tool::Pan => {}
                }
            }
            if let Some(value) = picked {
                let found = unpack(value);
                let (mut color, mut tool) = (color, tool);
                color.set(Color::from_argb(255, found.r(), found.g(), found.b()));
                tool.set(Tool::Paint);
            }
        };

        // ---- Editor canvas ----
        let (can_undo, can_redo, current_scale, brush_size, view_zoom, handle) = {
            let ed = editor.read();
            let pixels = render_view(&ed.doc, &ed.view, *grid.read());
            let handle = ImageHandle::from_rgba(
                OUT_W as u32,
                OUT_H as u32,
                bytes::Bytes::from(pixels),
                skia_safe::AlphaType::Opaque,
            );
            (
                ed.can_undo(),
                ed.can_redo(),
                ed.doc.scale,
                ed.brush,
                ed.view.zoom,
                handle,
            )
        };
        let canvas_picture = match handle {
            Some(handle) => image(handle)
                .width(Size::px(VIEW_W as f32))
                .height(Size::px(VIEW_H as f32))
                .aspect_ratio(AspectRatio::None)
                .sampling_mode(SamplingMode::Bilinear)
                .into_element(),
            None => rect()
                .width(Size::px(VIEW_W as f32))
                .height(Size::px(VIEW_H as f32))
                .into_element(),
        };

        let canvas = rect()
            .width(Size::px(VIEW_W as f32))
            .height(Size::px(VIEW_H as f32))
            .corner_radius(rounded(6.))
            .overflow(Overflow::Clip)
            .cursor(CursorIcon::Pointer)
            .on_sized(move |e: Event<SizedEventData>| canvas_area.set_if_modified(e.area))
            .on_pointer_down(move |e: Event<PointerEventData>| {
                e.stop_propagation();
                e.prevent_default();
                let point = e.global_location();
                let secondary = matches!(
                    e.data().button(),
                    Some(MouseButton::Right) | Some(MouseButton::Middle)
                );
                if secondary || (e.data().is_primary() && *tool.peek() == Tool::Pan) {
                    panning.set(Some((point.x, point.y)));
                    return;
                }
                if !e.data().is_primary() {
                    return;
                }
                dragging.set(true);
                apply(point, true);
                refresh_preview(editor, preview_bytes, preview_busy, true);
            })
            .on_global_pointer_move(move |e: Event<PointerEventData>| {
                let point = e.global_location();
                let last = *panning.peek();
                if let Some((lx, ly)) = last {
                    let mut editor = editor;
                    panning.set(Some((point.x, point.y)));
                    editor
                        .write()
                        .pan_by((point.x - lx) as f32, (point.y - ly) as f32);
                } else if *dragging.peek() {
                    apply(point, false);
                    refresh_preview(editor, preview_bytes, preview_busy, true);
                }
            })
            .on_global_pointer_up(move |_| {
                if panning.peek().is_some() {
                    panning.set(None);
                }
                if *dragging.peek() {
                    dragging.set(false);
                    let mut editor = editor;
                    let changed = editor.write().finish_stroke();
                    if changed {
                        refresh_preview(editor, preview_bytes, preview_busy, false);
                    }
                }
            })
            .on_wheel(move |e: Event<WheelEventData>| {
                e.stop_propagation();
                let mut editor = editor;
                let area = canvas_area.peek().to_f64();
                let px = (e.global_location.x - area.min_x()) as f32;
                let py = (e.global_location.y - area.min_y()) as f32;
                let factor = (e.delta_y as f32 * 0.003).exp();
                editor.write().zoom_at(px, py, factor);
            })
            .child(canvas_picture);

        // ---- Preview: your own skin wearing the cape, seen from behind (drag to rotate) ----
        let account_query = crate::hooks::use_current_account();
        let preview_id =
            crate::hooks::try_default_account(&account_query).map(|account| account.id);
        let preview = rect()
            .width(Size::px(200.))
            .height(Size::px(VIEW_H as f32))
            .center()
            .overflow(Overflow::Clip)
            .corner_radius(rounded(12.))
            .background(colors::component_bg())
            .border(border_all_color(1., colors::component_border()))
            .child(match preview_id {
                Some(id) => PlayerModel::new(id.to_string())
                    .yaw(*yaw.read())
                    .zoom(*zoom.read())
                    .cape(preview_bytes.read().clone())
                    .width(Size::fill())
                    .height(Size::fill())
                    .into_element(),
                None => label()
                    .text("Sign in to see your skin")
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary())
                    .into_element(),
            });

        // ---- Toolbar ----
        let current_tool = *tool.read();
        let tool_button = |text: &'static str, value: Tool| {
            let mut tool = tool;
            Button::new()
                .variant(if current_tool == value {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .size(ButtonSize::Small)
                .on_press(move |_| tool.set(value))
                .text(text)
        };

        let history_icon_color = |enabled: bool| {
            if enabled {
                colors::fg_primary()
            } else {
                colors::fg_secondary().with_a(90)
            }
        };
        let undo_button = {
            let mut editor = editor;
            Button::new()
                .secondary()
                .icon()
                .enabled(can_undo)
                .tooltip("Undo the last change (Ctrl+Z)")
                .tooltip_placement(TooltipPlacement::Top)
                .on_press(move |_| {
                    let changed = editor.write().undo();
                    if changed {
                        refresh_preview(editor, preview_bytes, preview_busy, false);
                    }
                })
                .child(
                    Icon::new(IconType::ArrowLeft)
                        .size(14.)
                        .color(history_icon_color(can_undo)),
                )
        };
        let redo_button = {
            let mut editor = editor;
            Button::new()
                .secondary()
                .icon()
                .enabled(can_redo)
                .tooltip("Bring back what you undid (Ctrl+Y)")
                .tooltip_placement(TooltipPlacement::Top)
                .on_press(move |_| {
                    let changed = editor.write().redo();
                    if changed {
                        refresh_preview(editor, preview_bytes, preview_busy, false);
                    }
                })
                .child(
                    Icon::new(IconType::ArrowRight)
                        .size(14.)
                        .color(history_icon_color(can_redo)),
                )
        };

        let brush_minus = {
            let mut editor = editor;
            Button::new()
                .secondary()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    let mut ed = editor.write();
                    let next = step_brush(ed.brush, ed.doc.scale, false);
                    ed.brush = next;
                })
                .text("−")
        };
        let brush_plus = {
            let mut editor = editor;
            Button::new()
                .secondary()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    let mut ed = editor.write();
                    let next = step_brush(ed.brush, ed.doc.scale, true);
                    ed.brush = next;
                })
                .text("+")
        };
        let shape_button = |text: &'static str, value: BrushShape| {
            let current = *shape.read();
            let mut shape = shape;
            Button::new()
                .variant(if current == value {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .size(ButtonSize::Small)
                .on_press(move |_| shape.set(value))
                .text(text)
        };
        let grid_button = {
            let on = *grid.read();
            Button::new()
                .variant(if on {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    let next = !*grid.peek();
                    grid.set(next);
                })
                .text("Grid")
        };

        let swatches = [
            (255u8, 122u8, 0u8),
            (255, 160, 64),
            (200, 90, 0),
            (255, 255, 255),
            (30, 30, 30),
            (230, 60, 60),
            (60, 170, 90),
            (60, 120, 230),
            (150, 80, 220),
            (255, 214, 60),
        ];
        let mut palette = rect().horizontal().spacing(5.);
        for (r, g, b) in swatches {
            let swatch = Color::from_argb(255, r, g, b);
            let mut color = color;
            let mut tool = tool;
            palette = palette.child(
                rect()
                    .width(Size::px(24.))
                    .height(Size::px(24.))
                    .corner_radius(rounded(6.))
                    .background(swatch)
                    .border(
                        Border::new()
                            .fill(colors::component_border())
                            .width(1.)
                            .alignment(BorderAlignment::Inner),
                    )
                    .cursor(CursorIcon::Pointer)
                    .on_press(move |_| {
                        color.set(swatch);
                        if matches!(*tool.peek(), Tool::Erase | Tool::Pick | Tool::Pan) {
                            tool.set(Tool::Paint);
                        }
                    }),
            );
        }

        // Detail level (resolution) of the cape
        let mut detail_row = rect()
            .horizontal()
            .spacing(6.)
            .cross_align(Alignment::Center)
            .child(
                label()
                    .text("Detail")
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary()),
            );
        for step in DETAIL_STEPS {
            let mut editor = editor;
            detail_row = detail_row.child(
                Button::new()
                    .variant(if current_scale == step {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    })
                    .size(ButtonSize::Small)
                    .on_press(move |_| {
                        {
                            let mut ed = editor.write();
                            if ed.doc.scale != step {
                                let next = ed.doc.rescaled(step);
                                ed.replace_doc(next);
                            }
                        }
                        refresh_preview(editor, preview_bytes, preview_busy, false);
                    })
                    .text(format!("{step}×")),
            );
        }
        let detail_info = format!(
            "File {}×{} px · cape area {}×{} px (a cape needs at least 22×17 · 16× = 352×272 like a typical HD cape)",
            BASE_W * current_scale,
            BASE_H * current_scale,
            GRID_W * current_scale,
            GRID_H * current_scale
        );

        // Open a picture into the editor
        let open_file = {
            let mut editor = editor;
            let message = message;
            Button::new()
                .secondary()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    let wanted = import_as.peek().layout();
                    spawn_global(async move {
                        let Some(handle) = rfd::AsyncFileDialog::new()
                            .set_title("Choose a cape picture")
                            .add_filter("Images", &["png", "jpg", "jpeg"])
                            .pick_file()
                            .await
                        else {
                            return;
                        };
                        let Ok(bytes) = tokio::fs::read(handle.path()).await else {
                            try_set(message, Some("Could not read that file.".to_string()));
                            return;
                        };
                        try_set(message, Some("Opening the picture…".to_string()));
                        let converted = tokio::task::spawn_blocking(move || {
                            let decoded = decode_image(&bytes)?;
                            import_cape(&decoded, wanted)
                        })
                        .await
                        .unwrap_or_else(|_| Err("Could not open that picture.".to_string()));
                        match converted {
                            Ok((doc, text)) => {
                                if let Some(mut ed) = editor.try_write() {
                                    ed.replace_doc(doc);
                                    ed.reset_view();
                                }
                                try_set(message, Some(text));
                                refresh_preview(editor, preview_bytes, preview_busy, false);
                            }
                            Err(error) => try_set(message, Some(error)),
                        }
                    });
                })
                .text("Open image…")
        };

        let reset = {
            let mut editor = editor;
            Button::new()
                .ghost()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    {
                        let mut ed = editor.write();
                        let template = CapeDoc::template(ed.doc.scale);
                        ed.replace_doc(template);
                    }
                    refresh_preview(editor, preview_bytes, preview_busy, false);
                })
                .text("Reset template")
        };
        let clear = {
            let mut editor = editor;
            Button::new()
                .ghost()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    {
                        let mut ed = editor.write();
                        let blank = CapeDoc::blank(ed.doc.scale);
                        ed.replace_doc(blank);
                    }
                    refresh_preview(editor, preview_bytes, preview_busy, false);
                })
                .text("Clear")
        };

        let zoom_controls = {
            let mut editor_in = editor;
            let mut editor_out = editor;
            let mut editor_fit = editor;
            rect()
                .horizontal()
                .spacing(6.)
                .cross_align(Alignment::Center)
                .child(
                    Button::new()
                        .secondary()
                        .size(ButtonSize::Small)
                        .on_press(move |_| {
                            editor_out.write().zoom_at(
                                VIEW_W as f32 / 2.0,
                                VIEW_H as f32 / 2.0,
                                1.0 / 1.5,
                            )
                        })
                        .text("Zoom −"),
                )
                .child(
                    Button::new()
                        .secondary()
                        .size(ButtonSize::Small)
                        .on_press(move |_| {
                            editor_in
                                .write()
                                .zoom_at(VIEW_W as f32 / 2.0, VIEW_H as f32 / 2.0, 1.5)
                        })
                        .text("Zoom +"),
                )
                .child(
                    Button::new()
                        .secondary()
                        .size(ButtonSize::Small)
                        .on_press(move |_| editor_fit.write().reset_view())
                        .text("Fit"),
                )
                .child(
                    label()
                        .text(format!("{:.1}×", view_zoom))
                        .font_size(text_size(11.))
                        .color(colors::fg_secondary()),
                )
        };

        // Publish
        let publish = {
            let session = signed_in.clone();
            let message = message;
            let busy = busy;
            Button::new()
                .primary()
                .size(ButtonSize::Large)
                .disabled(session.is_none() || *busy.read())
                .on_press(move |_| {
                    let Some(active) = session.clone() else { return };
                    let snapshot = editor.peek().doc.clone();
                    spawn_global(async move {
                        try_set(busy, true);
                        try_set(message, Some("Preparing your cape…".to_string()));
                        let result = async {
                            let original = snapshot.scale;
                            let (png, used) = tokio::task::spawn_blocking(move || encode_within_limit(&snapshot))
                                .await
                                .map_err(|_| "Could not prepare the cape.".to_string())??;
                            orange_api::publish_cape(&active.access_token, png, false).await?;
                            Ok::<(usize, usize), String>((original, used))
                        }
                        .await;
                        match result {
                            Ok((original, used)) if used < original => try_set(message, Some(format!(
                                "Cape published at detail {used}× (it was reduced from {original}× to fit the 16 MiB limit). Other Orange Client players will see it in game."
                            ))),
                            Ok(_) => try_set(message, Some("Cape published! Other Orange Client players will see it in game.".to_string())),
                            Err(error) => try_set(message, Some(plain_error(error))),
                        }
                        try_set(busy, false);
                    });
                })
                .text("Publish cape")
        };

        let use_button = {
            let session = signed_in.clone();
            let message = message;
            let busy = busy;
            Button::new()
                .secondary()
                .size(ButtonSize::Large)
                .disabled(session.is_none() || *busy.read())
                .on_press(move |_| {
                    let Some(active) = session.clone() else { return };
                    let snapshot = editor.peek().doc.clone();
                    spawn_global(async move {
                        try_set(busy, true);
                        try_set(message, Some("Preparing your cape…".to_string()));
                        let result = async {
                            let original = snapshot.scale;
                            let (png, used) = tokio::task::spawn_blocking(move || encode_within_limit(&snapshot))
                                .await
                                .map_err(|_| "Could not prepare the cape.".to_string())??;
                            orange_api::publish_cape(&active.access_token, png, true).await?;
                            Ok::<(usize, usize), String>((original, used))
                        }
                        .await;
                        match result {
                            Ok((original, used)) if used < original => try_set(message, Some(format!(
                                "Cape is now in use at detail {used}× (reduced from {original}× to fit the 16 MiB limit; not published to the community list)."
                            ))),
                            Ok(_) => try_set(message, Some("Cape is now in use (not published to the community list).".to_string())),
                            Err(error) => try_set(message, Some(plain_error(error))),
                        }
                        try_set(busy, false);
                    });
                })
                .text("Use")
        };

        let save_button = {
            let message = message;
            Button::new()
                .secondary()
                .size(ButtonSize::Large)
                .on_press(move |_| {
                    let snapshot = editor.peek().doc.clone();
                    spawn_global(async move {
                        let written = tokio::task::spawn_blocking(move || -> Result<(), String> {
                            let png = encode_png(&snapshot)?;
                            let dir = saved_dir();
                            let stamp = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            std::fs::create_dir_all(&dir)
                                .and_then(|_| {
                                    std::fs::write(dir.join(format!("cape-{stamp}.png")), png)
                                })
                                .map_err(|_| {
                                    "Could not save the cape on this computer.".to_string()
                                })
                        })
                        .await
                        .unwrap_or_else(|_| {
                            Err("Could not save the cape on this computer.".to_string())
                        });
                        match written {
                            Ok(()) => {
                                try_set(saved, list_saved());
                                try_set(
                                    message,
                                    Some(
                                        "Cape saved — find it under Saved capes below.".to_string(),
                                    ),
                                );
                            }
                            Err(error) => try_set(message, Some(error)),
                        }
                    });
                })
                .text("Save")
        };

        let remove = {
            let session = signed_in.clone();
            let message = message;
            Button::new()
                .danger()
                .size(ButtonSize::Small)
                .disabled(session.is_none())
                .on_press(move |_| {
                    let Some(active) = session.clone() else {
                        return;
                    };
                    spawn_global(async move {
                        match orange_api::delete_cape(&active.access_token).await {
                            Ok(()) => try_set(message, Some("Your cape was removed.".to_string())),
                            Err(error) => try_set(message, Some(error)),
                        }
                    });
                })
                .text("Remove my cape")
        };

        // Community gallery
        let refresh = {
            let gallery = gallery;
            let message = message;
            let own = signed_in.as_ref().and_then(|s| s.minecraft_account_id);
            Button::new()
                .secondary()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    spawn_global(async move {
                        match orange_api::community_capes().await {
                            Ok(capes) => {
                                let cache = std::env::temp_dir()
                                    .join("OrangeClient")
                                    .join("community-capes");
                                let mut entries = Vec::new();
                                if tokio::fs::create_dir_all(&cache).await.is_ok() {
                                    for cape in capes
                                        .into_iter()
                                        .filter(|c| Some(c.minecraft_uuid) != own)
                                        .take(12)
                                    {
                                        if let Ok(bytes) =
                                            orange_api::download_cape_texture(&cape.texture_url)
                                                .await
                                        {
                                            let path = cache.join(format!(
                                                "{}.png",
                                                cape.minecraft_uuid.simple()
                                            ));
                                            // Very big capes are shrunk for the list (off the UI thread)
                                            let Ok(small) =
                                                tokio::task::spawn_blocking(move || {
                                                    gallery_copy(&bytes).unwrap_or(bytes)
                                                })
                                                .await
                                            else {
                                                continue;
                                            };
                                            if tokio::fs::write(&path, small).await.is_ok() {
                                                entries.push(GalleryEntry {
                                                    username: cape.username,
                                                    updated_at: cape.updated_at,
                                                    preview: path,
                                                });
                                            }
                                        }
                                    }
                                }
                                try_set(gallery, entries);
                            }
                            Err(error) => try_set(message, Some(error)),
                        }
                    });
                })
                .text("Show community capes")
        };

        let mut community = rect().vertical().width(Size::fill()).spacing(6.);
        for cape in gallery.read().clone() {
            community = community.child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .padding(Gaps::new_symmetric(6., 8.))
                    .spacing(10.)
                    .cross_align(Alignment::Center)
                    .corner_radius(rounded(8.))
                    .background(colors::component_bg())
                    .child(
                        rect()
                            .width(Size::px(68.))
                            .height(Size::px(34.))
                            .overflow(Overflow::Clip)
                            .child(LocalImage::new(cape.preview.clone(), 128, false).picked(true)),
                    )
                    .child(
                        label()
                            .text(format!("{} · {}", cape.username, cape.updated_at))
                            .font_size(text_size(11.))
                            .color(colors::fg_secondary()),
                    ),
            );
        }

        let mut saved_list = rect().horizontal().width(Size::fill()).spacing(12.);
        for path in saved.read().clone() {
            let is_on = equipped.read().as_ref() == Some(&path);
            let equip = {
                let path = path.clone();
                let session = signed_in.clone();
                let message = message;
                Button::new()
                    .secondary()
                    .size(ButtonSize::Small)
                    .disabled(session.is_none())
                    .on_press(move |_| {
                        let Some(active) = session.clone() else {
                            return;
                        };
                        let path = path.clone();
                        spawn_global(async move {
                            let result = if is_on {
                                orange_api::delete_cape(&active.access_token).await
                            } else {
                                match tokio::fs::read(&path).await {
                                    Ok(png) => {
                                        orange_api::publish_cape(&active.access_token, png, true)
                                            .await
                                    }
                                    Err(_) => Err("Could not read the saved cape.".to_string()),
                                }
                            };
                            match result {
                                Ok(()) => {
                                    try_set(equipped, if is_on { None } else { Some(path) });
                                    try_set(
                                        message,
                                        Some(if is_on {
                                            "Cape unequipped.".to_string()
                                        } else {
                                            "Cape equipped.".to_string()
                                        }),
                                    );
                                }
                                Err(error) => try_set(message, Some(plain_error(error))),
                            }
                        });
                    })
                    .text(if is_on { "Unequip" } else { "Equip" })
            };
            let delete = {
                let path = path.clone();
                Button::new()
                    .danger()
                    .size(ButtonSize::Small)
                    .on_press(move |_| {
                        let _ = std::fs::remove_file(&path);
                        saved.set(list_saved());
                    })
                    .text("Delete")
            };
            saved_list = saved_list.child(
                rect()
                    .vertical()
                    .spacing(6.)
                    .padding(8.)
                    .corner_radius(rounded(10.))
                    .background(colors::component_bg())
                    .child(
                        rect()
                            .width(Size::px(136.))
                            .height(Size::px(68.))
                            .overflow(Overflow::Clip)
                            .child(LocalImage::new(path.clone(), 256, false).picked(true)),
                    )
                    .child(rect().horizontal().spacing(6.).child(equip).child(delete)),
            );
        }

        let status_text = if signed_in.is_some() {
            "Signed in with your Microsoft account".to_string()
        } else if *busy.read() {
            "Signing in with your Microsoft account…".to_string()
        } else {
            "Sign in with a Microsoft Minecraft account in the launcher to publish.".to_string()
        };

        let import_options =
            SegmentedControl::new(import_as)
                .height(32.)
                .segment(
                    Segment::new(ImportAs::Auto)
                        .label("Auto")
                        .tooltip("Recognise the picture by its proportions"),
                )
                .segment(
                    Segment::new(ImportAs::Atlas)
                        .label("Full 64×32")
                        .tooltip("The whole cape file (64×32, or any HD multiple of it)"),
                )
                .segment(
                    Segment::new(ImportAs::Cutout)
                        .label("Cut-out 22×17")
                        .tooltip("Only the cape area (22×17, for example 352×272)"),
                )
                .segment(
                    Segment::new(ImportAs::OptiFine)
                        .label("OptiFine 46×22")
                        .tooltip("An OptiFine cape with elytra part (46×22 or an HD multiple)"),
                )
                .segment(Segment::new(ImportAs::Front).label("Front only").tooltip(
                    "One picture for the back of the cape; the rest is filled in for you",
                ));

        let mut body = rect()
            .vertical()
            .width(Size::fill())
            .padding(Gaps::new(0., 40., 40., 12.))
            .spacing(14.)
            .child(
                label()
                    .text("Custom Capes")
                    .font_size(text_size(24.))
                    .font_weight(FontWeight::BOLD)
                    .color(colors::fg_primary()),
            )
            .child(
                label()
                    .text("Paint your own cape or open a picture in any cape shape and any size, up to 8192×4096. Other Orange Client players see it in game.")
                    .font_size(text_size(12.))
                    .color(colors::fg_secondary()),
            )
            .child(
                label()
                    .text(status_text)
                    .font_size(text_size(11.))
                    .color(if signed_in.is_some() { colors::success() } else { colors::fg_secondary() }),
            )
            .child(
                rect()
                    .horizontal()
                    .spacing(8.)
                    .cross_align(Alignment::Center)
                    .child(undo_button)
                    .child(redo_button)
                    .child(tool_button("Paint", Tool::Paint))
                    .child(tool_button("Erase", Tool::Erase))
                    .child(tool_button("Fill face", Tool::Fill))
                    .child(tool_button("Pick color", Tool::Pick))
                    .child(tool_button("Move view", Tool::Pan)),
            )
            .child(
                rect()
                    .horizontal()
                    .spacing(8.)
                    .cross_align(Alignment::Center)
                    .child(label().text("Brush").font_size(text_size(11.)).color(colors::fg_secondary()))
                    .child(brush_minus)
                    .child(label().text(format!("{brush_size} px")).font_size(text_size(11.)).color(colors::fg_primary()))
                    .child(brush_plus)
                    .child(shape_button("Square", BrushShape::Square))
                    .child(shape_button("Round", BrushShape::Round))
                    .child(grid_button)
                    .child(ColorPicker::new(*color.read(), move |value: Color| {
                        color.set(Color::from_argb(255, value.r(), value.g(), value.b()));
                        if matches!(*tool.peek(), Tool::Erase | Tool::Pick | Tool::Pan) {
                            tool.set(Tool::Paint);
                        }
                    })),
            )
            .child(palette)
            .child(detail_row)
            .child(label().text(detail_info).font_size(text_size(10.)).color(colors::fg_secondary()))
            .child(
                rect()
                    .horizontal()
                    .spacing(24.)
                    .child(
                        rect()
                            .vertical()
                            .spacing(6.)
                            .child(canvas)
                            .child(zoom_controls),
                    )
                    .child(
                        rect()
                            .vertical()
                            .spacing(6.)
                            .child(
                                label()
                                    .text("Preview with your skin · drag to rotate")
                                    .font_size(text_size(11.))
                                    .color(colors::fg_secondary()),
                            )
                            .child(preview)
                            .child(
                                rect()
                                    .horizontal()
                                    .spacing(6.)
                                    .child(
                                        Button::new()
                                            .secondary()
                                            .size(ButtonSize::Small)
                                            .on_press(move |_| yaw.set(0.5))
                                            .text("◀ Front"),
                                    )
                                    .child(
                                        Button::new()
                                            .secondary()
                                            .size(ButtonSize::Small)
                                            .on_press(move |_| yaw.set(2.64))
                                            .text("Back ▶"),
                                    )
                                    .child(
                                        Button::new()
                                            .secondary()
                                            .size(ButtonSize::Small)
                                            .on_press(move |_| { let next = (*zoom.peek() + 0.25).min(2.5); zoom.set(next); })
                                            .text("Zoom +"),
                                    )
                                    .child(
                                        Button::new()
                                            .secondary()
                                            .size(ButtonSize::Small)
                                            .on_press(move |_| { let next = (*zoom.peek() - 0.25).max(0.6); zoom.set(next); })
                                            .text("Zoom −"),
                                    ),
                            ),
                    ),
            )
            .child(
                label()
                    .text("Mouse wheel: zoom · right mouse button or Move view: move the picture · Ctrl+Z / Ctrl+Y: undo / redo. The outside face (x 1–10) is what players see on your back.")
                    .font_size(text_size(10.))
                    .color(colors::fg_secondary()),
            )
            .child(
                rect()
                    .horizontal()
                    .spacing(8.)
                    .cross_align(Alignment::Center)
                    .child(open_file)
                    .child(reset)
                    .child(clear),
            )
            .child(
                rect()
                    .horizontal()
                    .spacing(8.)
                    .cross_align(Alignment::Center)
                    .child(
                        label()
                            .text("The picture is a")
                            .font_size(text_size(11.))
                            .color(colors::fg_secondary()),
                    )
                    .child(import_options),
            )
            .child(rect().horizontal().spacing(10.).cross_align(Alignment::Center).child(publish).child(use_button).child(save_button).child(remove));

        if let Some(text) = message.read().clone() {
            body = body.child(
                rect()
                    .width(Size::fill())
                    .padding(Gaps::new_symmetric(8., 10.))
                    .corner_radius(rounded(8.))
                    .background(colors::component_bg())
                    .child(
                        label()
                            .text(text)
                            .font_size(text_size(11.))
                            .color(colors::fg_secondary()),
                    ),
            );
        }

        body = body
            .child(
                label()
                    .text("Community capes")
                    .font_size(text_size(14.))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .color(colors::fg_primary()),
            )
            .child(refresh)
            .child(community)
            .child(
                label()
                    .text("Saved capes")
                    .font_size(text_size(14.))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .color(colors::fg_primary()),
            )
            .child(saved_list);

        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .overflow(Overflow::Clip)
            .on_global_key_down(move |e: Event<KeyboardEventData>| {
                if !(e.modifiers.contains(Modifiers::CONTROL)
                    || e.modifiers.contains(Modifiers::META))
                {
                    return;
                }
                let Key::Character(text) = &e.key else { return };
                let shift = e.modifiers.contains(Modifiers::SHIFT);
                let mut editor = editor;
                let changed = match text.to_lowercase().as_str() {
                    "z" if shift => editor.write().redo(),
                    "z" => editor.write().undo(),
                    "y" => editor.write().redo(),
                    _ => false,
                };
                if changed {
                    refresh_preview(editor, preview_bytes, preview_busy, false);
                }
            })
            .child(
                ScrollArea::new()
                    .width(Size::fill())
                    .height(Size::fill())
                    .child(body),
            )
    }
}
