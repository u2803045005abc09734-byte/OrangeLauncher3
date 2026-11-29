use std::path::PathBuf;

use freya::prelude::*;

use crate::components::{Button, ButtonSize, ButtonVariant, ColorPicker, LocalImage, PlayerModel, ScrollArea};
use crate::orange_api::{self, OrangeSession};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;

// Minecraft cape texture: 64x32 PNG. Only the top-left 22x17 area is used by the game.
const TEX_W: usize = 64;
const TEX_H: usize = 32;
const GRID_W: usize = 22;
const GRID_H: usize = 17;
const CELL: f32 = 20.;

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

fn default_cape() -> Pixels {
    let mut pixels = vec![0u32; TEX_W * TEX_H];
    let base = pack(Color::from_argb(255, 255, 122, 0));
    let light = pack(Color::from_argb(255, 255, 160, 64));
    let dark = pack(Color::from_argb(255, 200, 90, 0));
    for y in 0..GRID_H {
        for x in 0..GRID_W {
            if let Some((fx, fy, _, _)) = face_of(x, y) {
                let edge = x == fx || y == fy;
                pixels[y * TEX_W + x] = if (fx, fy) == (12, 1) { dark } else if edge { light } else { base };
            }
        }
    }
    pixels
}

fn encode_png(pixels: &[u32]) -> Result<Vec<u8>, String> {
    let mut image = image::RgbaImage::new(TEX_W as u32, TEX_H as u32);
    for (index, value) in pixels.iter().enumerate() {
        image.put_pixel(
            (index % TEX_W) as u32,
            (index / TEX_W) as u32,
            image::Rgba([(value >> 16) as u8, (value >> 8) as u8, *value as u8, (value >> 24) as u8]),
        );
    }
    let mut out = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|_| "Could not create the PNG.".to_string())?;
    Ok(out)
}

fn decode_png(bytes: &[u8]) -> Result<Pixels, String> {
    if bytes.len() > 256 * 1024 {
        return Err("Cape PNG must be 256 KiB or smaller.".to_string());
    }
    let decoded = image::load_from_memory(bytes).map_err(|_| "That file is not a valid PNG image.".to_string())?;
    if decoded.width() != TEX_W as u32 || decoded.height() != TEX_H as u32 {
        return Err("Cape images must be exactly 64×32 pixels.".to_string());
    }
    let rgba = decoded.to_rgba8();
    Ok(rgba
        .pixels()
        .map(|p| ((p[3] as u32) << 24) | ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32)
        .collect())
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
        let mut pixels = use_state(default_cape);
        let mut color = use_state(|| Color::from_argb(255, 255, 122, 0));
        let mut tool = use_state(|| Tool::Paint);
        let mut dragging = use_state(|| false);
        let mut canvas_area = use_state(Area::default);
        let session = use_state(|| None::<OrangeSession>);
        let mut message = use_state(|| None::<String>);
        let mut busy = use_state(|| false);
        let mut gallery = use_state(Vec::<GalleryEntry>::new);

        orange_api::use_auto_session(session, message, busy, |_| {});
        let signed_in = session.read().clone();

        // Painting at a window position
        let paint_at = move |point: CursorPoint, press: bool| {
            let mut pixels = pixels;
            let area = canvas_area.read().to_f64();
            let fx = (point.x - area.min_x()) / CELL as f64;
            let fy = (point.y - area.min_y()) / CELL as f64;
            if fx < 0. || fy < 0. {
                return;
            }
            let (x, y) = (fx as usize, fy as usize);
            if x >= GRID_W || y >= GRID_H {
                return;
            }
            let Some((face_x, face_y, face_w, face_h)) = face_of(x, y) else { return };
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
                        next[yy * TEX_W + xx] = value;
                    }
                }
            } else {
                if next[y * TEX_W + x] == value {
                    return;
                }
                next[y * TEX_W + x] = value;
            }
            pixels.set(next);
        };

        // ---- Editor canvas ----
        let current_pixels = pixels.read().clone();
        let mut rows = rect().vertical();
        for y in 0..GRID_H {
            let mut row = rect().horizontal();
            for x in 0..GRID_W {
                let background = if face_of(x, y).is_some() {
                    let value = current_pixels[y * TEX_W + x];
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
                row = row.child(
                    rect()
                        .width(Size::px(CELL))
                        .height(Size::px(CELL))
                        .background(background),
                );
            }
            rows = rows.child(row);
        }

        let canvas = rect()
            .width(Size::px(CELL * GRID_W as f32))
            .height(Size::px(CELL * GRID_H as f32))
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
        let cape_bytes = encode_png(&current_pixels).ok().map(bytes::Bytes::from);
        let preview = rect()
            .width(Size::px(200.))
            .height(Size::px(CELL * GRID_H as f32))
            .center()
            .overflow(Overflow::Clip)
            .corner_radius(rounded(12.))
            .background(colors::component_bg())
            .border(border_all_color(1., colors::component_border()))
            .child(match preview_id {
                Some(id) => PlayerModel::new(id.to_string())
                    .yaw(2.64)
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
            let mut message = message;
            Button::new()
                .secondary()
                .size(ButtonSize::Small)
                .on_press(move |_| {
                    spawn_global(async move {
                        if let Some(handle) = rfd::AsyncFileDialog::new()
                            .set_title("Choose a 64×32 cape PNG")
                            .add_filter("PNG image", &["png"])
                            .pick_file()
                            .await
                        {
                            match tokio::fs::read(handle.path()).await {
                                Ok(bytes) => match decode_png(&bytes) {
                                    Ok(loaded) => {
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
                .on_press(move |_| pixels.set(default_cape()))
                .text("Reset template")
        };
        let clear = {
            let mut pixels = pixels;
            Button::new()
                .ghost()
                .size(ButtonSize::Small)
                .on_press(move |_| pixels.set(vec![0u32; TEX_W * TEX_H]))
                .text("Clear")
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
                    spawn_global(async move {
                        busy.set(true);
                        let result = async {
                            let png = encode_png(&data)?;
                            orange_api::publish_cape(&active.access_token, png).await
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
            .padding(Gaps::new(0., 40., 40., 40.))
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
                    .text("Paint your own cape on the template or upload a 64×32 PNG. Other Orange Client players see it in game.")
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
                            .child(preview),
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
            .child(rect().horizontal().spacing(10.).cross_align(Alignment::Center).child(publish).child(remove));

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
            .child(community);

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
