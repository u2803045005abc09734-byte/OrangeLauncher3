use std::path::PathBuf;

use freya::prelude::*;

use crate::components::{Button, ButtonSize, ButtonVariant, ColorPicker, LocalImage, PlayerModel, ScrollArea};
use crate::orange_api::{self, OrangeSession};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;

// Minecraft cape texture: 64x32 PNG. Only the top-left 22x17 area is used by the game.
const BASE_W: usize = 64;
const BASE_H: usize = 32;
const GRID_W: usize = 22;
const GRID_H: usize = 17;
/// Largest scale that can be painted by hand (1 = 64x32, 2 = 128x64). Bigger HD images can be uploaded.
const MAX_PAINT_SCALE: usize = 2;
const CANVAS_W: f32 = 440.;

fn cell_size(scale: usize) -> f32 {
    CANVAS_W / (GRID_W * scale) as f32
}

type Pixels = Vec<u32>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Paint,
    Erase,
    Fill,
}

/// The six faces of a cape inside the texture: (x, y, width, height).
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

fn pack(color: Color) -> u32 {
    ((color.a() as u32) << 24) | ((color.r() as u32) << 16) | ((color.g() as u32) << 8) | color.b() as u32
}

fn unpack(value: u32) -> Color {
    Color::from_argb((value >> 24) as u8, (value >> 16) as u8, (value >> 8) as u8, value as u8)
}

fn face_rect(x: usize, y: usize, scale: usize) -> Option<(usize, usize, usize, usize)> {
    let (fx, fy, fw, fh) = face_of(x / scale, y / scale)?;
    Some((fx * scale, fy * scale, fw * scale, fh * scale))
}

/// Template colours follow Mojang's cape template: every face has its own colour.
fn template(scale: usize) -> Pixels {
    let tex_w = BASE_W * scale;
    let mut pixels = vec![0u32; tex_w * BASE_H * scale];
    let colors = [
        pack(Color::from_argb(255, 86, 168, 78)),  // outside: green
        pack(Color::from_argb(255, 201, 74, 74)),  // inside: red
        pack(Color::from_argb(255, 74, 120, 214)), // top: blue
        pack(Color::from_argb(255, 225, 205, 80)), // bottom: yellow
        pack(Color::from_argb(255, 150, 84, 205)), // right edge: purple
        pack(Color::from_argb(255, 72, 190, 205)), // left edge: cyan
    ];
    for y in 0..GRID_H * scale {
        for x in 0..GRID_W * scale {
            if let Some(index) = FACES
                .iter()
                .position(|&(fx, fy, fw, fh)| {
                    let (bx, by) = (x / scale, y / scale);
                    bx >= fx && bx < fx + fw && by >= fy && by < fy + fh
                })
            {
                pixels[y * tex_w + x] = colors[index];
            }
        }
    }
    pixels
}

/// Nearest-neighbour conversion between the paintable scales.
fn rescale(pixels: &[u32], from: usize, to: usize) -> Pixels {
    let (from_w, to_w) = (BASE_W * from, BASE_W * to);
    let mut out = vec![0u32; to_w * BASE_H * to];
    for y in 0..BASE_H * to {
        for x in 0..to_w {
            out[y * to_w + x] = pixels[(y * from / to) * from_w + (x * from / to)];
        }
    }
    out
}

fn encode_png(pixels: &[u32], scale: usize) -> Result<Vec<u8>, String> {
    let tex_w = BASE_W * scale;
    let mut image = image::RgbaImage::new(tex_w as u32, (BASE_H * scale) as u32);
    for (index, value) in pixels.iter().enumerate() {
        image.put_pixel(
            (index % tex_w) as u32,
            (index / tex_w) as u32,
            image::Rgba([(value >> 16) as u8, (value >> 8) as u8, *value as u8, (value >> 24) as u8]),
        );
    }
    let mut out = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|_| "Could not create the PNG.".to_string())?;
    Ok(out)
}

