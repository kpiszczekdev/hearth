//! A desktop shortcut to this copy of Hearth, made with Windows' own shell object,
//! so no installer is needed. The paths go in through the environment, never into
//! the script text, so no file name can change what the script does.

use anyhow::{Result, anyhow};

/// Whether this copy runs from a temporary folder, such as a zip opened without
/// extracting it first. A shortcut there would break as soon as Windows cleans up.
pub fn runs_from_temp() -> bool {
    let (Ok(exe), Ok(tmp)) = (std::env::current_exe(), std::env::var("TEMP")) else {
        return false;
    };
    let exe = exe.to_string_lossy().to_lowercase();
    exe.starts_with(&tmp.to_lowercase())
}

#[cfg(windows)]
pub fn add_to_desktop() -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if runs_from_temp() {
        return Err(anyhow!(
            "extract the zip to a folder first, then run Hearth from there"
        ));
    }
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| anyhow!("no folder for hearth.exe"))?;
    let script = "$d = [Environment]::GetFolderPath('Desktop'); \
         $s = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $d 'Hearth.lnk')); \
         $s.TargetPath = $env:HEARTH_EXE; $s.WorkingDirectory = $env:HEARTH_DIR; \
         $s.IconLocation = $env:HEARTH_EXE + ',0'; $s.Description = 'Hearth: voice and text chat'; \
         $s.Save()";
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("HEARTH_EXE", &exe)
        .env("HEARTH_DIR", dir)
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(anyhow!("Windows refused to write it"))
    }
}

#[cfg(not(windows))]
pub fn add_to_desktop() -> Result<()> {
    Err(anyhow!("only on Windows"))
}
