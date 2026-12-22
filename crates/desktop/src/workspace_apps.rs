//! Windows directory launchers from the 0.2.2-rc.5 open-in-app catalog.
//! Discovery reads the registry directly. Only an explicit Open launches an app.
use super::{Cancellation, Image, ImageFormat};
use dshr_plugin_host::profile::{active_builtin_override, local_builtin_overrides};
use std::{
    collections::HashMap,
    env,
    ffi::OsStr,
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Arc,
};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
};

fn installed() -> Vec<(String, PathBuf, PathBuf)> {
    let mut result = Vec::new();
    for (hive, branch) in [
        (HKEY_CURRENT_USER, r"Software"),
        (HKEY_LOCAL_MACHINE, r"Software"),
        (HKEY_LOCAL_MACHINE, r"Software\WOW6432Node"),
    ] {
        let Ok(root) = RegKey::predef(hive).open_subkey(format!(
            r"{branch}\Microsoft\Windows\CurrentVersion\Uninstall"
        )) else {
            continue;
        };
        for id in root.enum_keys().flatten() {
            let Ok(row) = root.open_subkey(id) else {
                continue;
            };
            let Ok(name) = row.get_value::<String, _>("DisplayName") else {
                continue;
            };
            let location = row
                .get_value::<String, _>("InstallLocation")
                .unwrap_or_default();
            let icon = row
                .get_value::<String, _>("DisplayIcon")
                .unwrap_or_default();
            let exe = icon.split(',').next().unwrap_or_default().trim_matches('"');
            result.push((
                name,
                PathBuf::from(location.trim_matches('"')),
                PathBuf::from(exe),
            ));
        }
    }
    result
}

fn path_of(exe: &str) -> Option<PathBuf> {
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .find_map(|hive| {
            let key = RegKey::predef(hive)
                .open_subkey(format!(
                    r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe}"
                ))
                .ok()?;
            let path = PathBuf::from(key.get_value::<String, _>("").ok()?.trim_matches('"'));
            valid(&path).then_some(path)
        })
}

fn valid(path: &Path) -> bool {
    path.is_absolute()
        && path
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case("exe"))
        && path.is_file()
}

fn scan(parent: &Path, prefix: &str, exe: &str) -> Option<PathBuf> {
    let mut dirs: Vec<_> = std::fs::read_dir(parent)
        .ok()?
        .flatten()
        .filter(|dir| dir.file_name().to_string_lossy().starts_with(prefix))
        .map(|dir| dir.path())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .rev()
        .map(|dir| dir.join(exe))
        .find(|path| {
            valid(path)
                && path.file_name().is_some_and(|name| {
                    Path::new(exe)
                        .file_name()
                        .is_some_and(|expected| name.eq_ignore_ascii_case(expected))
                })
        })
}

fn discover() -> Vec<(&'static str, PathBuf)> {
    let local = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default());
    let pf = PathBuf::from(env::var_os("ProgramFiles").unwrap_or_default());
    let root = PathBuf::from(env::var_os("SystemRoot").unwrap_or_default());
    let records = installed();
    let mut apps = vec![("explorer", root.join("explorer.exe"))];
    let lookup = |prefix: &str, exe: &str| {
        records
            .iter()
            .filter(|(name, _, _)| name.starts_with(prefix))
            .flat_map(|(_, dir, icon)| [dir.join(exe), icon.clone()])
            .find(|path| valid(path))
    };
    let mut add = |id, path: Option<PathBuf>| {
        if let Some(path) = path {
            apps.push((id, path));
        }
    };
    for (id, name, exe) in [
        ("cursor", "Cursor", "Cursor.exe"),
        ("vscode", "Microsoft Visual Studio Code", "Code.exe"),
        (
            "vscodeinsiders",
            "Microsoft Visual Studio Code Insiders",
            "Code - Insiders.exe",
        ),
        ("windsurf", "Windsurf", "Windsurf.exe"),
        ("sublimetext", "Sublime Text", "sublime_text.exe"),
        ("androidstudio", "Android Studio", "bin/studio64.exe"),
    ] {
        let folder = match id {
            "vscode" => "Microsoft VS Code",
            "vscodeinsiders" => "Microsoft VS Code Insiders",
            "androidstudio" => "Android/Android Studio",
            _ => name,
        };
        add(
            id,
            path_of(exe).or_else(|| lookup(name, exe)).or_else(|| {
                [local.join("Programs"), pf.clone()]
                    .into_iter()
                    .map(|p| p.join(folder).join(exe))
                    .find(|p| valid(p))
            }),
        );
    }
    for (id, name, product) in [
        ("intellij", "IntelliJ IDEA", "idea"),
        ("pycharm", "PyCharm", "pycharm"),
        ("webstorm", "WebStorm", "webstorm"),
        ("phpstorm", "PhpStorm", "phpstorm"),
        ("goland", "GoLand", "goland"),
        ("rider", "Rider", "rider"),
        ("rustrover", "RustRover", "rustrover"),
    ] {
        let exe = format!("bin/{product}64.exe");
        add(
            id,
            scan(&pf.join("JetBrains"), name, &exe).or_else(|| lookup(name, &exe)),
        );
    }
    add(
        "fork",
        lookup("Fork", "Fork.exe")
            .or_else(|| Some(local.join("Fork/Fork.exe")).filter(|p| valid(p))),
    );
    add(
        "github",
        scan(&local.join("GitHubDesktop"), "app-", "GitHubDesktop.exe"),
    );
    add(
        "sublimemerge",
        path_of("sublime_merge.exe")
            .or_else(|| lookup("Sublime Merge", "sublime_merge.exe"))
            .or_else(|| Some(pf.join("Sublime Merge/sublime_merge.exe")).filter(|p| valid(p))),
    );
    add(
        "windowsterminal",
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .map(|p| p.join("wt.exe"))
            .find(|p| valid(p)),
    );
    add(
        "gitbash",
        lookup("Git version", "git-bash.exe")
            .or_else(|| Some(pf.join("Git/git-bash.exe")).filter(|p| valid(p))),
    );
    apps
}