/// Accepts 64x32 and HD multiples (128x64, 256x128, ... up to 1024x512), at most 1 MiB.
fn decode_png(bytes: &[u8]) -> Result<(Pixels, usize), String> {
    if bytes.len() > 1024 * 1024 {
        return Err("Cape PNG must be 1 MiB or smaller.".to_string());
    }
    let decoded = image::load_from_memory(bytes).map_err(|_| "That file is not a valid PNG image.".to_string())?;
    let (w, h) = (decoded.width() as usize, decoded.height() as usize);
    if w < 64 || w > 1024 || w % 64 != 0 || h != w / 2 {
        return Err("Cape images must be 64×32 or an HD multiple of it (128×64, 256×128 …).".to_string());
    }
    let rgba = decoded.to_rgba8();
    let pixels = rgba
        .pixels()
        .map(|p| ((p[3] as u32) << 24) | ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32)
        .collect();
    Ok((pixels, w / 64))
}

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

#[derive(PartialEq)]
pub struct Capes;

impl Component for Capes {
    fn render(&self) -> impl IntoElement {
        let mut pixels = use_state(|| template(1));
        let mut scale = use_state(|| 1usize);
        let mut color = use_state(|| Color::from_argb(255, 255, 122, 0));
        let mut tool = use_state(|| Tool::Paint);
        let mut dragging = use_state(|| false);
        let mut canvas_area = use_state(Area::default);
        let session = use_state(|| None::<OrangeSession>);
        let mut message = use_state(|| None::<String>);
        let mut busy = use_state(|| false);
        let mut gallery = use_state(Vec::<GalleryEntry>::new);
        let mut yaw = use_state(|| 2.64f32);
        let mut zoom = use_state(|| 1.0f32);
        let mut saved = use_state(list_saved);
        let mut equipped = use_state(|| None::<PathBuf>);

        orange_api::use_auto_session(session, message, busy, |_| {});
        let signed_in = session.read().clone();

        // Painting at a window position
        let paint_at = move |point: CursorPoint, press: bool| {
            let mut pixels = pixels;
            let s = *scale.peek();
            if s > MAX_PAINT_SCALE {
                return;
            }
            let tex_w = BASE_W * s;
            let cell = cell_size(s) as f64;
            let area = canvas_area.read().to_f64();
            let fx = (point.x - area.min_x()) / cell;
            let fy = (point.y - area.min_y()) / cell;
            if fx < 0. || fy < 0. {
                return;
            }
            let (x, y) = (fx as usize, fy as usize);
            if x >= GRID_W * s || y >= GRID_H * s {
                return;
            }
            let Some((face_x, face_y, face_w, face_h)) = face_rect(x, y, s) else { return };
            let value = match *tool.peek() {
                Tool::Erase => 0,
                _ => pack(*color.peek()),
            };
            let mut next = pixels.peek().clone();
            if *tool.peek() == Tool::Fill {
                if !press {
                    return;
                }
                for yy in face_y..face_y + face_h {
                    for xx in face_x..face_x + face_w {
                        next[yy * tex_w + xx] = value;
                    }
                }
            } else {
                if next[y * tex_w + x] == value {
                    return;
                }
                next[y * tex_w + x] = value;
            }
            pixels.set(next);
        };

        // ---- Editor canvas ----
        let current_pixels = pixels.read().clone();
        let current_scale = *scale.read();
        let editable = current_scale <= MAX_PAINT_SCALE;
        let cell = cell_size(current_scale);
        let tex_w = BASE_W * current_scale;
        let canvas_h = cell * (GRID_H * current_scale) as f32;
        let mut rows = rect().vertical();
        if editable {
            for y in 0..GRID_H * current_scale {
                let mut row = rect().horizontal();
                for x in 0..GRID_W * current_scale {
                    let background = if face_rect(x, y, current_scale).is_some() {
                        let value = current_pixels[y * tex_w + x];
                        if value >> 24 == 0 {
                            if (x + y) % 2 == 0 {
                                Color::from_argb(255, 70, 70, 78)
                            } else {
                                Color::from_argb(255, 92, 92, 100)
                            }
                        } else {
                            unpack(value)
                        }
                    } else {
                        Color::from_argb(255, 22, 22, 26)
                    };
                    row = row.child(rect().width(Size::px(cell)).height(Size::px(cell)).background(background));
                }
                rows = rows.child(row);
            }
        } else {
            rows = rows.child(
                rect()
                    .width(Size::px(CANVAS_W))
                    .height(Size::px(canvas_h))
                    .center()
                    .padding(Gaps::new_all(16.))
                    .child(
                        label()
                            .text(format!(
                                "HD cape loaded ({}×{}). It is too detailed to paint here — check the preview and press Publish, or upload another PNG.",
                                tex_w,
                                BASE_H * current_scale
                            ))
                            .font_size(text_size(12.))
                            .color(colors::fg_secondary()),
                    ),
            );
        }

        let canvas = rect()
            .width(Size::px(CANVAS_W))
            .height(Size::px(canvas_h))
            .corner_radius(rounded(6.))
            .overflow(Overflow::Clip)
            .cursor(CursorIcon::Pointer)
            .on_sized(move |e: Event<SizedEventData>| canvas_area.set_if_modified(e.area))
            .on_pointer_down(move |e: Event<PointerEventData>| {
                if !e.data().is_primary() {
                    return;
                }
                dragging.set(true);
                paint_at(e.global_location(), true);
                e.stop_propagation();
                e.prevent_default();
            })
            .on_global_pointer_move(move |e: Event<PointerEventData>| {
                if *dragging.peek() {
                    paint_at(e.global_location(), false);
                }
            })
            .on_global_pointer_up(move |_| dragging.set_if_modified(false))
            .child(rows);

        // ---- Preview: your own skin wearing the cape, seen from behind (drag to rotate) ----
        let account_query = crate::hooks::use_current_account();
        let preview_id = crate::hooks::try_default_account(&account_query).map(|account| account.id);
        let cape_bytes = encode_png(&current_pixels, current_scale).ok().map(bytes::Bytes::from);
        let preview = rect()
            .width(Size::px(200.))
            .height(Size::px(canvas_h))
            .center()
            .overflow(Overflow::Clip)
            .corner_radius(rounded(12.))
            .background(colors::component_bg())
            .border(border_all_color(1., colors::component_border()))
            .child(match preview_id {
                Some(id) => PlayerModel::new(id.to_string())
                    .yaw(*yaw.read())
                    .zoom(*zoom.read())
                    .cape(cape_bytes)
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
                .variant(if current_tool == value { ButtonVariant::Primary } else { ButtonVariant::Secondary })
                .size(ButtonSize::Small)
                .on_press(move |_| tool.set(value))
                .text(text)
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
                    .border(Border::new().fill(colors::component_border()).width(1.).alignment(BorderAlignment::Inner))
                    .cursor(CursorIcon::Pointer)
                    .on_press(move |_| {
                        color.set(swatch);
                        if *tool.peek() == Tool::Erase {
                            tool.set(Tool::Paint);
                        }
                    }),
            );
        }

        // Open a PNG file into the editor
        let open_file = {
            let mut pixels = pixels;
            let mut scale = scale;
            let mut message = message;
            Button::new()
                .secondary()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    spawn_global(async move {
                        if let Some(handle) = rfd::AsyncFileDialog::new()
                            .set_title("Choose a cape PNG (64×32 or HD)")
                            .add_filter("PNG image", &["png"])
                            .pick_file()
                            .await
                        {
                            match tokio::fs::read(handle.path()).await {
                                Ok(bytes) => match decode_png(&bytes) {
                                    Ok((loaded, loaded_scale)) => {
                                        scale.set(loaded_scale);
                                        pixels.set(loaded);
                                        message.set(Some("PNG loaded. Edit it or press Publish.".to_string()));
                                    }
                                    Err(error) => message.set(Some(error)),
                                },
                                Err(_) => message.set(Some("Could not read that file.".to_string())),
                            }
                        }
                    });
                })
                .text("Upload PNG…")
        };

        let reset = {
            let mut pixels = pixels;
            Button::new()
                .ghost()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    let s = (*scale.peek()).min(MAX_PAINT_SCALE);
                    scale.set(s);
                    pixels.set(template(s));
                })
                .text("Reset template")
        };
        let clear = {
            let mut pixels = pixels;
            Button::new()
                .ghost()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    let s = (*scale.peek()).min(MAX_PAINT_SCALE);
                    scale.set(s);
                    pixels.set(vec![0u32; BASE_W * s * BASE_H * s]);
                })
                .text("Clear")
        };
        let resolution_button = |text: &'static str, target: usize| {
            let mut pixels = pixels;
            let mut scale = scale;
            Button::new()
                .variant(if current_scale == target { ButtonVariant::Primary } else { ButtonVariant::Secondary })
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    let from = *scale.peek();
                    if from == target {
                        return;
                    }
                    if from <= MAX_PAINT_SCALE {
                        let converted = rescale(&pixels.peek(), from, target);
                        pixels.set(converted);
                    } else {
                        pixels.set(template(target));
                    }
                    scale.set(target);
                })
                .text(text)
        };

        // Publish
        let publish = {
            let session = signed_in.clone();
            let mut message = message;
            let mut busy = busy;
            Button::new()
                .primary()
                .size(ButtonSize::Large)
                .disabled(session.is_none() || *busy.read())
                .on_press(move |_| {
                    let Some(active) = session.clone() else { return };
                    let data = pixels.peek().clone();
                    let publish_scale = *scale.peek();
                    spawn_global(async move {
                        busy.set(true);
                        let result = async {
                            let png = encode_png(&data, publish_scale)?;
                            orange_api::publish_cape(&active.access_token, png, false).await
                        }
                        .await;
                        match result {
                            Ok(()) => message.set(Some("Cape published! Other Orange Client players will see it in game.".to_string())),
                            Err(error) => message.set(Some(error.trim_start_matches("AUTH:").trim().to_string())),
                        }
                        busy.set(false);
                    });
                })
                .text("Publish cape")
        };

        let use_button = {
            let session = signed_in.clone();
            let mut message = message;
            let mut busy = busy;
            Button::new()
                .secondary()
                .size(ButtonSize::Large)
                .disabled(session.is_none() || *busy.read())
                .on_press(move |_| {
                    let Some(active) = session.clone() else { return };
                    let data = pixels.peek().clone();
                    let use_scale = *scale.peek();
                    spawn_global(async move {
                        busy.set(true);
                        let result = async {
                            let png = encode_png(&data, use_scale)?;
                            orange_api::publish_cape(&active.access_token, png, true).await
                        }
                        .await;
                        match result {
                            Ok(()) => message.set(Some("Cape is now in use (not published to the community list).".to_string())),
                            Err(error) => message.set(Some(error.trim_start_matches("AUTH:").trim().to_string())),
                        }
                        busy.set(false);
                    });
                })
                .text("Use")
        };

        let save_button = {
            let mut message = message;
            Button::new()
                .secondary()
                .size(ButtonSize::Large)
                .on_press(move |_| {
                    let data = pixels.peek().clone();
                    let save_scale = *scale.peek();
                    match encode_png(&data, save_scale) {
                        Ok(png) => {
                            let dir = saved_dir();
                            let stamp = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            let ok = std::fs::create_dir_all(&dir).is_ok()
                                && std::fs::write(dir.join(format!("cape-{stamp}.png")), png).is_ok();
                            if ok {
                                saved.set(list_saved());
                                message.set(Some("Cape saved — find it under Saved capes below.".to_string()));
                            } else {
                                message.set(Some("Could not save the cape on this computer.".to_string()));
                            }
                        }
                        Err(error) => message.set(Some(error)),
                    }
                })
                .text("Save")
        };

        let remove = {
            let session = signed_in.clone();
            let mut message = message;
            Button::new()
                .danger()
                .size(ButtonSize::Small)
                .disabled(session.is_none())
                .on_press(move |_| {
                    let Some(active) = session.clone() else { return };
                    spawn_global(async move {
                        match orange_api::delete_cape(&active.access_token).await {
                            Ok(()) => message.set(Some("Your cape was removed.".to_string())),
                            Err(error) => message.set(Some(error)),
                        }
                    });
                })
                .text("Remove my cape")
        };

        // Community gallery
        let refresh = {
            let mut gallery = gallery;
            let mut message = message;
            let own = signed_in.as_ref().and_then(|s| s.minecraft_account_id);
            Button::new()
                .secondary()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    spawn_global(async move {
                        match orange_api::community_capes().await {
                            Ok(capes) => {
                                let cache = std::env::temp_dir().join("OrangeClient").join("community-capes");
                                let mut entries = Vec::new();
                                if tokio::fs::create_dir_all(&cache).await.is_ok() {
                                    for cape in capes.into_iter().filter(|c| Some(c.minecraft_uuid) != own).take(12) {
                                        if let Ok(bytes) = orange_api::download_cape_texture(&cape.texture_url).await {
                                            let path = cache.join(format!("{}.png", cape.minecraft_uuid.simple()));
                                            if tokio::fs::write(&path, bytes).await.is_ok() {
                                                entries.push(GalleryEntry {
                                                    username: cape.username,
                                                    updated_at: cape.updated_at,
                                                    preview: path,
                                                });
                                            }
                                        }
                                    }
                                }
                                gallery.set(entries);
                            }
                            Err(error) => message.set(Some(error)),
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
                            .child(LocalImage::new(cape.preview.clone(), 128, false)),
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
                let mut message = message;
                Button::new()
                    .secondary()
                    .size(ButtonSize::Small)
                    .disabled(session.is_none())
                    .on_press(move |_| {
                        let Some(active) = session.clone() else { return };
                        let path = path.clone();
                        spawn_global(async move {
                            let result = if is_on {
                                orange_api::delete_cape(&active.access_token).await
                            } else {
                                match tokio::fs::read(&path).await {
                                    Ok(png) => orange_api::publish_cape(&active.access_token, png, true).await,
                                    Err(_) => Err("Could not read the saved cape.".to_string()),
                                }
                            };
                            match result {
                                Ok(()) => {
                                    equipped.set(if is_on { None } else { Some(path) });
                                    message.set(Some(if is_on { "Cape unequipped.".to_string() } else { "Cape equipped.".to_string() }));
                                }
                                Err(error) => message.set(Some(error.trim_start_matches("AUTH:").trim().to_string())),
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
                    .child(rect().width(Size::px(136.)).height(Size::px(68.)).overflow(Overflow::Clip).child(LocalImage::new(path.clone(), 256, false)))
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
                    .text("Paint your own cape on the template or upload a PNG (64×32 or HD, e.g. 128×64). Other Orange Client players see it in game.")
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
                    .child(tool_button("Paint", Tool::Paint))
                    .child(tool_button("Erase", Tool::Erase))
                    .child(tool_button("Fill face", Tool::Fill))
                    .child(ColorPicker::new(*color.read(), move |value: Color| {
                        color.set(Color::from_argb(255, value.r(), value.g(), value.b()));
                        if *tool.peek() == Tool::Erase {
                            tool.set(Tool::Paint);
                        }
                    })),
            )
            .child(palette)
            .child(
                rect()
                    .horizontal()
                    .spacing(8.)
                    .cross_align(Alignment::Center)
                    .child(label().text("Resolution").font_size(text_size(11.)).color(colors::fg_secondary()))
                    .child(resolution_button("64×32", 1))
                    .child(resolution_button("128×64 HD", 2)),
            )
            .child(
                rect()
                    .horizontal()
                    .spacing(24.)
                    .child(canvas)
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
                    .text("Left: outside (x 1–10) · inside (x 12–21) · edges. Painting the outside face is what players see.")
                    .font_size(text_size(10.))
                    .color(colors::fg_secondary()),
            )
            .child(
                rect()
                    .horizontal()
                    .spacing(8.)
                    .child(open_file)
                    .child(reset)
                    .child(clear),
            )
            .child(rect().horizontal().spacing(10.).cross_align(Alignment::Center).child(publish).child(use_button).child(save_button).child(remove));

        if let Some(text) = message.read().clone() {
            body = body.child(
                rect()
                    .width(Size::fill())
                    .padding(Gaps::new_symmetric(8., 10.))
                    .corner_radius(rounded(8.))
                    .background(colors::component_bg())
                    .child(label().text(text).font_size(text_size(11.)).color(colors::fg_secondary())),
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
            .child(
                ScrollArea::new()
                    .width(Size::fill())
                    .height(Size::fill())
                    .child(body),
            )
    }
}
