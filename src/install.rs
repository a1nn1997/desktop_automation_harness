//! Linux desktop installation for the `harness` app.
//!
//! `harness install` copies the running executable into `~/.local/bin/harness`
//! (plus `harness-ui` when the desktop UI is built in), writes a freedesktop
//! `.desktop` entry into `~/.local/share/applications` and installs an icon, so
//! "Ann Harness" appears in the application launcher. With the UI feature the
//! launcher opens the GUI window (`harness ui`); otherwise (or with
//! `--terminal`) it opens the interactive CLI in a terminal.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::home_dir;

const ICON_SVG: &str = include_str!("../assets/harness.svg");
const DESKTOP_FILE_NAME: &str = "harness.desktop";

#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    /// Force a terminal launcher (`Terminal=true`, running `harness` as a CLI) even if the UI is built in.
    pub terminal: bool,
    pub bin_dir: Option<PathBuf>,
    pub desktop_dir: Option<PathBuf>,
    pub icon_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallReport {
    pub binary: PathBuf,
    pub binary_copied: bool,
    /// `harness-ui` (installed alongside `harness` when built with the UI feature).
    pub ui_binary: Option<PathBuf>,
    pub ui_binary_copied: bool,
    pub desktop_file: PathBuf,
    pub icon: PathBuf,
    /// "ui" (graphical window) or "terminal" (interactive CLI in a terminal)
    pub launch_mode: String,
    pub desktop_exec: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UninstallReport {
    pub removed: Vec<PathBuf>,
    pub missing: Vec<PathBuf>,
}

fn xdg_data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local").join("share"))
}

pub fn default_bin_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("HARNESS_BIN_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    home_dir().join(".local").join("bin")
}

pub fn default_desktop_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("HARNESS_DESKTOP_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    xdg_data_home().join("applications")
}

pub fn default_icon_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("HARNESS_ICON_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    xdg_data_home()
        .join("icons")
        .join("hicolor")
        .join("scalable")
        .join("apps")
}

/// Quote one Exec argument per the freedesktop Desktop Entry spec.
fn quote_exec_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || "\"'\\><~|&;$*?#()`".contains(c));
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        if matches!(ch, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn desktop_exec_line(binary: &Path, use_ui: bool) -> String {
    let mut parts = vec![quote_exec_arg(&binary.to_string_lossy())];
    if use_ui {
        parts.push("ui".to_string());
    }
    parts.join(" ")
}

/// Render the `.desktop` entry for the given launcher mode.
pub fn desktop_entry(binary: &Path, use_ui: bool, terminal: bool) -> String {
    let exec = desktop_exec_line(binary, use_ui && !terminal);
    let terminal_flag = terminal || !use_ui;
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=Ann Harness\n\
         GenericName=MCP IDE\n\
         Comment=Ann Harness: unified MCP IDE with autonomous co-work, Design Studio, Projects, Work, Freefall, plugins, agents, plans and tasks\n\
         Exec={exec}\n\
         Icon=harness\n\
         Terminal={terminal_flag}\n\
         Categories=Development;IDE;\n\
         Keywords=mcp;ide;agent;ann;harness;cowork;projects;design;freefall;cli;\n\
         StartupNotify=false\n\
         StartupWMClass=harness\n"
    )
}

