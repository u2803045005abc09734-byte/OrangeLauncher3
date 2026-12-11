//! How Orange Client presents the mods it ships itself.
//!
//! Orange Client bundles re-branded copies of a handful of well-known mods (ChatTweaks, OneConfig,
//! Crosshair and so on). Whenever one of the originals turns up in the launcher - in the mod
//! browser, in the list of installed mods, in the "Flagged mod" dialog - it is shown with the icon
//! (and, in the dialog, the name) that Orange Client gives it instead of the original's.
//!
//! Matching is done on the Modrinth project id (the slug is only a fallback), so a renamed project
//! is still recognised. Icons are compiled into the launcher and written once into the launcher's
//! local image folder, from where the normal `local:` image mechanism serves them: no network, no
//! dependency on the original project's artwork.
//!
//! `brand_text` rewrites remote explanation texts ("OneClient already ships ChatTweaks ...") so that
//! they talk about OrangeClient.

use std::path::Path;

use oneclient_common::paths;

use super::ProviderId;

/// A mod that Orange Client bundles under its own name and icon.
pub struct BundledMod {
    /// Modrinth project id of the original mod.
    pub project_id: &'static str,
    /// Modrinth slug of the original mod. Only used when no project id is known.
    pub slug: &'static str,
    /// The name this mod has inside Orange Client.
    pub name: &'static str,
    /// File name of the icon inside the local image folder. The version suffix means a changed icon
    /// is never shadowed by an older cached copy.
    icon_file: &'static str,
    icon: &'static [u8],
}

macro_rules! bundled {
    ($id:literal, $slug:literal, $name:literal, $art:literal) => {
        BundledMod {
            project_id: $id,
            slug: $slug,
            name: $name,
            icon_file: concat!("orange-", $art, "-v1.png"),
            icon: include_bytes!(concat!("orange_icons/", $art, ".png")),
        }
    };
}

/// Names match the ones the in-game bundle uses (see `tools/make_bundle.py` in the mod repository).
static BUNDLED: &[BundledMod] = &[
    bundled!("AibBIVmj", "oneconfig", "OrangeConfig", "oneconfig"),
    bundled!("hbSfT032", "polydium", "OrangePerformance", "polydium"),
    bundled!("xT45UG5o", "polyblur", "OrangeBlur", "polyblur"),
    bundled!("obfJASPU", "crosshair", "OrangeCrosshair", "polycrosshair"),
    bundled!("Mptc0jo6", "hitbox", "OrangeHitbox", "polyhitbox"),
    bundled!("i9xRThb3", "polysprint", "OrangeSprint", "polysprint"),
    bundled!("7hJZhArg", "soundtweaks", "SoundTweaks", "soundtweaks"),
    bundled!("m3kNp1iP", "polytime", "OrangeTime", "polytime"),
    bundled!("r8Cr8YRg", "polyweather", "OrangeWeather", "polyweather"),
    bundled!("8pJYUDNi", "chatting", "Chatting", "chatting"),
    bundled!("8LNT47ZH", "chattweaks", "ChatTweaks", "chattweaks"),
    bundled!("pWXJaKrX", "vanillahud", "OrangeHUD", "vanillahud"),
    bundled!("4Hfmgaef", "animations", "OverflowAnimations", "overflowanimations"),
    bundled!("61g97TVF", "overflowparticles", "OverflowParticles", "overflowparticles"),
    bundled!("nZ3E8WQz", "crashpatch", "CrashPatch", "crashpatch"),
    bundled!("sAFPANmp", "behindyou", "BehindYouV3", "behindyou"),
    bundled!("fLNnSWgM", "colorsaturation", "ColorSaturation", "colorsaturation"),
    bundled!("6zatK8W5", "damagetint", "DamageTint", "damagetint"),
    bundled!("wF189hn9", "ukus-armor-hud", "ArmorHud", "armorhud"),
];

/// The bundled mod that a project belongs to, if any. Only Modrinth projects are matched.
pub fn find(provider: ProviderId, project_id: &str, slug: &str) -> Option<&'static BundledMod> {
    if provider != ProviderId::Modrinth {
        return None;
    }

    BUNDLED
        .iter()
        .find(|bundled| bundled.project_id == project_id)
        .or_else(|| {
            if slug.is_empty() {
                None
            } else {
                BUNDLED
                    .iter()
                    .find(|bundled| bundled.slug.eq_ignore_ascii_case(slug))
            }
        })
}

