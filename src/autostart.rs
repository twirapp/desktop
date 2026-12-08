//! Cross-platform "Launch at Login" autostart registration (Linux XDG, macOS LaunchAgent, Windows Registry).

use anyhow::Result;

/// Resolves the best launchable executable path (prefers `$APPIMAGE` on Linux when packaged).
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn launch_executable_path() -> Result<String> {
    #[cfg(target_os = "linux")]
    if let Ok(appimage) = std::env::var("APPIMAGE")
        && !appimage.trim().is_empty()
    {
        return Ok(appimage);
    }
    let exe = std::env::current_exe()?;
    Ok(exe.to_string_lossy().into_owned())
}

/// Enables or disables automatic launch of Twir Desktop on OS login.
pub fn set_launch_at_login(enabled: bool) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config"))
            })
            .ok_or_else(|| anyhow::anyhow!("could not determine XDG config directory"))?;
        let dir = base.join("autostart");
        let file = dir.join("twir-desktop.desktop");
        if enabled {
            let exe = launch_executable_path()?;
            std::fs::create_dir_all(&dir)?;
            let contents = format!(
                "[Desktop Entry]\nType=Application\nName=Twir Desktop\nComment=Native GPUI companion for Twir\nExec=\"{exe}\"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
            );
            std::fs::write(&file, contents)?;
        } else if file.exists() {
            std::fs::remove_file(&file)?;
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .ok_or_else(|| anyhow::anyhow!("could not determine HOME directory"))?;
        let dir = home.join("Library/LaunchAgents");
        let file = dir.join("app.twir.desktop.plist");
        if enabled {
            let exe = launch_executable_path()?;
            std::fs::create_dir_all(&dir)?;
            let contents = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>app.twir.desktop</string>\n  <key>ProgramArguments</key><array><string>{exe}</string></array>\n  <key>RunAtLoad</key><true/>\n</dict></plist>\n"
            );
            std::fs::write(&file, contents)?;
        } else if file.exists() {
            std::fs::remove_file(&file)?;
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const REG_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        const VALUE_NAME: &str = "TwirDesktop";

        let mut cmd = std::process::Command::new("reg");
        cmd.creation_flags(CREATE_NO_WINDOW);
        if enabled {
            let exe = launch_executable_path()?;
            cmd.args([
                "add",
                REG_KEY,
                "/v",
                VALUE_NAME,
                "/t",
                "REG_SZ",
                "/d",
                &format!("\"{exe}\""),
                "/f",
            ]);
        } else {
            cmd.args(["delete", REG_KEY, "/v", VALUE_NAME, "/f"]);
        }
        let status = cmd.status()?;
        if enabled && !status.success() {
            anyhow::bail!("reg add failed with status {status}");
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = enabled;
        anyhow::bail!("autostart is not supported on this operating system")
    }
}
