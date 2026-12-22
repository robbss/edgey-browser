use std::os::windows::process::CommandExt;
use std::process::Command;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
use windows_core::PCWSTR;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PROG_ID: &str = "EdgeyHTML";
const APP_NAME: &str = "Edgey";
const APP_DESC: &str = "Edgey Web Browser";
const APP_COMPANY: &str = "robbss";
const APP_AUMID: &str = "velopack.Edgey";
const CLIENT_BASE: &str = r"Software\Clients\StartMenuInternet\Edgey";
const CAPABILITIES_PATH: &str = r"Software\Clients\StartMenuInternet\Edgey\Capabilities";
const CLASSES_PROGID: &str = r"Software\Classes\EdgeyHTML";
const CLASSES_APP_EXE: &str = r"Software\Classes\Applications\edgey.exe";
const REGISTERED_APPS_PATH: &str = r"Software\RegisteredApplications";

const SUPPORTED_EXTS: &[&str] = &[
    ".htm", ".html", ".shtml", ".xht", ".xhtml", ".svg", ".webp", ".pdf",
];
const SUPPORTED_URL_SCHEMES: &[&str] = &["http", "https", "magnet"];

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn format_icon_value(exe: &str) -> String {
    format!("{exe},0")
}

pub fn format_open_url_command(exe: &str) -> String {
    format!("\"{exe}\" \"%1\"")
}

pub fn format_launch_command(exe: &str) -> String {
    format!("\"{exe}\"")
}

fn reg_create_key_write(subkey: &str) -> Result<HKEY, String> {
    let subkey_w = to_wide(subkey);
    let mut hkey = HKEY::default();
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if err != ERROR_SUCCESS {
        return Err(format!("RegCreateKeyExW failed ({}) for HKCU\\{subkey}", err.0));
    }
    Ok(hkey)
}

fn reg_set_sz(subkey: &str, value_name: Option<&str>, data: &str) -> Result<(), String> {
    let hkey = reg_create_key_write(subkey)?;
    let name_w = value_name.map(to_wide);
    let name_ptr = match &name_w {
        Some(w) => PCWSTR(w.as_ptr()),
        None => PCWSTR::null(),
    };
    let data_w = to_wide(data);
    let bytes =
        unsafe { std::slice::from_raw_parts(data_w.as_ptr() as *const u8, data_w.len() * 2) };
    let err = unsafe { RegSetValueExW(hkey, name_ptr, None, REG_SZ, Some(bytes)) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if err != ERROR_SUCCESS {
        return Err(format!(
            "RegSetValueExW(REG_SZ) failed ({}) for HKCU\\{subkey} [{:?}]",
            err.0, value_name
        ));
    }
    Ok(())
}

fn reg_set_dword(subkey: &str, value_name: &str, data: u32) -> Result<(), String> {
    let hkey = reg_create_key_write(subkey)?;
    let name_w = to_wide(value_name);
    let bytes = data.to_le_bytes();
    let err =
        unsafe { RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), None, REG_DWORD, Some(&bytes)) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if err != ERROR_SUCCESS {
        return Err(format!(
            "RegSetValueExW(REG_DWORD) failed ({}) for HKCU\\{subkey} [{value_name}]",
            err.0
        ));
    }
    Ok(())
}