/// The name to show for a project: Orange Client's own name for a bundled mod, otherwise the
/// original's.
pub fn display_name(
    provider: ProviderId,
    project_id: &str,
    slug: &str,
    original: &str,
) -> String {
    find(provider, project_id, slug)
        .map_or_else(|| original.to_string(), |bundled| bundled.name.to_string())
}

/// The icon to show for a project: Orange Client's own icon for a bundled mod, otherwise the
/// original's. Falls back to the original when the icon cannot be put on disk.
pub fn icon_for(
    provider: ProviderId,
    project_id: &str,
    slug: &str,
    original: Option<String>,
) -> Option<String> {
    let Some(bundled) = find(provider, project_id, slug) else {
        return original;
    };

    if ensure_icon(bundled) {
        Some(icon_reference(bundled))
    } else {
        original
    }
}

fn icon_reference(bundled: &BundledMod) -> String {
    format!("{}{}", paths::LOCAL_IMAGE_SCHEME, bundled.icon_file)
}

/// Makes sure the icon is on disk. Cheap when it already is, and repairs the file if the image
/// folder was cleared in the meantime.
fn ensure_icon(bundled: &BundledMod) -> bool {
    paths::local_icons_dir().is_ok_and(|dir| write_icon(&dir, bundled))
}

fn write_icon(dir: &Path, bundled: &BundledMod) -> bool {
    let target = dir.join(bundled.icon_file);
    if std::fs::metadata(&target).is_ok_and(|meta| meta.len() == bundled.icon.len() as u64) {
        return true;
    }

    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }

    // Written beside the target and renamed into place so a reader never sees half an icon
    let staging = dir.join(format!("{}.tmp", bundled.icon_file));
    std::fs::write(&staging, bundled.icon)
        .and_then(|()| std::fs::rename(&staging, &target))
        .is_ok()
}

/// Product names that must read OrangeClient / OrangeCommunity inside Orange Client.
const TEXT_SWAPS: &[(&str, &str)] = &[
    ("ONECLIENT", "ORANGECLIENT"),
    ("OneClient", "OrangeClient"),
    ("ONE CLIENT", "ORANGE CLIENT"),
    ("One Client", "Orange Client"),
    ("Polyfrost", "OrangeCommunity"),
];

/// Rewrites remote texts (flag explanations and the like) so that they talk about Orange Client.
/// Web addresses are left alone so links keep working.
pub fn brand_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut index = 0;

    while index < text.len() {
        let rest = &text[index..];
        let swap = TEXT_SWAPS.iter().find(|(from, _)| rest.starts_with(from));

        match swap {
            Some((from, to)) if !inside_web_address(text, index, index + from.len()) => {
                out.push_str(to);
                index += from.len();
            }
            _ => {
                let Some(ch) = rest.chars().next() else {
                    break;
                };
                out.push(ch);
                index += ch.len_utf8();
            }
        }
    }

    out
}

