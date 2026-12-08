$ErrorActionPreference = "Stop"

$source = Join-Path $PSScriptRoot "source"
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
        Write-Host "OrangeClient storage branding: already applied to $relativePath."
        return
    }
    if (-not $current.Contains($oldText)) {
        throw "Could not apply OrangeClient storage branding to $relativePath; expected source text was not found."
    }
    $current = $current.Replace($oldText, $newText)
    [System.IO.File]::WriteAllText($path, $current, $utf8)
    Write-Host "OrangeClient storage branding: updated $relativePath."
}

# The normal Windows location is %APPDATA%\OrangeCommunity\OrangeClient.
# It is intentionally outside Downloads and completely separate from OneClient's own folders
# (%APPDATA%\Polyfrost\OneClient and any game folder chosen there): Orange Client never reads,
# moves or deletes anything of an installed OneClient.
$pathsPath = Get-SourceFile "packages/oneclient_common/src/paths.rs"
$pathsText = [System.IO.File]::ReadAllText($pathsPath)
$pathsText = $pathsText.Replace('const ORGANIZATION: &str = "OrangeClient";', 'const ORGANIZATION: &str = "OrangeCommunity";')
$pathsText = $pathsText.Replace('const APPLICATION: &str = "Orange Client";', 'const APPLICATION: &str = "OrangeClient";')
$pathsText = $pathsText.Replace('const APPLICATION: &str = "Orange Client-dev";', 'const APPLICATION: &str = "OrangeClient-dev";')
$pathsText = $pathsText.Replace('"Orange Client-dev"', '"OrangeClient-dev"')
$pathsText = $pathsText.Replace('"Orange Client"', '"OrangeClient"')
$pathsText = $pathsText.Replace('"every Polyfrost product shares one folder and takes a single name inside it"', '"OrangeClient keeps its own data under its own organization folder"')
if (-not $pathsText.Contains('const ORGANIZATION: &str = "OrangeCommunity";')) {
    throw "OrangeClient storage verification failed: organization folder was not changed."
}
if (-not $pathsText.Contains('const APPLICATION: &str = "OrangeClient";')) {
    throw "OrangeClient storage verification failed: application folder was not changed."
}
[System.IO.File]::WriteAllText($pathsPath, $pathsText, $utf8)

# New custom locations use OrangeClient, but Downloads is never accepted as a data root.
$dataDirPath = Get-SourceFile "packages/oneclient_core/src/settings/data_dir.rs"
$dataDirText = [System.IO.File]::ReadAllText($dataDirPath)
$dataDirText = $dataDirText.Replace('pub const FOLDER_NAME: &str = "OneClient";', 'pub const FOLDER_NAME: &str = "OrangeClient";')
$dataDirText = $dataDirText.Replace("Couldn't work out where OneClient keeps its settings:", "Couldn't work out where OrangeClient keeps its settings:")
$dataDirText = $dataDirText.Replace('const PROBE_NAME: &str = ".oneclient_write_test";', 'const PROBE_NAME: &str = ".orangeclient_write_test";')

$guard = @'
fn is_downloads_path(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("Downloads")
    })
}

'@
if (-not $dataDirText.Contains("fn is_downloads_path(path: &Path) -> bool")) {
    $anchor = "pub async fn looks_empty(dir: &Path, ignored: &[OsString]) -> bool {"
    if (-not $dataDirText.Contains($anchor)) {
        throw "Could not insert the Downloads path guard in data_dir.rs."
    }
    $dataDirText = $dataDirText.Replace($anchor, $guard + $anchor)
}
$checkAnchor = "pub async fn check_exact(path: &Path) -> Result<DataDirCheck, String> {
    let path = path.to_path_buf();
"
$checkReplace = $checkAnchor + @'
    if is_downloads_path(&path) {
        return Err(
            "Orange Client stores its files in its own AppData folder, not in Downloads. Choose This PC or another drive.".to_string()
        );
    }
'@
if (-not $dataDirText.Contains("Orange Client stores its files in its own AppData folder")) {
    if (-not $dataDirText.Contains($checkAnchor)) {
        throw "Could not insert the Downloads path check in data_dir.rs."
    }
    $dataDirText = $dataDirText.Replace($checkAnchor, $checkReplace)
}
[System.IO.File]::WriteAllText($dataDirPath, $dataDirText, $utf8)

# relocate.rs stays exactly as upstream: Orange Client has no legacy folder to adopt, and it must
# never take over the config or game folders of a OneClient installation.

# Give OrangeClient its own deep links and single-instance endpoint so OneClient can run beside it.
$protocolPath = Get-SourceFile "packages/oneclient_app/src/protocol/mod.rs"
$protocolText = [System.IO.File]::ReadAllText($protocolPath)
$protocolText = $protocolText.Replace('"oneclient-dev"', '"orangeclient-dev"')
$protocolText = $protocolText.Replace('"oneclient"', '"orangeclient"')
if (-not $protocolText.Contains('pub const SCHEME: &str = "orangeclient";') -or
    -not $protocolText.Contains('pub const SCHEME: &str = "orangeclient-dev";')) {
    throw "OrangeClient URL scheme verification failed."
}
[System.IO.File]::WriteAllText($protocolPath, $protocolText, $utf8)