fn is_running_from(src: &Path, dest: &Path) -> bool {
    match (std::fs::canonicalize(src), std::fs::canonicalize(dest)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

fn copy_executable(src: &Path, dest: &Path) -> Result<()> {
    let parent = dest
        .parent()
        .ok_or_else(|| anyhow::anyhow!("invalid binary destination {}", dest.display()))?;
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let tmp = dest.with_file_name(format!(
        "{}.tmp-{}",
        dest.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "harness".into()),
        std::process::id()
    ));
    std::fs::copy(src, &tmp)
        .with_context(|| format!("copying {} -> {}", src.display(), tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .with_context(|| format!("chmod +x {}", tmp.display()))?;
    }
    std::fs::rename(&tmp, dest).with_context(|| format!("installing {}", dest.display()))?;
    Ok(())
}

fn refresh_desktop_database(desktop_dir: &Path) {
    let _ = std::process::Command::new("update-desktop-database")
        .arg(desktop_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Install the current executable + desktop launcher. Returns where everything went.
pub fn install(opts: &InstallOptions) -> Result<InstallReport> {
    let src = std::env::current_exe().context("locating the running harness executable")?;
    let bin_dir = opts.bin_dir.clone().unwrap_or_else(default_bin_dir);
    let desktop_dir = opts.desktop_dir.clone().unwrap_or_else(default_desktop_dir);
    let icon_dir = opts.icon_dir.clone().unwrap_or_else(default_icon_dir);

    let dest_bin = bin_dir.join(exe_name("harness"));
    let binary_copied = if is_running_from(&src, &dest_bin) {
        false
    } else {
        copy_executable(&src, &dest_bin)?;
        true
    };

    // Install the standalone `harness-ui` launcher next to `harness` when the
    // desktop UI is part of this build and the sibling binary is available.
    let mut ui_binary = None;
    let mut ui_binary_copied = false;
    if cfg!(feature = "ui") && !opts.terminal {
        let dest_ui = bin_dir.join(exe_name("harness-ui"));
        let sibling_ui = src.with_file_name(exe_name("harness-ui"));
        if sibling_ui.is_file() && !is_running_from(&sibling_ui, &dest_ui) {
            copy_executable(&sibling_ui, &dest_ui)?;
            ui_binary_copied = true;
            ui_binary = Some(dest_ui);
        } else if dest_ui.is_file() || is_running_from(&sibling_ui, &dest_ui) {
            ui_binary = Some(dest_ui);
        }
    }

    let use_ui = cfg!(feature = "ui") && !opts.terminal;
    let terminal = opts.terminal || !cfg!(feature = "ui");
    let entry = desktop_entry(&dest_bin, use_ui, terminal);
    std::fs::create_dir_all(&desktop_dir)
        .with_context(|| format!("creating {}", desktop_dir.display()))?;
    let desktop_file = desktop_dir.join(DESKTOP_FILE_NAME);
    std::fs::write(&desktop_file, entry)
        .with_context(|| format!("writing {}", desktop_file.display()))?;

    std::fs::create_dir_all(&icon_dir)
        .with_context(|| format!("creating {}", icon_dir.display()))?;
    let icon = icon_dir.join("harness.svg");
    std::fs::write(&icon, ICON_SVG).with_context(|| format!("writing {}", icon.display()))?;

    refresh_desktop_database(&desktop_dir);

    Ok(InstallReport {
        binary: dest_bin.clone(),
        binary_copied,
        ui_binary,
        ui_binary_copied,
        desktop_file,
        icon,
        launch_mode: if use_ui {
            "ui".into()
        } else {
            "terminal".into()
        },
        desktop_exec: desktop_exec_line(&dest_bin, use_ui && !terminal),
    })
}

/// Remove the installed binary, desktop entry and icon.
pub fn uninstall(opts: &InstallOptions) -> Result<UninstallReport> {
    let bin_dir = opts.bin_dir.clone().unwrap_or_else(default_bin_dir);
    let desktop_dir = opts.desktop_dir.clone().unwrap_or_else(default_desktop_dir);
    let icon_dir = opts.icon_dir.clone().unwrap_or_else(default_icon_dir);
    let targets = [
        desktop_dir.join(DESKTOP_FILE_NAME),
        icon_dir.join("harness.svg"),
        bin_dir.join(exe_name("harness")),
        bin_dir.join(exe_name("harness-ui")),
    ];
    let mut removed = Vec::new();
    let mut missing = Vec::new();
    for target in targets {
        match std::fs::remove_file(&target) {
            Ok(()) => removed.push(target),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing.push(target),
            Err(e) => return Err(e).with_context(|| format!("removing {}", target.display())),
        }
    }
    refresh_desktop_database(&desktop_dir);
    Ok(UninstallReport { removed, missing })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_terminal_launcher() {
        let entry = desktop_entry(Path::new("/home/me/.local/bin/harness"), false, true);
        assert!(entry.contains("Name=Ann Harness\n"), "{entry}");
        assert!(
            entry.contains("Exec=/home/me/.local/bin/harness\n"),
            "{entry}"
        );
        assert!(entry.contains("Terminal=true\n"), "{entry}");
        assert!(entry.contains("Icon=harness\n"), "{entry}");
        assert!(entry.contains("Categories=Development;IDE;\n"), "{entry}");
    }

    #[test]
    fn desktop_entry_gui_launcher() {
        let entry = desktop_entry(Path::new("/home/me/.local/bin/harness"), true, false);
        assert!(
            entry.contains("Exec=/home/me/.local/bin/harness ui\n"),
            "{entry}"
        );
        assert!(entry.contains("Terminal=false\n"), "{entry}");
    }

    #[test]
    fn desktop_entry_quotes_paths_with_spaces() {
        let entry = desktop_entry(Path::new("/home/my user/bin/harness"), true, false);
        assert!(
            entry.contains("Exec=\"/home/my user/bin/harness\" ui\n"),
            "{entry}"
        );
        let entry = desktop_entry(Path::new("/opt/har$ness/harness"), false, true);
        assert!(
            entry.contains("Exec=\"/opt/har\\$ness/harness\"\n"),
            "{entry}"
        );
    }

    #[test]
    fn icon_is_valid_svg() {
        assert!(ICON_SVG.contains("<svg"));
        assert!(ICON_SVG.contains("</svg>"));
    }
}
