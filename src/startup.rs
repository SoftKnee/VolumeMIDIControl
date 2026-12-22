use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Startup, IShellLinkW, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath, ShellLink,
};
use windows::core::{Interface, PCWSTR, w};

pub const LOGON_ARGUMENT: &str = "--windows-logon";

pub fn enabled() -> windows::core::Result<bool> {
    Ok(shortcut_path()?.try_exists()?)
}

pub fn set_enabled(enabled: bool) -> windows::core::Result<()> {
    let path = shortcut_path()?;
    if enabled {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        write_shortcut(&path, &std::env::current_exe()?)
    } else {
        remove_shortcut(&path)
    }
}

fn shortcut_path() -> windows::core::Result<PathBuf> {
    // Windows allocates the path with the COM task allocator.
    unsafe {
        let value = SHGetKnownFolderPath(&FOLDERID_Startup, KF_FLAG_DONT_VERIFY, None)?;
        let folder = OsString::from_wide(value.as_wide());
        CoTaskMemFree(Some(value.0.cast()));
        Ok(PathBuf::from(folder).join("VolumeMIDIControl.lnk"))
    }
}

fn write_shortcut(path: &Path, exe: &Path) -> windows::core::Result<()> {
    let target = wide_path(exe);
    let destination = wide_path(path);
    // The UI thread has already initialized COM.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(target.as_ptr()))?;
        if let Some(directory) = exe.parent() {
            let directory = wide_path(directory);
            link.SetWorkingDirectory(PCWSTR(directory.as_ptr()))?;
        }
        let args: Vec<u16> = LOGON_ARGUMENT.encode_utf16().chain([0]).collect();
        link.SetArguments(PCWSTR(args.as_ptr()))?;
        link.SetDescription(w!("Start Volume MIDI Control at Windows logon"))?;
        let file: IPersistFile = link.cast()?;
        file.Save(PCWSTR(destination.as_ptr()), true)
    }
}

fn remove_shortcut(path: &Path) -> windows::core::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, STGM_READ,
    };

    #[test]
    fn writes_and_removes_a_windows_shortcut() -> windows::core::Result<()> {
        let exe = std::env::current_exe()?;
        let path = std::env::temp_dir().join(format!(
            "VolumeMIDIControl shortcut test {}.lnk",
            std::process::id()
        ));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let result = (|| {
                write_shortcut(&path, &exe)?;
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                let file: IPersistFile = link.cast()?;
                let path_wide = wide_path(&path);
                file.Load(PCWSTR(path_wide.as_ptr()), STGM_READ)?;
                let mut args = [0; 128];
                link.GetArguments(&mut args)?;
                assert!(
                    args.starts_with(&LOGON_ARGUMENT.encode_utf16().chain([0]).collect::<Vec<_>>())
                );
                Ok(())
            })();
            CoUninitialize();
            let cleanup = remove_shortcut(&path);
            assert!(!path.exists());
            result.and(cleanup)
        }
    }
}