fn reg_read_sz(subkey: &str, value_name: Option<&str>) -> Option<String> {
    let subkey_w = to_wide(subkey);
    let name_w = value_name.map(to_wide);
    let name_ptr = match &name_w {
        Some(w) => PCWSTR(w.as_ptr()),
        None => PCWSTR::null(),
    };
    let mut cb: u32 = 0;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            name_ptr,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut cb),
        )
    };
    if err != ERROR_SUCCESS || cb == 0 {
        return None;
    }
    let mut buf: Vec<u16> = vec![0; (cb as usize).div_ceil(2)];
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            name_ptr,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut cb),
        )
    };
    if err != ERROR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn notify_assoc_changed() {
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

/// Writes the complete set of Windows 11 HKCU browser registration entries for `exe`.
pub fn register_for_exe(exe: &str) -> Result<(), String> {
    let icon_val = format_icon_value(exe);
    let open_url_cmd = format_open_url_command(exe);
    let launch_cmd = format_launch_command(exe);
    let reinstall_cmd = format!("\"{exe}\" --register-default-browser");

    // ProgID: EdgeyHTML
    reg_set_sz(CLASSES_PROGID, None, "Edgey HTML Document")?;
    reg_set_sz(CLASSES_PROGID, Some("FriendlyTypeName"), "Edgey Web Document")?;
    reg_set_sz(CLASSES_PROGID, Some("URL Protocol"), "")?;
    reg_set_sz(CLASSES_PROGID, Some("AppUserModelId"), APP_AUMID)?;

    let prog_app = format!(r"{CLASSES_PROGID}\Application");
    reg_set_sz(&prog_app, Some("AppUserModelId"), APP_AUMID)?;
    reg_set_sz(&prog_app, Some("ApplicationName"), APP_NAME)?;
    reg_set_sz(&prog_app, Some("ApplicationDescription"), APP_DESC)?;
    reg_set_sz(&prog_app, Some("ApplicationIcon"), &icon_val)?;
    reg_set_sz(&prog_app, Some("ApplicationCompany"), APP_COMPANY)?;

    reg_set_sz(&format!(r"{CLASSES_PROGID}\DefaultIcon"), None, &icon_val)?;
    reg_set_sz(
        &format!(r"{CLASSES_PROGID}\shell\open\command"),
        None,
        &open_url_cmd,
    )?;

    // Applications\edgey.exe (Open With & Windows 11 app picker)
    reg_set_sz(CLASSES_APP_EXE, Some("FriendlyAppName"), APP_NAME)?;
    reg_set_sz(&format!(r"{CLASSES_APP_EXE}\DefaultIcon"), None, &icon_val)?;
    reg_set_sz(
        &format!(r"{CLASSES_APP_EXE}\shell\open\command"),
        None,
        &open_url_cmd,
    )?;
    let supported_types = format!(r"{CLASSES_APP_EXE}\SupportedTypes");
    for ext in SUPPORTED_EXTS {
        reg_set_sz(&supported_types, Some(ext), "")?;
    }

    // StartMenuInternet client entry + InstallInfo + Capabilities
    reg_set_sz(CLIENT_BASE, None, APP_NAME)?;
    reg_set_sz(&format!(r"{CLIENT_BASE}\DefaultIcon"), None, &icon_val)?;
    reg_set_sz(
        &format!(r"{CLIENT_BASE}\shell\open\command"),
        None,
        &launch_cmd,
    )?;

    let install_info = format!(r"{CLIENT_BASE}\InstallInfo");
    reg_set_dword(&install_info, "IconsVisible", 1)?;
    reg_set_sz(&install_info, Some("HideIconsCommand"), &launch_cmd)?;
    reg_set_sz(&install_info, Some("ShowIconsCommand"), &launch_cmd)?;
    reg_set_sz(&install_info, Some("ReinstallCommand"), &reinstall_cmd)?;

    reg_set_sz(CAPABILITIES_PATH, Some("ApplicationName"), APP_NAME)?;
    reg_set_sz(CAPABILITIES_PATH, Some("ApplicationDescription"), APP_DESC)?;
    reg_set_sz(CAPABILITIES_PATH, Some("ApplicationIcon"), &icon_val)?;

    reg_set_sz(
        &format!(r"{CAPABILITIES_PATH}\Startmenu"),
        Some("StartMenuInternet"),
        APP_NAME,
    )?;

    let url_assoc = format!(r"{CAPABILITIES_PATH}\URLAssociations");
    for scheme in SUPPORTED_URL_SCHEMES {
        reg_set_sz(&url_assoc, Some(scheme), PROG_ID)?;
    }

    let file_assoc = format!(r"{CAPABILITIES_PATH}\FileAssociations");
    for ext in SUPPORTED_EXTS {
        reg_set_sz(&file_assoc, Some(ext), PROG_ID)?;
    }

    // RegisteredApplications
    reg_set_sz(REGISTERED_APPS_PATH, Some(APP_NAME), CAPABILITIES_PATH)?;

    notify_assoc_changed();
    Ok(())
}

/// Ensures Edgey is registered in HKCU for the current executable path.
/// Uses a fast-path registry read so normal startups avoid unnecessary writes.
pub fn ensure_registered_hkcu() -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Could not resolve exe path: {e}"))?
        .to_string_lossy()
        .to_string();
    let expected_open_cmd = format_open_url_command(&exe);

    let reg_app_ok =
        reg_read_sz(REGISTERED_APPS_PATH, Some(APP_NAME)).as_deref() == Some(CAPABILITIES_PATH);
    let startmenu_ok = reg_read_sz(
        &format!(r"{CAPABILITIES_PATH}\Startmenu"),
        Some("StartMenuInternet"),
    )
    .as_deref()
        == Some(APP_NAME);
    let app_name_ok = reg_read_sz(
        &format!(r"{CLASSES_PROGID}\Application"),
        Some("ApplicationName"),
    )
    .as_deref()
        == Some(APP_NAME);
    let open_cmd_ok = reg_read_sz(&format!(r"{CLASSES_PROGID}\shell\open\command"), None).as_deref()
        == Some(expected_open_cmd.as_str());

    if reg_app_ok && startmenu_ok && app_name_ok && open_cmd_ok {
        return Ok(());
    }

    register_for_exe(&exe)
}

