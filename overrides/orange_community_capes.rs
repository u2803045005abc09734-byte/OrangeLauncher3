use std::path::PathBuf;

use freya::prelude::*;

use crate::components::{Button, ButtonSize, ButtonVariant, LocalImage, PlayerModel, ScrollArea};
use crate::orange_api;
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;

#[derive(Clone)]
struct CommunityEntry {
    username: String,
    updated_at: String,
    preview: PathBuf,
    texture: bytes::Bytes,
}

/// Capes can be up to 8192 pixels wide. The gallery therefore keeps two small copies of every cape: a picture of the
/// visible front panel for the list and a texture of at most 1024 pixels for the 3D preview.
const THUMB_WIDTH: u32 = 160;
const THUMB_HEIGHT: u32 = 256;
const PREVIEW_TEXTURE_WIDTH: u32 = 1024;

fn encode_png(img: &image::RgbaImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

/// Returns (thumbnail PNG of the front panel, texture PNG for the preview).
fn prepare_cape(data: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    use image::imageops::{FilterType, crop_imm, resize};

    let img = image::load_from_memory(data).ok()?.to_rgba8();
    if img.width() < 64 || img.height() < 32 {
        return None;
    }
    // The front panel is 10x16 cape pixels at offset 1,1; a cape pixel is `s` texture pixels wide.
    let s = (img.width() / 64).max(1);
    let front = crop_imm(&img, s, s, 10 * s, 16 * s).to_image();
    let thumbnail = if front.width() >= THUMB_WIDTH {
        resize(&front, THUMB_WIDTH, THUMB_HEIGHT, FilterType::Triangle)
    } else {
        let k = (THUMB_WIDTH / front.width()).max(1);
        resize(
            &front,
            front.width() * k,
            front.height() * k,
            FilterType::Nearest,
        )
    };
    let texture = if img.width() > PREVIEW_TEXTURE_WIDTH {
        encode_png(&resize(
            &img,
            PREVIEW_TEXTURE_WIDTH,
            PREVIEW_TEXTURE_WIDTH / 2,
            FilterType::Triangle,
        ))?
    } else {
        data.to_vec()
    };
    Some((encode_png(&thumbnail)?, texture))
}

#[derive(PartialEq)]
pub struct CommunityCapes;

impl Component for CommunityCapes {
    fn render(&self) -> impl IntoElement {
        let entries = use_state(Vec::<CommunityEntry>::new);
        let mut selected = use_state(|| None::<usize>);
        let message = use_state(|| None::<String>);
        let busy = use_state(|| false);
        let loaded = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(false)));

        let load = move || {
            let mut entries = entries;
            let mut message = message;
            let mut busy = busy;
            spawn_global(async move {
                busy.set(true);
                match orange_api::community_capes().await {
                    Ok(capes) => {
                        let cache = std::env::temp_dir()
                            .join("OrangeClient")
                            .join("community-capes");
                        let mut found = Vec::new();
                        if tokio::fs::create_dir_all(&cache).await.is_ok() {
                            for cape in capes.into_iter().take(24) {
                                if let Ok(data) =
                                    orange_api::download_cape_texture(&cape.texture_url).await
                                {
                                    let path =
                                        cache.join(format!("{}.png", cape.minecraft_uuid.simple()));
                                    // Decoding a big cape takes a moment: do it off the UI thread.
                                    let Ok((data, prepared)) =
                                        tokio::task::spawn_blocking(move || {
                                            let prepared = prepare_cape(&data);
                                            (data, prepared)
                                        })
                                        .await
                                    else {
                                        continue;
                                    };
                                    let (thumb, texture) =
                                        prepared.unwrap_or_else(|| (data.clone(), data));
                                    if tokio::fs::write(&path, &thumb).await.is_ok() {
                                        found.push(CommunityEntry {
                                            username: cape.username,
                                            updated_at: cape.updated_at,
                                            preview: path,
                                            texture: bytes::Bytes::from(texture),
                                        });
                                    }
                                }
                            }
                        }
                        if found.is_empty() {
                            message.set(Some(
                                "No community capes yet — publish yours on the Custom Capes page!"
                                    .to_string(),
                            ));
                        } else {
                            message.set(None);
                        }
                        entries.set(found);
                    }
                    Err(error) => message.set(Some(error)),
                }
                busy.set(false);
            });
        };

        if !loaded.get() {
            loaded.set(true);
            load();
        }

        let account_query = crate::hooks::use_current_account();
        let preview_id =
            crate::hooks::try_default_account(&account_query).map(|account| account.id);
        let current = entries.read().clone();
        let chosen = *selected.read();
        let chosen_entry = chosen.and_then(|index| current.get(index).cloned());

        let preview = rect()
            .width(Size::px(240.))
            .height(Size::px(380.))
            .center()
            .overflow(Overflow::Clip)
            .corner_radius(rounded(12.))
            .background(colors::component_bg())
            .border(border_all_color(1., colors::component_border()))
            .child(match (preview_id, chosen_entry.clone()) {
                (Some(id), Some(entry)) => PlayerModel::new(id.to_string())
                    .yaw(2.64)
                    .cape(Some(entry.texture))
                    .width(Size::fill())
                    .height(Size::fill())
                    .into_element(),
                (None, _) => label()
                    .text("Sign in to see your skin")
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary())
                    .into_element(),
                (_, None) => label()
                    .text("Pick a cape to try it on your skin")
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary())
                    .into_element(),
            });

        let mut cells: Vec<Element> = Vec::new();
        for (index, cape) in current.iter().enumerate() {
            let is_selected = chosen == Some(index);
            cells.push(
                rect()
                    .width(Size::px(88.))
                    .height(Size::px(136.))
                    .padding(6.)
                    .corner_radius(rounded(10.))
                    .background(colors::component_bg())
                    .border(border_all_color(
                        if is_selected { 2. } else { 1. },
                        if is_selected {
                            colors::component_border_hover()
                        } else {
                            colors::component_border()
                        },
                    ))
                    .on_press(move |_| selected.set(Some(index)))
                    .child(LocalImage::new(cape.preview.clone(), 256, false).picked(true))
                    .into_element(),
            );
        }
        let mut rows = rect().vertical().width(Size::fill()).spacing(12.);
        let mut it = cells.into_iter().peekable();
        while it.peek().is_some() {
            let mut r = rect().horizontal().spacing(12.);
            for c in it.by_ref().take(5) {
                r = r.child(c);
            }
            rows = rows.child(r);
        }
        let list = rows;

        let refresh = Button::new()
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Small)
            .disabled(*busy.read())
            .on_press(move |_| load())
            .text(if *busy.read() {
                "Loading…"
            } else {
                "Refresh"
            });

        let mut left = rect()
            .vertical()
            .width(Size::fill())
            .padding(Gaps::new(0., 20., 40., 12.))
            .spacing(12.)
            .child(
                label()
                    .text("Community Capes")
                    .font_size(text_size(24.))
                    .font_weight(FontWeight::BOLD),
            )
            .child(
                label()
                    .text("Capes published by other Orange Client players. Select one to preview it on your own skin.")
                    .font_size(text_size(12.))
                    .color(colors::fg_secondary()),
            )
            .child(refresh);
        if let Some(text) = message.read().clone() {
            left = left.child(
                label()
                    .text(text)
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary()),
            );
        }
        left = left.child(list);

        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::fill())
            .overflow(Overflow::Clip)
            .child(
                ScrollArea::new()
                    .width(Size::flex(1.))
                    .height(Size::fill())
                    .child(left),
            )
            .child(
                rect()
                    .vertical()
                    .padding(Gaps::new(56., 40., 0., 0.))
                    .child(preview),
            )
    }
}
