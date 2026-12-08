use futures_util::StreamExt;
use reqwest::{Method, Request};
use url::Url;

use oneclient_net::RequestClient;
use polyio::Checksum;

use crate::data::{JavaPackage, PackageArchive};
use crate::error::JavaResult;
use crate::platform::{HostArch, HostOs, HostTarget};
use crate::vendors::{JavaRuntimeProvider, JavaVendor};

pub struct MicrosoftRuntimeProvider;

/// Microsoft publishes no metadata API at all only static `aka.ms` vanity
/// links so the majors it still builds have to be listed here
const MICROSOFT_MAJORS: &[u32] = &[25, 21, 17, 11];

/// Alpine is the one platform Microsoft never filled out x64 only and nothing
/// newer than 17
const MICROSOFT_ALPINE_MAJORS: &[u32] = &[17, 11];

/// Four small redirects when no major is pinned nowhere near enough to be
/// worth throttling harder
const MAJOR_LOOKUP_CONCURRENCY: usize = 4;

#[async_trait::async_trait]
impl JavaRuntimeProvider for MicrosoftRuntimeProvider {
    fn vendor(&self) -> JavaVendor {
        JavaVendor::Microsoft
    }

    #[tracing::instrument(level = "debug", skip(self, net))]
    async fn list_arch_packages(
        &self,
        major: Option<u32>,
        arch: HostArch,
        net: &RequestClient,
    ) -> JavaResult<Vec<JavaPackage>> {
        let Some(arch) = microsoft_arch(arch) else {
            tracing::debug!("Microsoft publishes no build for this architecture; listing nothing");
            return Ok(Vec::new());
        };

        let wanted: Vec<u32> = MICROSOFT_MAJORS
            .iter()
            .copied()
            .filter(|candidate| major.is_none_or(|filter| filter == *candidate))
            .filter(|candidate| publishes_host_build(*candidate, arch))
            .collect();

        let mut packages: Vec<JavaPackage> = futures_util::stream::iter(
            wanted
                .into_iter()
                .map(|major| async move { resolve_package(major, arch, net).await }),
        )
        .buffer_unordered(MAJOR_LOOKUP_CONCURRENCY)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<JavaResult<Vec<Option<JavaPackage>>>>()?
        .into_iter()
        .flatten()
        .collect();

        packages.sort_by_key(|p| std::cmp::Reverse(p.java_version.first().copied().unwrap_or(0)));
        tracing::debug!(count = packages.len(), "listed Microsoft packages");
        Ok(packages)
    }
}

/// Microsoft Learn exposes the exact archive and its adjacent .sha256sum.txt link.
/// The unversioned checksum vanity URL does not always resolve to the respun release.
const MICROSOFT_DOWNLOAD_PAGE: &str = "https://learn.microsoft.com/en-us/java/openjdk/download";

#[tracing::instrument(level = "debug", skip(net))]
async fn resolve_package(
    major: u32,
    arch: &str,
    net: &RequestClient,
) -> JavaResult<Option<JavaPackage>> {
    let page_url = Url::parse(MICROSOFT_DOWNLOAD_PAGE)?;
    let page_response = net.send(Request::new(Method::GET, page_url)).await?;
    if !page_response.status().is_success() {
        tracing::debug!(
            major,
            status = page_response.status().as_u16(),
            "Microsoft Java download page is unavailable; skipping the major"
        );
        return Ok(None);
    }
    let page = page_response
        .text()
        .await
        .map_err(oneclient_net::RequestError::from)?;

    let Some(url) = checksum_url_from_page(&page, major, arch) else {
        tracing::debug!(
            major,
            arch,
            "Microsoft Learn did not publish a matching archive checksum link; skipping the major"
        );
        return Ok(None);
    };

    let response = net.send(Request::new(Method::GET, url.clone())).await?;
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(oneclient_net::RequestError::from)?;

    if !status.is_success() {
        tracing::debug!(
            major,
            status = status.as_u16(),
            "Microsoft checksum file is unavailable; skipping the major"
        );
        return Ok(None);
    }

    let Some(package) = package_from_checksum(&url, &body, major, arch) else {
        tracing::debug!(
            major,
            "Microsoft's checksum file does not describe the archive linked beside it; skipping the major"
        );
        return Ok(None);
    };

    Ok(Some(package))
}

