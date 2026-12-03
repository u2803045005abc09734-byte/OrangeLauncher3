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
# It is intentionally outside Downloads and independent from the old Polyfrost folder.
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

# The old app config must move even when game data lives in a separate Downloads folder.
# Otherwise OrangeClient would still read settings.json and auth.json from the old Polyfrost folder.
$relocatePath = Get-SourceFile "packages/oneclient_core/src/relocate.rs"
$relocateText = [System.IO.File]::ReadAllText($relocatePath)
$chosenFolderBlock = @'
    let chosen_folder = serde_json::from_slice::<serde_json::Value>(&raw)
        .map_or(true, |settings| !settings["data_dir"].is_null());
    if chosen_folder {
        return Ok(None);
    }

'@
if ($relocateText.Contains("let chosen_folder = serde_json::from_slice::<serde_json::Value>(&raw)")) {
    if (-not $relocateText.Contains($chosenFolderBlock)) {
        throw "Could not remove the legacy config migration guard safely."
    }
    $relocateText = $relocateText.Replace(
        $chosenFolderBlock,
        "    // Move the old config folder even when its game data lives elsewhere." + [Environment]::NewLine + [Environment]::NewLine
    )
} elseif (-not $relocateText.Contains("Move the old config folder even when its game data lives elsewhere.")) {
    throw "Legacy config migration verification failed: expected migration guard was not found."
}
$relocateText = $relocateText.Replace(
    "let Ok(raw) = polyio::read(from.join(paths::SETTINGS_FILE)).await else {",
    "let Ok(_raw) = polyio::read(from.join(paths::SETTINGS_FILE)).await else {"
)
$relocateText = $relocateText.Replace("async fn rewrite_java_paths(", "pub async fn rewrite_java_paths(")
if (-not $relocateText.Contains("pub async fn rewrite_java_paths(")) {
    throw "Could not expose the Java-path migration helper."
}
[System.IO.File]::WriteAllText($relocatePath, $relocateText, $utf8)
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
# Startup migration: move old OneClient/Downloads data to AppData\OrangeCommunity\OrangeClient\GameData.
# The separate GameData folder avoids colliding with settings.json, auth.json or launcher logs.
$mainPath = Get-SourceFile "packages/oneclient_app/src/main.rs"
$mainText = [System.IO.File]::ReadAllText($mainPath)
$oldLoad = '    let settings = rt.block_on(oneclient_core::settings::store::load_settings(None));'
$newLoad = @'
    let mut settings = rt.block_on(oneclient_core::settings::store::load_settings(None));

    // Move legacy data out of Downloads and separate it from the old OneClient directory.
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
        let old_product_folder = leaf == "oneclient" || leaf == "oneclient-dev";

        if in_downloads || old_product_folder {
            match oneclient_common::paths::standard_dir() {
                Ok(app_dir) => {
                    let preferred = app_dir.join("GameData");
                    let mut destination = preferred.clone();
                    let mut suffix = 1u32;

                    // Never overwrite an existing data folder. Preserve both by using
                    // a separate import folder if GameData already exists.
                    while destination.exists() && destination != old_dir {
                        destination = app_dir.join(format!("GameData-Imported-{suffix}"));
                        suffix += 1;
                    }

                    if old_dir == destination {
                        settings.data_dir = Some(destination);
                    } else if old_dir.is_dir() {
                        if let Err(err) = std::fs::create_dir_all(&app_dir) {
                            tracing::warn!(
                                path = %app_dir.display(),
                                "could not create the OrangeClient AppData folder: {err}"
                            );
                        } else {
                            match std::fs::rename(&old_dir, &destination) {
                                Ok(()) => {
                                    tracing::info!(
                                        from = %old_dir.display(),
                                        to = %destination.display(),
                                        "moved the previous game data into the OrangeClient AppData folder"
                                    );
                                    let database = destination.join(oneclient_common::paths::DATABASE_FILE);
                                    if database.is_file() {
                                        if let Err(err) = rt.block_on(
                                            oneclient_core::relocate::rewrite_java_paths(
                                                &database,
                                                &old_dir,
                                                &destination
                                            )
                                        ) {
                                            tracing::warn!("could not repoint stored Java runtime paths after moving data: {err}");
                                        }
                                    }
                                    settings.data_dir = Some(destination);
                                }
                                Err(err) => tracing::warn!(
                                    from = %old_dir.display(),
                                    to = %destination.display(),
                                    "could not move the old data folder; leaving it untouched: {err}"
                                ),
                            }
                        }
                    } else if preferred.is_dir() {
                        // Recover if a previous run moved the data but could not save settings.
                        settings.data_dir = Some(preferred);
                    } else {
                        // The old folder may already have been deleted. Create a fresh
                        // OrangeClient-owned data folder instead of recreating Downloads\OneClient.
                        match std::fs::create_dir_all(&destination) {
                            Ok(()) => settings.data_dir = Some(destination),
                            Err(err) => tracing::warn!(
                                path = %destination.display(),
                                "could not create the OrangeClient data folder: {err}"
                            ),
                        }
                    }
                }
                Err(err) => tracing::warn!(
                    "could not resolve the OrangeClient AppData folder; old data remains untouched: {err}"
                ),
            }

            if settings.data_dir.as_ref().is_some_and(|new_dir| new_dir != &old_dir)
                && let Err(err) = rt.block_on(oneclient_core::settings::store::save_settings(&settings))
            {
                tracing::warn!("could not save the migrated OrangeClient data folder setting: {err}");
            }
        }
    }
