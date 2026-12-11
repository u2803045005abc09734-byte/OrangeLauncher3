$ErrorActionPreference = "Stop"

# Orange Client content, applied after prepare-source.ps1 has applied the patch and the overrides:
#  1. mods that Orange Client bundles itself keep Orange Client's own icon (and, in the "Flagged mod"
#     dialog, its own name) wherever the original turns up, and remote explanation texts talk about
#     OrangeClient;
#  2. Orange Client ships its own Terms of Service and Privacy Policy instead of loading another
#     project's documents.
# Every replacement is required: if upstream text moves, the build stops instead of shipping without it.

$root = $PSScriptRoot
$source = Join-Path $root "source"
$utf8 = [System.Text.UTF8Encoding]::new($false)

function Get-SourceFile([string]$relativePath) {
    $path = Join-Path $source $relativePath
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Expected source file is missing: $relativePath"
    }
    return $path
}

function Replace-Required([string]$relativePath, [string]$oldText, [string]$newText) {
    $path = Get-SourceFile $relativePath
    $current = [System.IO.File]::ReadAllText($path)
    if ($current.Contains($newText)) {
        Write-Host "Orange Client content: already applied to $relativePath."
        return
    }
    if (-not $current.Contains($oldText)) {
        throw "Could not apply Orange Client content to $relativePath; expected source text was not found: $oldText"
    }
    $current = $current.Replace($oldText, $newText)
    [System.IO.File]::WriteAllText($path, $current, $utf8)
    Write-Host "Orange Client content: updated $relativePath."
}

