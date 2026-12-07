use std::borrow::Cow;
use std::sync::{LazyLock, RwLock};

use regex::Regex;

use super::LogLevel;

static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(--accessToken|--session(?:Id)?)([\s,=]+)[^\s,\[\]'"]+|(\(Session ID is )[^)\s]+|(token:)[^:\s]+|eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]*"#,
    )
    .expect("secret pattern")
});

/// Account names to hide, added once the player signs in
static NAMES: LazyLock<RwLock<Vec<String>>> = LazyLock::new(|| RwLock::new(Vec::new()));

/// Stands in for a folder name so a screenshot of a console never shows it
const BLUR: &str = "██████";

/// The name of the signed-in Windows/macOS/Linux user, which every path under their profile carries
static HOME_USER: LazyLock<Option<String>> = LazyLock::new(|| {
    std::env::home_dir()
        .and_then(|home| home.file_name()?.to_str().map(str::to_string))
        .filter(|name| name.chars().count() >= 3)
});

/// The same name as a whole path segment in any letter case, since Windows paths are case-insensitive
/// and Java and the launcher do not agree on how they spell them
static HOME_SEGMENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let name = HOME_USER.as_deref()?;
    Regex::new(&format!(
        r#"(?i)([\\/]){}([\\/\s"'`,;)\]]|$)"#,
        regex::escape(name)
    ))
    .ok()
});

/// `C:\Users\<name>\`, `/Users/<name>/` and `/home/<name>/` whoever the name belongs to, so a second
/// profile, a short `8.3` name or a path inside a log from another machine is hidden as well
static USER_DIR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)((?:^|[\\/])(?:users|home)[\\/]+)([^\\/\s"'<>|:*?,;()\[\]]+)"#)
        .expect("user dir pattern")
});

pub fn censor_username(name: &str) {
    let name = name.trim();
    if name.len() < 3 {
        return;
    }
    let mut names = NAMES.write().unwrap_or_else(|err| err.into_inner());
    if !names.iter().any(|known| known == name) {
        names.push(name.to_string());
    }
}

pub fn censor(line: &str) -> Cow<'_, str> {
    let out = SECRET.replace_all(line, "${1}${2}${3}${4}[censored]");
    let names = NAMES.read().unwrap_or_else(|err| err.into_inner());
    blur_folders(censor_names(out, &names))
}

/// Hides the user profile folder name wherever it shows up in a path
fn blur_folders(mut text: Cow<'_, str>) -> Cow<'_, str> {
    if let Some(name) = HOME_USER.as_deref()
        && text.contains(name)
    {
        text = Cow::Owned(text.replace(name, BLUR));
    }
    if let Some(segment) = HOME_SEGMENT.as_ref()
        && segment.is_match(&text)
    {
        let blurred = segment.replace_all(&text, |caps: &regex::Captures| {
            format!("{}{BLUR}{}", &caps[1], &caps[2])
        });
        text = Cow::Owned(blurred.into_owned());
    }
    if USER_DIR.is_match(&text) {
        let blurred = USER_DIR.replace_all(&text, |caps: &regex::Captures| {
            format!("{}{BLUR}", &caps[1])
        });
        text = Cow::Owned(blurred.into_owned());
    }
    text
}

fn censor_names<'a>(mut text: Cow<'a, str>, names: &[String]) -> Cow<'a, str> {
    for name in names {
        if text.contains(name.as_str()) {
            text = Cow::Owned(text.replace(name.as_str(), "[censored]"));
        }
    }
    text
}

pub fn parse_level(line: &str) -> Option<LogLevel> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'['
            && let Some(rel_end) = line[i + 1..].find(']')
        {
            let seg = &line[i + 1..i + 1 + rel_end];
            if let Some(level) = level_from_segment(seg) {
                return Some(level);
            }
            i = i + 1 + rel_end + 1;
            continue;
        }
        i += 1;
    }
    None
}

fn level_from_segment(seg: &str) -> Option<LogLevel> {
    let token = seg.rsplit('/').next().unwrap_or(seg).trim();
    LogLevel::from_token(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_log_lines_stay_borrowed() {
        let line = "[Render thread/INFO]: Loaded 138 advancements";
        let names = [String::from("SamplePlayer")];

        assert!(matches!(
            censor_names(Cow::Borrowed(line), &names),
            Cow::Borrowed(text) if text == line
        ));
    }

    #[test]
    fn redacts_names_in_registration_order_after_secrets() {
        let line = "--accessToken SYNTHETIC EchoGuest EchoGuest123 EchoGuest";
        let redacted = SECRET.replace_all(line, "${1}${2}${3}${4}[censored]");
        let names = [String::from("EchoGuest"), String::from("EchoGuest123")];

        assert_eq!(
            censor_names(redacted, &names),
            "--accessToken [censored] [censored] [censored]123 [censored]"
        );
    }

    #[test]
    fn blurs_user_folders_in_every_spelling() {
        for (line, expected) in [
            (
                r"Game dir: C:\Users\Max\AppData\Roaming\Orange Client",
                r"Game dir: C:\Users\██████\AppData\Roaming\Orange Client",
            ),
            (
                "-Djava.home=c:/users/max/jdk/bin",
                "-Djava.home=c:/users/██████/jdk/bin",
            ),
            (
                "file:///C:/Users/Max/mods/a.jar",
                "file:///C:/Users/██████/mods/a.jar",
            ),
            ("/home/max/.local/share/x", "/home/██████/.local/share/x"),
            ("/Users/max/Library/Logs", "/Users/██████/Library/Logs"),
        ] {
            assert_eq!(blur_folders(Cow::Borrowed(line)), expected);
        }
    }

    #[test]
    fn lines_without_user_folders_stay_borrowed() {
        let line = "[Render thread/INFO]: Reloading ResourceManager: vanilla, fabric";

        assert!(matches!(
            blur_folders(Cow::Borrowed(line)),
            Cow::Borrowed(text) if text == line
        ));
    }
}
