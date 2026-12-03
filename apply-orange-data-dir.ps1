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
        Write-Host "Orange data-folder branding: already applied to $relativePath."
        return
    }
    if (-not $current.Contains($oldText)) {
        throw "Could not apply Orange data-folder branding to $relativePath; expected source text was not found."
    }
    $current = $current.Replace($oldText, $newText)
    [System.IO.File]::WriteAllText($path, $current, $utf8)
    Write-Host "Orange data-folder branding: updated $relativePath."
}

# A user-selected parent folder must create OrangeClient, never OneClient.
Replace-Required "packages/oneclient_core/src/settings/data_dir.rs" 'pub const FOLDER_NAME: &str = "OneClient";' 'pub const FOLDER_NAME: &str = "OrangeClient";'
Replace-Required "packages/oneclient_core/src/settings/data_dir.rs" "Couldn't work out where OneClient keeps its settings:" "Couldn't work out where Orange Client keeps its settings:"

# Remove the old saved Downloads\OneClient data-folder path on first OrangeClient startup.
# Rename the folder itself so metadata, Java downloads, instances and caches stay together.
$mainPath = Get-SourceFile "packages/oneclient_app/src/main.rs"
$mainText = [System.IO.File]::ReadAllText($mainPath)
$oldLoad = '    let settings = rt.block_on(oneclient_core::settings::store::load_settings(None));'
$newLoad = @'
    let mut settings = rt.block_on(oneclient_core::settings::store::load_settings(None));

    // Migrate a previously selected OneClient data folder to an OrangeClient-owned path.
    // This is the folder that contains metadata/java, instances, libraries and caches.
    if let Some(old_dir) = settings.data_dir.clone()
        && old_dir
            .file_name()
            .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("OneClient"))
    {
        let preferred = old_dir.with_file_name("OrangeClient");
        let mut new_dir = preferred.clone();
        let mut suffix = 1u32;

        // Never overwrite an existing OrangeClient data folder. Keep both sets of data
        // by importing the old folder into a uniquely named OrangeClient directory.
        while new_dir.exists() {
            new_dir = old_dir.with_file_name(format!("OrangeClient-Imported-{suffix}"));
            suffix += 1;
        }

        if old_dir.is_dir() {
            match std::fs::rename(&old_dir, &new_dir) {
                Ok(()) => {
                    tracing::info!(
                        from = %old_dir.display(),
                        to = %new_dir.display(),
                        "migrated the old OneClient data folder to OrangeClient"
                    );
                    settings.data_dir = Some(new_dir);
                    if let Err(err) = rt.block_on(
                        oneclient_core::settings::store::save_settings(&settings)
                    ) {
                        tracing::warn!(
                            "could not save the migrated OrangeClient data folder setting: {err}"
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        from = %old_dir.display(),
                        to = %new_dir.display(),
                        "could not rename the previous data folder; retaining its existing location: {err}"
                    );
                }
            }
        } else if preferred.is_dir() {
            // Recover if a previous run renamed the folder but could not save settings.
            settings.data_dir = Some(preferred);
            if let Err(err) = rt.block_on(
                oneclient_core::settings::store::save_settings(&settings)
            ) {
                tracing::warn!(
                    "could not save the recovered OrangeClient data folder setting: {err}"
                );
            }
        }
    }
'@
if ($mainText.Contains('Migrate a previously selected OneClient data folder to an OrangeClient-owned path.')) {
    Write-Host "Orange data-folder migration: already applied to main.rs."
} elseif ($mainText.Contains($oldLoad)) {
    $mainText = $mainText.Replace($oldLoad, $newLoad.TrimEnd())
    [System.IO.File]::WriteAllText($mainPath, $mainText, $utf8)
    Write-Host "Orange data-folder migration: added startup migration to main.rs."
} else {
    throw "Could not add Orange data-folder migration; settings load statement was not found."
}

# Branding checks are part of source assembly, so a build cannot ship with the old folder name.
$dataDirText = [System.IO.File]::ReadAllText((Get-SourceFile "packages/oneclient_core/src/settings/data_dir.rs"))
if (-not $dataDirText.Contains('pub const FOLDER_NAME: &str = "OrangeClient";')) {
    throw "Orange data-folder verification failed: FOLDER_NAME is not OrangeClient."
}
if ($dataDirText.Contains('pub const FOLDER_NAME: &str = "OneClient";')) {
    throw "Orange data-folder verification failed: the old OneClient folder name is still active."
}
$mainText = [System.IO.File]::ReadAllText($mainPath)
if (-not $mainText.Contains('Migrate a previously selected OneClient data folder to an OrangeClient-owned path.')) {
    throw "Orange data-folder verification failed: startup migration is missing."
}

Write-Host "OrangeClient data-folder branding and legacy-folder migration verified."