function Copy-Into([string]$from, [string]$relativeTarget) {
    if (-not (Test-Path -LiteralPath $from -PathType Leaf)) {
        throw "Missing Orange Client content file: $from"
    }
    $target = Join-Path $source $relativeTarget
    $directory = Split-Path -Parent $target
    if (-not (Test-Path -LiteralPath $directory -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $directory | Out-Null
    }
    Copy-Item -LiteralPath $from -Destination $target -Force
}

# ---------------------------------------------------------------------------------------------
# 1. Bundled mods: own icon and name
# ---------------------------------------------------------------------------------------------
$contentPackages = "packages/oneclient_content/src/packages"
Copy-Into (Join-Path $root "overrides/orange_bundle.rs") "$contentPackages/orange_bundle.rs"

$modIcons = @(Get-ChildItem -LiteralPath (Join-Path $root "branding/mod-icons") -Filter "*.png")
if ($modIcons.Count -lt 19) {
    throw "Orange Client content: expected at least 19 bundled-mod icons, found $($modIcons.Count)."
}
foreach ($icon in $modIcons) {
    Copy-Into $icon.FullName "$contentPackages/orange_icons/$($icon.Name)"
}

$modRegistration = @'
pub mod bad_mods;
pub mod orange_bundle;
'@
Replace-Required "$contentPackages/mod.rs" 'pub mod bad_mods;' $modRegistration

# Every list, card and sidebar gets its icon from the Modrinth provider; the cached copies of
# already-seen projects are mapped when they are read back.
Replace-Required "$contentPackages/provider/modrinth.rs" 'id: h.project_id,' 'id: h.project_id.clone(),'
Replace-Required "$contentPackages/provider/modrinth.rs" 'slug: h.slug,' 'slug: h.slug.clone(),'
Replace-Required "$contentPackages/provider/modrinth.rs" 'icon_url: h.icon_url,' 'icon_url: crate::packages::orange_bundle::icon_for(ProviderId::Modrinth, &h.project_id, &h.slug, h.icon_url),'
Replace-Required "$contentPackages/provider/modrinth.rs" 'slug: self.slug,' 'slug: self.slug.clone(),'
Replace-Required "$contentPackages/provider/modrinth.rs" 'icon_url: self.icon_url,' 'icon_url: crate::packages::orange_bundle::icon_for(ProviderId::Modrinth, &self.id, &self.slug, self.icon_url),'
Replace-Required "$contentPackages/metadata_cache.rs" 'project_id: row.project_id,' 'project_id: row.project_id.clone(),'
Replace-Required "$contentPackages/metadata_cache.rs" 'icon_url: row.icon_url,' 'icon_url: crate::packages::orange_bundle::icon_for(provider, &row.project_id, "", row.icon_url),'

# The "Flagged mod" dialog: our own name for alternatives that we bundle, and an explanation text
# that talks about OrangeClient
Replace-Required "$contentPackages/bad_mods.rs" '.map(|project| (project.name.clone(), project.icon_url.clone()))' '.map(|project| (crate::packages::orange_bundle::display_name(project.provider, &project.id, &project.slug, &project.name), project.icon_url.clone()))'
Replace-Required "$contentPackages/bad_mods.rs" 'name: project.name.clone(),' 'name: crate::packages::orange_bundle::display_name(project.provider, &project.id, &project.slug, &project.name),'
Replace-Required "$contentPackages/bad_mods.rs" 'Ok(Some(fetched)) => Some(fetched.text()).filter(|text| !text.trim().is_empty()),' 'Ok(Some(fetched)) => Some(crate::packages::orange_bundle::brand_text(&fetched.text())).filter(|text| !text.trim().is_empty()),'

# ---------------------------------------------------------------------------------------------
# 2. Own Terms of Service and Privacy Policy
# ---------------------------------------------------------------------------------------------
Copy-Into (Join-Path $root "legal/TERMS.md") "packages/oneclient_core/src/orange_legal/terms.md"
Copy-Into (Join-Path $root "legal/PRIVACY.md") "packages/oneclient_core/src/orange_legal/privacy.md"

$ownTerms = @'
pub async fn fetch_terms(net: &RequestClient) -> LauncherResult<TermsDocument> {
    let _ = net;
    Ok(TermsDocument {
        version: ORANGE_TERMS_VERSION,
        privacy_version: Some(ORANGE_PRIVACY_VERSION),
        updated_at: Some("2026-12-11".to_string()),
        terms: include_str!("orange_legal/terms.md").to_string(),
        privacy: Some(include_str!("orange_legal/privacy.md").to_string()),
        // The links fall back to constants::TOS_URL and constants::PRIVACY_URL (Orange Client's own pages)
        terms_url: None,
        privacy_url: None,
    })
}

// Orange Client ships its own Terms of Service and Privacy Policy (`legal/` in the repository) and
// never loads another project's documents. The versions are dates: whenever a text changes in a
// way that matters, raise its version and everybody who accepted an older one is asked again.
const ORANGE_TERMS_VERSION: u32 = 2026_12_11;
const ORANGE_PRIVACY_VERSION: u32 = 2026_12_11;

// The upstream loader, kept for reference and not used by Orange Client.
#[allow(dead_code)]
async fn fetch_remote_terms(net: &RequestClient) -> LauncherResult<TermsDocument> {
'@
Replace-Required "packages/oneclient_core/src/tos.rs" 'pub async fn fetch_terms(net: &RequestClient) -> LauncherResult<TermsDocument> {' $ownTerms

# Two strings that still named another project
Replace-Required "packages/oneclient_app/lang/en_us.json" 'reconnects to Polyfrost services the next time you start it.' 'turns its online features back on the next time you start it.'
Replace-Required "packages/oneclient_app/lang/en_us.json" '2026 Polyfrost. All rights reserved.' '2026 OrangeCommunity. Not affiliated with Mojang or Microsoft.'

# ---------------------------------------------------------------------------------------------
# 3. Logo on the first-run screens
# ---------------------------------------------------------------------------------------------
# The wordmark already carries the Orange mark, so the icon that used to sit next to it showed two.
$onboardingLogo = @'
fn logo() -> impl IntoElement {
    theme::wordmark(170., 36., colors::fg_primary())
}

#[allow(dead_code)]
fn upstream_logo() -> impl IntoElement {
'@
Replace-Required "packages/oneclient_app/src/components/navbar/onboarding_navbar.rs" 'fn logo() -> impl IntoElement {' $onboardingLogo

# Pixel themes snap an icon to whole cells of its grid (16 or 24 cells wide). The Orange mark is a
# 1024 unit vector, which that rule stretched to about a thousand pixels (the huge logo in the
# Minecraft design). Anything that is not a small grid is drawn like a normal icon.
$pixelGrid = @'
let cells: f32 = view_box.split_whitespace().nth(2)?.parse().ok()?;
    if cells > 64. {
        return None;
    }
'@
Replace-Required "packages/oneclient_app/src/theme/mod.rs" 'let cells = view_box.split_whitespace().nth(2)?.parse().ok()?;' $pixelGrid

# ---------------------------------------------------------------------------------------------
# Verification
# ---------------------------------------------------------------------------------------------
$checks = @(
    @{ Path = "$contentPackages/mod.rs"; Text = "pub mod orange_bundle;" },
    @{ Path = "$contentPackages/provider/modrinth.rs"; Text = "orange_bundle::icon_for(ProviderId::Modrinth, &h.project_id" },
    @{ Path = "$contentPackages/provider/modrinth.rs"; Text = "orange_bundle::icon_for(ProviderId::Modrinth, &self.id" },
    @{ Path = "$contentPackages/metadata_cache.rs"; Text = "orange_bundle::icon_for(provider, &row.project_id" },
    @{ Path = "$contentPackages/bad_mods.rs"; Text = "orange_bundle::brand_text(&fetched.text())" },
    @{ Path = "$contentPackages/bad_mods.rs"; Text = "orange_bundle::display_name(project.provider" },
    @{ Path = "packages/oneclient_core/src/tos.rs"; Text = 'include_str!("orange_legal/terms.md")' },
    @{ Path = "packages/oneclient_core/src/tos.rs"; Text = "fn fetch_remote_terms" },
    @{ Path = "packages/oneclient_app/src/components/navbar/onboarding_navbar.rs"; Text = "fn upstream_logo" },
    @{ Path = "packages/oneclient_app/src/theme/mod.rs"; Text = "if cells > 64. {" }
)
foreach ($check in $checks) {
    $content = [System.IO.File]::ReadAllText((Get-SourceFile $check.Path))
    if (-not $content.Contains($check.Text)) {
        throw "Orange Client content verification failed in $($check.Path): missing $($check.Text)"
    }
}

$langText = [System.IO.File]::ReadAllText((Get-SourceFile "packages/oneclient_app/lang/en_us.json"))
if ($langText.Contains("Polyfrost")) {
    throw "Orange Client content verification failed: the language file still names Polyfrost."
}

Write-Host "Orange Client content applied: bundled-mod look and own Terms and Privacy."