fn enabled(home: &Path) -> io::Result<bool> {
    let plugin = ("open-in-app", "@deepseek-ai/dsh-host-open-in-app");
    let entries = local_builtin_overrides(
        &home.join("official-desktop/profiles/desktop/cordis.patch.yml"),
        &[plugin],
    )?;
    Ok(active_builtin_override(&entries, plugin).is_some())
}

pub(super) fn catalog_with_paths(home: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    if !enabled(home)? {
        return Ok(Vec::new());
    }
    Ok(discover()
        .into_iter()
        .map(|(id, path)| (id.to_owned(), path))
        .collect())
}

#[cfg(test)]
pub(super) fn catalog(home: &Path) -> io::Result<Vec<String>> {
    Ok(catalog_with_paths(home)?
        .into_iter()
        .map(|(id, _)| id)
        .collect())
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

pub(super) fn open(home: &Path, id: &str, directory: &Path) -> io::Result<()> {
    if !directory.is_absolute() || !directory.is_dir() {
        return Err(io::ErrorKind::NotFound.into());
    }
    if !enabled(home)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let (_, exe) = discover()
        .into_iter()
        .find(|(key, _)| *key == id)
        .ok_or(io::ErrorKind::NotFound)?;
    if id == "explorer" {
        let path = wide(directory.as_os_str());
        // SAFETY: both input strings are NUL-terminated and valid throughout this call.
        let result = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                windows_sys::w!("open"),
                path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        };
        if result as usize <= 32 {
            return Err(io::Error::other("无法打开工作区。"));
        }
        return Ok(());
    }
    let mut launch = std::process::Command::new(exe);
    if id == "windowsterminal" {
        launch.arg("-d");
    }
    if id == "gitbash" {
        let mut arg = std::ffi::OsString::from("--cd=");
        arg.push(directory);
        launch.arg(arg);
    } else {
        launch.arg(directory);
    }
    launch.spawn()?;
    Ok(())
}

pub(super) fn icons(
    discovered: &[(String, PathBuf)],
    apps: &[String],
    cancel: &Cancellation,
) -> HashMap<String, Arc<Image>> {
    let owned;
    let entries = if discovered.is_empty() && !apps.is_empty() {
        owned = discover()
            .into_iter()
            .map(|(id, path)| (id.to_owned(), path))
            .collect::<Vec<_>>();
        owned.as_slice()
    } else {
        discovered
    };
    entries
        .iter()
        .take_while(|_| !cancel.is_cancelled())
        .filter_map(|(id, path)| {
            if !apps.iter().any(|key| key == id) {
                return None;
            }
            let png = icon(path)?;
            Some((
                id.clone(),
                Arc::new(Image::from_bytes(ImageFormat::Png, png)),
            ))
        })
        .collect()
}

fn icon(path: &Path) -> Option<Vec<u8>> {
    use image::ImageEncoder;
    use windows_sys::Win32::{
        Graphics::Gdi::*,
        UI::{Shell::ExtractIconExW, WindowsAndMessaging::*},
    };
    let name = wide(path.as_os_str());
    let mut pixels = [0u8; 32 * 32 * 4];
    // SAFETY: draw into a 32-bit top-down DIB of exactly the output size. Restore the
    // previous selected object before freeing the bitmap and release every owned handle.
    unsafe {
        let mut icon = std::ptr::null_mut();
        if ExtractIconExW(name.as_ptr(), 0, &mut icon, std::ptr::null_mut(), 1) != 1
            || icon.is_null()
        {
            return None;
        }
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = 32;
        info.bmiHeader.biHeight = -32;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut data = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            dc,
            &info,
            DIB_RGB_COLORS,
            &mut data,
            std::ptr::null_mut(),
            0,
        );
        if !dc.is_null() && !bitmap.is_null() && !data.is_null() {
            let old = SelectObject(dc, bitmap);
            std::ptr::write_bytes(data.cast::<u8>(), 0, pixels.len());
            if DrawIconEx(dc, 0, 0, icon, 32, 32, 0, std::ptr::null_mut(), DI_NORMAL) != 0 {
                GdiFlush();
                std::ptr::copy_nonoverlapping(data.cast::<u8>(), pixels.as_mut_ptr(), pixels.len());
            }
            SelectObject(dc, old);
        }
        DeleteObject(bitmap);
        DeleteDC(dc);
        DestroyIcon(icon);
    }
    if pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        return None;
    }
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        let alpha = pixel[3] as u16;
        if alpha > 0 && alpha < 255 {
            for c in &mut pixel[..3] {
                *c = ((*c as u16 * 255) / alpha).min(255) as u8;
            }
        }
    }
    let mut png = vec![];
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&pixels, 32, 32, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}