$ipcPath = Get-SourceFile "packages/oneclient_app/src/ipc.rs"
$ipcText = [System.IO.File]::ReadAllText($ipcPath)
$ipcText = [regex]::Replace(
    $ipcText,
    'org[.]polyfrost[.][^"\r\n]*?-dev[.]ipc',
    'dev.orangeclient.Launcher-dev.ipc'
)
$ipcText = [regex]::Replace(
    $ipcText,
    'org[.]polyfrost[.][^"\r\n]*?[.]ipc',
    'dev.orangeclient.Launcher.ipc'
)
$ipcText = $ipcText.Replace("com.orangeclient.launcher-dev.ipc", "dev.orangeclient.Launcher-dev.ipc")
$ipcText = $ipcText.Replace("com.orangeclient.launcher.ipc", "dev.orangeclient.Launcher.ipc")
$ipcEndpoints = $ipcText -split '\r?\n' | Where-Object { $_ -match 'ENDPOINT|pipe' }
Write-Host "OrangeClient IPC endpoints:"
$ipcEndpoints | ForEach-Object { Write-Host $_ }
if (-not $ipcText.Contains("dev.orangeclient.Launcher.ipc") -or
    -not $ipcText.Contains("dev.orangeclient.Launcher-dev.ipc")) {
    throw "OrangeClient Windows IPC endpoint verification failed."
}
[System.IO.File]::WriteAllText($ipcPath, $ipcText, $utf8)

$linuxProtocolPath = Get-SourceFile "packages/oneclient_app/src/protocol/linux.rs"
$linuxProtocolText = [System.IO.File]::ReadAllText($linuxProtocolPath)
$linuxProtocolText = $linuxProtocolText.Replace('const ICON: &str = "oneclient_app";', 'const ICON: &str = "orange-client";')
[System.IO.File]::WriteAllText($linuxProtocolPath, $linuxProtocolText, $utf8)
# Startup safety check for the saved data folder. Orange Client never moves, renames or deletes a
# data folder it did not create: a folder in Downloads, or one named like OneClient's own folder,
# might belong to an installed OneClient, so it stays exactly where it is and Orange Client uses
# its own folder instead.
$mainPath = Get-SourceFile "packages/oneclient_app/src/main.rs"
$mainText = [System.IO.File]::ReadAllText($mainPath)
$oldLoad = '    let settings = rt.block_on(oneclient_core::settings::store::load_settings(None));'
$newLoad = @'
    let mut settings = rt.block_on(oneclient_core::settings::store::load_settings(None));

    // Orange Client never moves, renames or deletes a data folder it did not create.
    // A saved data folder in Downloads, or one named like OneClient's own folder, might belong to
    // an installed OneClient. It is left exactly as it is and Orange Client switches to its own
    // folder inside %APPDATA%\OrangeCommunity\OrangeClient.
    if let Some(old_dir) = settings.data_dir.clone() {
        let leaf = old_dir
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let in_downloads = old_dir.components().any(|component| {
            component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case("Downloads")
        });
        let looks_like_oneclient = leaf == "oneclient" || leaf == "oneclient-dev";

        if in_downloads || looks_like_oneclient {
            // A GameData folder left by an earlier Orange Client version is Orange Client's own.
            let own_game_data = oneclient_common::paths::standard_dir()
                .ok()
                .map(|dir| dir.join("GameData"))
                .filter(|dir| dir.is_dir() && !old_dir.exists());

            tracing::warn!(
                path = %old_dir.display(),
                "the saved data folder may belong to OneClient; leaving it untouched"
            );
            settings.data_dir = own_game_data;

            if let Err(err) = rt.block_on(oneclient_core::settings::store::save_settings(&settings)) {
                tracing::warn!("could not save the OrangeClient data folder setting: {err}");
            }
        }
    }
'@
if ($mainText.Contains('Orange Client never moves, renames or deletes a data folder it did not create.')) {
    Write-Host "OrangeClient startup data-folder safety check: already applied."
} elseif ($mainText.Contains($oldLoad)) {
    $mainText = $mainText.Replace($oldLoad, $newLoad.TrimEnd())
    [System.IO.File]::WriteAllText($mainPath, $mainText, $utf8)
    Write-Host "OrangeClient startup data-folder safety check: added."
} else {
    throw "Could not add the OrangeClient data-folder safety check; settings load statement was not found."
}

# Verify the final patched source before compiling it.
$pathsText = [System.IO.File]::ReadAllText($pathsPath)
if (-not $pathsText.Contains('const ORGANIZATION: &str = "OrangeCommunity";') -or
    -not $pathsText.Contains('const APPLICATION: &str = "OrangeClient";')) {
    throw "OrangeClient AppData path verification failed."
}
if ($pathsText.Contains('.join("Polyfrost")') -or $pathsText.Contains('"Polyfrost", "OneClient"')) {
    throw "OrangeClient isolation verification failed: the code still points at the OneClient data folder."
}
$dataDirText = [System.IO.File]::ReadAllText($dataDirPath)
if (-not $dataDirText.Contains('pub const FOLDER_NAME: &str = "OrangeClient";') -or
    -not $dataDirText.Contains("fn is_downloads_path(path: &Path) -> bool") -or
    -not $dataDirText.Contains("Orange Client stores its files in its own AppData folder")) {
    throw "OrangeClient custom data-folder verification failed."
}
$mainText = [System.IO.File]::ReadAllText($mainPath)

$protocolText = [System.IO.File]::ReadAllText($protocolPath)
$ipcText = [System.IO.File]::ReadAllText($ipcPath)
if (-not $protocolText.Contains('pub const SCHEME: &str = "orangeclient";') -or
    -not $ipcText.Contains("dev.orangeclient.Launcher.ipc")) {
    throw "OrangeClient process/protocol isolation verification failed."
}
if (-not $mainText.Contains("Orange Client never moves, renames or deletes a data folder it did not create.") -or
    $mainText.Contains("std::fs::rename(&old_dir")) {
    throw "OrangeClient data-folder safety verification failed."
}

Write-Host "Verified: OrangeClient uses its own AppData location and never touches the data of an installed OneClient."