/// Microsoft's page links every archive next to its checksum file: the same URL plus this suffix.
const CHECKSUM_SUFFIX: &str = ".sha256sum.txt";

/// Pairs the archive linked on Microsoft's page with the checksum published beside it.
///
/// The archive is taken from that link, not from the name written inside the checksum file. For a
/// respin (`-1`) the file can still carry the original release's name, and downloading that name
/// fetches the older archive, which can never match the respin's checksum.
fn package_from_checksum(
    checksum_url: &Url,
    body: &str,
    major: u32,
    arch: &str,
) -> Option<JavaPackage> {
    let archive_url = Url::parse(checksum_url.as_str().strip_suffix(CHECKSUM_SUFFIX)?).ok()?;
    let archive_name = archive_url.path_segments()?.next_back()?.to_string();

    let build = parse_checksum_file(body, major)?;

    // Do not install a checksum for a different OS, architecture or archive kind.
    let expected_suffix = format!("-{MICROSOFT_OS}-{arch}.{}", MICROSOFT_EXT.0);
    if !archive_name.ends_with(&expected_suffix) || !build.filename.ends_with(&expected_suffix) {
        tracing::warn!(
            major,
            archive = %archive_name,
            checksum_for = %build.filename,
            "Microsoft's archive or checksum name does not match the host; skipping the major"
        );
        return None;
    }

    // The checksum has to describe the same release as the archive it sits next to.
    let java_version = version_from_filename(&archive_name)?;
    if java_version != build.java_version {
        tracing::warn!(
            major,
            archive = %archive_name,
            checksum_for = %build.filename,
            "Microsoft's checksum file belongs to a different release than its archive link; skipping the major"
        );
        return None;
    }

    Some(
        JavaPackage {
            archive: MICROSOFT_EXT.1,
            download_url: archive_url.to_string(),
            java_version,
            name: archive_name,
            vendor: JavaVendor::Microsoft,
            checksum: None,
            size: None,
        }
        .with_checksum(Some(build.checksum)),
    )
}

struct MicrosoftBuild {
    /// The archive name written inside the checksum file
    filename: String,
    java_version: Vec<u32>,
    checksum: Checksum,
}

/// Finds the exact official checksum link in Microsoft's published download table.
/// The matching link includes the current patch-respin suffix (for example -1).
fn checksum_url_from_page(html: &str, major: u32, arch: &str) -> Option<Url> {
    let prefix = format!("https://aka.ms/download-jdk/microsoft-jdk-{major}.");
    let suffix = format!("-{MICROSOFT_OS}-{arch}.{}.sha256sum.txt", MICROSOFT_EXT.0);
    let mut remaining = html;

    while let Some(index) = remaining.find(&prefix) {
        let candidate = &remaining[index..];
        let end = candidate
            .find('"')
            .or_else(|| candidate.find('\''))
            .or_else(|| candidate.find('<'))?;
        let link = &candidate[..end];

        if link.ends_with(&suffix) {
            return Url::parse(link).ok();
        }

        remaining = &candidate[end..];
    }

    None
}

/// Microsoft checksum files contain a SHA-256 digest followed by the exact archive name.
fn parse_checksum_file(body: &str, major: u32) -> Option<MicrosoftBuild> {
    let line = body.lines().next()?.trim();
    let (hex, filename) = line.split_once(char::is_whitespace)?;
    let filename = filename.trim();

    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }

    let java_version = version_from_filename(filename)?;
    if java_version.first() != Some(&major) {
        tracing::warn!(
            major,
            filename,
            "Microsoft's checksum link resolved to a different major; skipping it"
        );
        return None;
    }

    Some(MicrosoftBuild {
        filename: filename.to_string(),
        java_version,
        checksum: Checksum::sha256(hex),
    })
}

