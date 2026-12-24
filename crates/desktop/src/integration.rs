//! Opt-in per-user desktop integration for the AppImage build.
//!
//! The AppImage runtime never touches the desktop on its own. A user can
//! explicitly run the AppImage with `--integrate-desktop`, which writes a
//! launcher that points at the AppImage's actual path, and can later remove it
//! with `--remove-desktop-integration`.

use std::fs;
use std::path::{Path, PathBuf};

const APP_ID: &str = "io.github.mdvault.MDVault";
const DESKTOP_TEMPLATE: &str = include_str!("../../../packaging/io.github.mdvault.MDVault.desktop");
const FALLBACK_SVG: &[u8] = include_bytes!(
    "../../../packaging/icons/hicolor/scalable/apps/io.github.mdvault.MDVault.svg"
);
const FALLBACK_PNG: &[u8] =
    include_bytes!("../../../packaging/icons/hicolor/256x256/apps/io.github.mdvault.MDVault.png");
const PNG_SIZES: &[u16] = &[16, 24, 32, 48, 64, 128, 256, 512];

fn home_dir() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".to_owned())
}

fn data_home() -> Result<PathBuf, String> {
    match std::env::var_os("XDG_DATA_HOME") {
        Some(value) if !value.is_empty() => {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                Ok(path)
            } else {
                Ok(home_dir()?.join(".local/share"))
            }
        }
        _ => Ok(home_dir()?.join(".local/share")),
    }
}

fn quote_exec_argument(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for ch in text.chars() {
        match ch {
            '%' => quoted.push_str("%%"),
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

fn require_appimage() -> Result<(PathBuf, Option<PathBuf>), String> {
    let appimage = std::env::var_os("APPIMAGE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            "desktop integration is only available when MD Vault runs from its AppImage".to_owned()
        })?;
    if !appimage.is_file() {
        return Err(format!(
            "the AppImage path from APPIMAGE does not exist: {}",
            appimage.display()
        ));
    }
    let app_dir = std::env::var_os("APPDIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    Ok((appimage, app_dir))
}

fn icon_destinations(data_home: &Path) -> Vec<PathBuf> {
    let mut destinations = Vec::new();
    for size in PNG_SIZES {
        destinations.push(
            data_home
                .join("icons")
                .join("hicolor")
                .join(format!("{size}x{size}"))
                .join("apps")
                .join(format!("{APP_ID}.png")),
        );
    }
    destinations.push(
        data_home
            .join("icons")
            .join("hicolor")
            .join("scalable")
            .join("apps")
            .join(format!("{APP_ID}.svg")),
    );
    destinations
}

fn install_icon_file(source: &Path, destination: &Path) -> Result<(), String> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
    }
    fs::copy(source, destination).map_err(|err| {
        format!(
            "could not install icon {} -> {}: {err}",
            source.display(),
            destination.display()
        )
    })?;
    Ok(())
}

fn install_icons(data_home: &Path, app_dir: Option<&Path>) -> Result<(), String> {
    if let Some(app_dir) = app_dir {
        let source_root = app_dir
            .join("usr")
            .join("share")
            .join("icons")
            .join("hicolor");
        if source_root.is_dir() {
            let mut installed = false;
            for size in PNG_SIZES {
                let relative = Path::new(&format!("{size}x{size}"))
                    .join("apps")
                    .join(format!("{APP_ID}.png"));
                let source = source_root.join(&relative);
                if source.is_file() {
                    install_icon_file(&source, &data_home.join("icons/hicolor").join(&relative))?;
                    installed = true;
                }
            }
            let svg_relative = Path::new("scalable")
                .join("apps")
                .join(format!("{APP_ID}.svg"));
            let svg_source = source_root.join(&svg_relative);
            if svg_source.is_file() {
                install_icon_file(
                    &svg_source,
                    &data_home.join("icons/hicolor").join(&svg_relative),
                )?;
                installed = true;
            }
            if installed {
                return Ok(());
            }
        }
    }

    // Fallback for a trimmed AppDir: write the embedded master assets.
    let png_dest = data_home
        .join("icons/hicolor/256x256/apps")
        .join(format!("{APP_ID}.png"));
    let svg_dest = data_home
        .join("icons/hicolor/scalable/apps")
        .join(format!("{APP_ID}.svg"));
    if let Some(parent) = png_dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
    }
    fs::write(&png_dest, FALLBACK_PNG)
        .map_err(|err| format!("could not write {}: {err}", png_dest.display()))?;
    if let Some(parent) = svg_dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
    }
    fs::write(&svg_dest, FALLBACK_SVG)
        .map_err(|err| format!("could not write {}: {err}", svg_dest.display()))?;
    Ok(())
}

/// Install the per-user desktop entry and icons for the running AppImage.
pub fn integrate_desktop() -> Result<PathBuf, String> {
    let (appimage, app_dir) = require_appimage()?;
    let data_home = data_home()?;
    let applications = data_home.join("applications");
    fs::create_dir_all(&applications)
        .map_err(|err| format!("could not create {}: {err}", applications.display()))?;

    install_icons(&data_home, app_dir.as_deref())?;

    let exec_line = format!("Exec={} %f", quote_exec_argument(&appimage));
    let desktop = DESKTOP_TEMPLATE.replace("Exec=md-vault %f", &exec_line);
    let destination = applications.join(format!("{APP_ID}.desktop"));
    fs::write(&destination, desktop)
        .map_err(|err| format!("could not write {}: {err}", destination.display()))?;
    Ok(destination)
}

/// Remove the launcher and icons installed by [`integrate_desktop`].
pub fn remove_desktop_integration() -> Result<Vec<PathBuf>, String> {
    let data_home = data_home()?;
    let mut removed = Vec::new();
    let desktop = data_home
        .join("applications")
        .join(format!("{APP_ID}.desktop"));
    match fs::remove_file(&desktop) {
        Ok(()) => removed.push(desktop),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("could not remove {}: {err}", desktop.display())),
    }
    for path in icon_destinations(&data_home) {
        match fs::remove_file(&path) {
            Ok(()) => removed.push(path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("could not remove {}: {err}", path.display())),
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::quote_exec_argument;

    #[test]
    fn exec_path_quoting_escapes_field_codes_and_reserved_characters() {
        let path = std::path::Path::new("/tmp/My $Vault `x` \"100%\" \\ app/md-vault.AppImage");
        assert_eq!(
            quote_exec_argument(path),
            "\"/tmp/My \\$Vault \\`x\\` \\\"100%%\\\" \\\\ app/md-vault.AppImage\""
        );
    }
}