'@
if ($mainText.Contains('Move legacy data out of Downloads and separate it from the old OneClient directory.')) {
    Write-Host "OrangeClient startup data migration: already applied."
} elseif ($mainText.Contains($oldLoad)) {
    $mainText = $mainText.Replace($oldLoad, $newLoad.TrimEnd())
    [System.IO.File]::WriteAllText($mainPath, $mainText, $utf8)
    Write-Host "OrangeClient startup data migration: added."
} else {
    throw "Could not add OrangeClient data migration; settings load statement was not found."
}

# Verify the final patched source before compiling it.
$pathsText = [System.IO.File]::ReadAllText($pathsPath)
if (-not $pathsText.Contains('const ORGANIZATION: &str = "OrangeCommunity";') -or
    -not $pathsText.Contains('const APPLICATION: &str = "OrangeClient";')) {
    throw "OrangeClient AppData path verification failed."
}
$dataDirText = [System.IO.File]::ReadAllText($dataDirPath)
if (-not $dataDirText.Contains('pub const FOLDER_NAME: &str = "OrangeClient";') -or
    -not $dataDirText.Contains("fn is_downloads_path(path: &Path) -> bool") -or
    -not $dataDirText.Contains("Orange Client stores its files in its own AppData folder")) {
    throw "OrangeClient custom data-folder verification failed."
}
$mainText = [System.IO.File]::ReadAllText($mainPath)
$relocateText = [System.IO.File]::ReadAllText($relocatePath)
if (-not $relocateText.Contains("Move the old config folder even when its game data lives elsewhere.")) {
    throw "OrangeClient config-folder migration verification failed."
}
if (-not $relocateText.Contains("pub async fn rewrite_java_paths(")) {
    throw "OrangeClient Java path migration verification failed."
}

$protocolText = [System.IO.File]::ReadAllText($protocolPath)
$ipcText = [System.IO.File]::ReadAllText($ipcPath)
if (-not $protocolText.Contains('pub const SCHEME: &str = "orangeclient";') -or
    -not $ipcText.Contains("dev.orangeclient.Launcher.ipc")) {
    throw "OrangeClient process/protocol isolation verification failed."
}
if (-not $mainText.Contains("Move legacy data out of Downloads and separate it from the old OneClient directory.")) {
    throw "OrangeClient startup data migration verification failed."
}

Write-Host "Verified: OrangeClient uses its own AppData location and migrates legacy data out of Downloads."