/// Splitting at the first hyphen keeps the architecture out of the version.
/// A respin suffix after the version, such as -1, is intentionally ignored.
fn version_from_filename(filename: &str) -> Option<Vec<u32>> {
    let (version, _) = filename.strip_prefix("microsoft-jdk-")?.split_once('-')?;
    let parts: Vec<u32> = version
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    (!parts.is_empty()).then_some(parts)
}

fn publishes_host_build(major: u32, arch: &str) -> bool {
    if HostTarget::CURRENT.is_musl() {
        return arch == "x64" && MICROSOFT_ALPINE_MAJORS.contains(&major);
    }
    true
}

/// Microsoft doesn't supply 32-bit
const fn microsoft_arch(arch: HostArch) -> Option<&'static str> {
    match arch {
        HostArch::X86_64 => Some("x64"),
        HostArch::Aarch64 => Some("aarch64"),
        HostArch::X86 | HostArch::Arm => None,
    }
}

/// Microsoft files musl builds under `alpine` where the other vendors say
/// `linux-musl`
const MICROSOFT_OS: &str = match HostTarget::CURRENT.os {
    HostOs::Windows => "windows",
    HostOs::MacOs => "macos",
    HostOs::Linux { musl: true } => "alpine",
    HostOs::Linux { musl: false } => "linux",
};