/// Force-refreshes Edgey's HKCU browser registration for the current executable path.
pub fn force_register_hkcu() -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Could not resolve exe path: {e}"))?
        .to_string_lossy()
        .to_string();
    register_for_exe(&exe)
}

/// Force-refreshes Edgey's HKCU browser registration (no Admin/UAC required) and opens
/// Windows Default Apps directly to Edgey.
pub fn register_default_browser_hkcu() -> Result<(), String> {
    force_register_hkcu()?;

    let _ = Command::new("cmd.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "/C",
            "start",
            "",
            "ms-settings:defaultapps?registeredAppUser=Edgey",
        ])
        .spawn();

    Ok(())
}

/// Best-effort removal of Edgey's HKCU default browser registration on uninstall.
pub fn unregister_default_browser_hkcu() {
    let reg_apps_w = to_wide(REGISTERED_APPS_PATH);
    let app_name_w = to_wide(APP_NAME);
    unsafe {
        let _ = RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(reg_apps_w.as_ptr()),
            PCWSTR(app_name_w.as_ptr()),
        );
    }

    for subkey in [CLIENT_BASE, CLASSES_PROGID, CLASSES_APP_EXE] {
        let subkey_w = to_wide(subkey);
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr()));
        }
    }

    notify_assoc_changed();
}

/// Returns true if Edgey is currently the user's default handler for http or https.
pub fn is_default_browser() -> bool {
    let https_prog = reg_read_sz(
        r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice",
        Some("ProgId"),
    );
    if https_prog
        .as_deref()
        .is_some_and(|p| p.eq_ignore_ascii_case(PROG_ID))
    {
        return true;
    }
    let http_prog = reg_read_sz(
        r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\http\UserChoice",
        Some("ProgId"),
    );
    http_prog
        .as_deref()
        .is_some_and(|p| p.eq_ignore_ascii_case(PROG_ID))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_icon_and_open_commands() {
        let exe = r"C:\Users\me\AppData\Local\Edgey\current\edgey.exe";
        assert_eq!(
            format_icon_value(exe),
            r"C:\Users\me\AppData\Local\Edgey\current\edgey.exe,0"
        );
        assert_eq!(
            format_open_url_command(exe),
            r#""C:\Users\me\AppData\Local\Edgey\current\edgey.exe" "%1""#
        );
        assert_eq!(
            format_launch_command(exe),
            r#""C:\Users\me\AppData\Local\Edgey\current\edgey.exe""#
        );
    }

    #[test]
    fn is_default_browser_check_does_not_panic() {
        let _ = is_default_browser();
    }
}