/// Whether the word at `start..end` belongs to something like `https://host/OneClient` or
/// `github.com/Polyfrost/OneLauncher`. A markdown link keeps working because its label and its
/// address are separated by brackets, so only the address counts as one.
fn inside_web_address(text: &str, start: usize, end: usize) -> bool {
    let breaks_word = |c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | '`')
    };

    let begin = text[..start]
        .rfind(breaks_word)
        .map_or(0, |at| at + text[at..].chars().next().map_or(1, char::len_utf8));
    let finish = text[end..].find(breaks_word).map_or(text.len(), |at| end + at);
    let word = &text[begin..finish];

    word.contains("://")
        || word.starts_with("www.")
        || word
            .split_once('/')
            .is_some_and(|(host, _)| host.contains('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_explanation_talks_about_orange_client() {
        let original = "OneClient already ships ChatTweaks, which raises the chat history limit. \
                        YOU DO NOT NEED THIS MOD IF YOU ARE USING ONECLIENT.";
        assert_eq!(
            brand_text(original),
            "OrangeClient already ships ChatTweaks, which raises the chat history limit. \
             YOU DO NOT NEED THIS MOD IF YOU ARE USING ORANGECLIENT."
        );
    }

    #[test]
    fn web_addresses_survive() {
        let original = "See [OneClient](https://polyfrost.org/projects/oneclient), \
                        https://github.com/Polyfrost/OneClient and www.Polyfrost.org/OneClient.";
        assert_eq!(
            brand_text(original),
            "See [OrangeClient](https://polyfrost.org/projects/oneclient), \
             https://github.com/Polyfrost/OneClient and www.Polyfrost.org/OneClient."
        );
    }

    #[test]
    fn two_word_spelling_and_the_publisher_are_rewritten() {
        assert_eq!(
            brand_text("One Client by Polyfrost, ONE CLIENT's mods"),
            "Orange Client by OrangeCommunity, ORANGE CLIENT's mods"
        );
    }

    #[test]
    fn other_text_is_untouched() {
        let original = "Größe — only one client can run ✓ (oneclient)";
        assert_eq!(brand_text(original), original);
        assert_eq!(brand_text(""), "");
    }

    #[test]
    fn bundled_mods_are_found_by_id_then_by_slug() {
        let by_id = find(ProviderId::Modrinth, "8LNT47ZH", "").unwrap();
        assert_eq!(by_id.name, "ChatTweaks");

        let by_slug = find(ProviderId::Modrinth, "", "Crosshair").unwrap();
        assert_eq!(by_slug.name, "OrangeCrosshair");

        // An id that is known wins over a slug that points elsewhere
        let both = find(ProviderId::Modrinth, "8LNT47ZH", "crosshair").unwrap();
        assert_eq!(both.name, "ChatTweaks");
    }

    #[test]
    fn only_modrinth_projects_are_replaced() {
        assert!(find(ProviderId::CurseForge, "8LNT47ZH", "chattweaks").is_none());
        assert!(find(ProviderId::Local, "8LNT47ZH", "chattweaks").is_none());
        assert!(find(ProviderId::Modrinth, "unknown", "some-other-mod").is_none());
        assert_eq!(
            display_name(ProviderId::Modrinth, "unknown", "", "Some Other Mod"),
            "Some Other Mod"
        );
        assert_eq!(
            icon_for(
                ProviderId::Modrinth,
                "unknown",
                "",
                Some("https://cdn.modrinth.com/x.png".to_string())
            ),
            Some("https://cdn.modrinth.com/x.png".to_string())
        );
    }

    #[test]
    fn the_table_has_no_duplicates() {
        for (index, bundled) in BUNDLED.iter().enumerate() {
            for other in &BUNDLED[index + 1..] {
                assert_ne!(bundled.project_id, other.project_id);
                assert_ne!(bundled.slug, other.slug);
                assert_ne!(bundled.icon_file, other.icon_file);
            }
            assert_eq!(bundled.slug, bundled.slug.to_ascii_lowercase());
        }
    }

    #[test]
    fn every_icon_is_a_square_png() {
        for bundled in BUNDLED {
            let png = bundled.icon;
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "{}", bundled.name);
            let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
            let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
            assert_eq!((width, height), (256, 256), "{}", bundled.name);
        }
    }

    #[test]
    fn icons_are_written_once_and_repaired() {
        let dir = std::env::temp_dir().join(format!("orange-bundle-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let bundled = find(ProviderId::Modrinth, "8LNT47ZH", "").unwrap();
        assert!(write_icon(&dir, bundled));
        let written = std::fs::read(dir.join(bundled.icon_file)).unwrap();
        assert_eq!(written, bundled.icon);
        assert_eq!(icon_reference(bundled), "local:orange-chattweaks-v1.png");

        // A damaged copy is replaced, a good one is left alone
        std::fs::write(dir.join(bundled.icon_file), b"broken").unwrap();
        assert!(write_icon(&dir, bundled));
        assert_eq!(std::fs::read(dir.join(bundled.icon_file)).unwrap(), bundled.icon);
        assert!(!dir.join(format!("{}.tmp", bundled.icon_file)).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