const MICROSOFT_EXT: (&str, PackageArchive) = (
    HostTarget::CURRENT.archive_ext(),
    HostTarget::CURRENT.archive(),
);

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "bf27a5d6298c736af8daf5b8c883098e83291446e5766118d8a5ea6a2617195d  microsoft-jdk-21.0.12-windows-x64.zip";

    #[test]
    fn official_page_resolves_the_exact_respin_checksum_link() {
        let filename = format!(
            "microsoft-jdk-21.0.13.1-1-{MICROSOFT_OS}-x64.{}",
            MICROSOFT_EXT.0
        );
        let checksum_link = format!("https://aka.ms/download-jdk/{filename}.sha256sum.txt");
        let html = format!("<a href=\"{checksum_link}\">sha256</a>");
        let resolved = checksum_url_from_page(&html, 21, "x64").expect("a matching link");

        assert_eq!(resolved.as_str(), checksum_link);
        assert!(resolved.as_str().contains("21.0.13.1-1"));
    }

    #[test]
    fn official_page_does_not_match_another_major_arch_or_archive_kind() {
        let html = r#"<a href="https://aka.ms/download-jdk/microsoft-jdk-17.0.21-1-windows-x64.zip.sha256sum.txt">sha256</a>"#;
        assert!(checksum_url_from_page(html, 21, "x64").is_none());
        assert!(checksum_url_from_page(html, 17, "aarch64").is_none());
    }

    #[test]
    fn a_checksum_file_carries_the_build_it_belongs_to() {
        let build = parse_checksum_file(LINE, 21).expect("a build");

        assert_eq!(build.filename, "microsoft-jdk-21.0.12-windows-x64.zip");
        assert_eq!(build.java_version, vec![21, 0, 12]);
        assert_eq!(build.checksum.algorithm, polyio::ChecksumAlgorithm::Sha256);
        assert!(build.checksum.is_well_formed());
    }

    #[test]
    fn a_microsoft_respin_keeps_its_exact_archive_name_and_sha256() {
        let line = "bf27a5d6298c736af8daf5b8c883098e83291446e5766118d8a5ea6a2617195d  microsoft-jdk-21.0.13.1-1-windows-x64.zip";
        let build = parse_checksum_file(line, 21).expect("a respun build");

        assert_eq!(build.filename, "microsoft-jdk-21.0.13.1-1-windows-x64.zip");
        assert_eq!(build.java_version, vec![21, 0, 13, 1]);
        assert_eq!(build.checksum.algorithm, polyio::ChecksumAlgorithm::Sha256);
        assert!(build.checksum.is_well_formed());
    }

    const HASH: &str = "206e1fff36e6651cf3317901f185b66e755b4a4cbac916260b3595444deb5452";

    fn host_archive(version: &str) -> String {
        format!(
            "microsoft-jdk-{version}-{MICROSOFT_OS}-x64.{}",
            MICROSOFT_EXT.0
        )
    }

    fn checksum_link(archive: &str) -> Url {
        Url::parse(&format!(
            "https://aka.ms/download-jdk/{archive}{CHECKSUM_SUFFIX}"
        ))
        .expect("a valid link")
    }

    #[test]
    fn the_archive_comes_from_the_page_link_not_from_the_name_inside_the_checksum_file() {
        let respun = host_archive("21.0.13.1-1");
        // A respin's checksum file can still name the original release's archive.
        let body = format!("{HASH}  {}\n", host_archive("21.0.13.1"));

        let package =
            package_from_checksum(&checksum_link(&respun), &body, 21, "x64").expect("a package");

        assert_eq!(
            package.download_url,
            format!("https://aka.ms/download-jdk/{respun}")
        );
        assert_eq!(package.name, respun);
        assert_eq!(package.java_version, vec![21, 0, 13, 1]);
        assert_eq!(package.vendor, JavaVendor::Microsoft);
        assert_eq!(
            package.checksum.as_ref().map(|sum| sum.hex.as_str()),
            Some(HASH)
        );
    }

    #[test]
    fn a_respin_that_names_itself_in_the_checksum_file_keeps_that_name() {
        let respun = host_archive("21.0.13.1-1");
        let body = format!("{HASH}  {respun}\n");

        let package =
            package_from_checksum(&checksum_link(&respun), &body, 21, "x64").expect("a package");

        assert_eq!(
            package.download_url,
            format!("https://aka.ms/download-jdk/{respun}")
        );
        assert_eq!(package.name, respun);
    }

    #[test]
    fn a_checksum_file_for_another_release_than_the_link_is_refused() {
        let respun = host_archive("21.0.13.1-1");
        let body = format!("{HASH}  {}\n", host_archive("21.0.12"));

        assert!(package_from_checksum(&checksum_link(&respun), &body, 21, "x64").is_none());
    }

    #[test]
    fn an_archive_for_another_platform_is_refused() {
        let foreign = "microsoft-jdk-21.0.13.1-1-solaris-x64.zip";
        let body = format!("{HASH}  {foreign}\n");

        assert!(package_from_checksum(&checksum_link(foreign), &body, 21, "x64").is_none());
    }

    #[test]
    fn a_link_that_is_not_a_checksum_link_has_no_archive() {
        let archive = host_archive("21.0.13.1-1");
        let not_a_checksum =
            Url::parse(&format!("https://aka.ms/download-jdk/{archive}")).expect("a valid link");
        let body = format!("{HASH}  {archive}\n");

        assert!(package_from_checksum(&not_a_checksum, &body, 21, "x64").is_none());
    }

    #[test]
    fn the_search_page_a_dead_link_redirects_to_is_not_a_build() {
        assert!(parse_checksum_file("<!doctype html><html lang=\"en\">", 21).is_none());
        assert!(parse_checksum_file("", 21).is_none());
    }

    #[test]
    fn a_link_resolving_to_another_major_is_refused() {
        assert!(parse_checksum_file(LINE, 17).is_none());
    }

    #[test]
    fn the_architecture_never_leaks_into_the_version() {
        assert_eq!(
            version_from_filename("microsoft-jdk-21.0.12-windows-x64.zip"),
            Some(vec![21, 0, 12])
        );
        assert_eq!(
            version_from_filename("microsoft-jdk-25.0.4-linux-aarch64.tar.gz"),
            Some(vec![25, 0, 4])
        );
    }

    #[test]
    fn debug_symbol_builds_are_never_mistaken_for_runtimes() {
        assert_eq!(
            version_from_filename("microsoft-jdk-debugsymbols-21.0.12-windows-x64.zip"),
            None
        );
    }

    #[test]
    fn alpine_only_gets_the_majors_microsoft_actually_built_for_it() {
        for major in MICROSOFT_MAJORS {
            let published = publishes_host_build(*major, "x64");
            if HostTarget::CURRENT.is_musl() {
                assert_eq!(published, MICROSOFT_ALPINE_MAJORS.contains(major));
            } else {
                assert!(published);
            }
        }

        if HostTarget::CURRENT.is_musl() {
            assert!(!publishes_host_build(17, "aarch64"));
        }
    }
}
