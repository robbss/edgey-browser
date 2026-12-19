use std::os::windows::process::CommandExt;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn reg_add(key: &str, value_name: Option<&str>, data: &str) -> Result<(), String> {
    let mut cmd = Command::new("reg.exe");
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.args(["add", key]);
    match value_name {
        Some(name) => {
            cmd.args(["/v", name]);
        }
        None => {
            cmd.arg("/ve");
        }
    }
    cmd.args(["/t", "REG_SZ", "/d", data, "/f"]);
    let status = cmd.status().map_err(|e| format!("reg.exe failed: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("reg.exe exited with {status} for {key}"))
    }
}

/// Registers Edgey as an HKCU web browser (no Admin/UAC required) and opens
/// Windows Default Apps directly to Edgey.
pub fn register_default_browser_hkcu() -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Could not resolve exe path: {e}"))?
        .to_string_lossy()
        .to_string();
    let open_cmd = format!("\"{exe}\" \"%1\"");
    let icon_val = format!("\"{exe}\",0");

    // ProgID: EdgeyHTML
    reg_add(r"HKCU\Software\Classes\EdgeyHTML", None, "Edgey HTML Document")?;
    reg_add(
        r"HKCU\Software\Classes\EdgeyHTML\DefaultIcon",
        None,
        &icon_val,
    )?;
    reg_add(
        r"HKCU\Software\Classes\EdgeyHTML\shell\open\command",
        None,
        &open_cmd,
    )?;

    // StartMenuInternet client entry + Capabilities
    let base = r"HKCU\Software\Clients\StartMenuInternet\Edgey";
    reg_add(base, None, "Edgey")?;
    reg_add(&format!(r"{base}\DefaultIcon"), None, &icon_val)?;
    reg_add(
        &format!(r"{base}\shell\open\command"),
        None,
        &format!("\"{exe}\""),
    )?;
    reg_add(
        &format!(r"{base}\Capabilities"),
        Some("ApplicationName"),
        "Edgey",
    )?;
    reg_add(
        &format!(r"{base}\Capabilities"),
        Some("ApplicationDescription"),
        "Edgey — fast, local-first personal browser with Opera mouse gestures",
    )?;
    reg_add(
        &format!(r"{base}\Capabilities"),
        Some("ApplicationIcon"),
        &icon_val,
    )?;
    reg_add(
        &format!(r"{base}\Capabilities\URLAssociations"),
        Some("http"),
        "EdgeyHTML",
    )?;
    reg_add(
        &format!(r"{base}\Capabilities\URLAssociations"),
        Some("https"),
        "EdgeyHTML",
    )?;
    reg_add(
        &format!(r"{base}\Capabilities\FileAssociations"),
        Some(".htm"),
        "EdgeyHTML",
    )?;
    reg_add(
        &format!(r"{base}\Capabilities\FileAssociations"),
        Some(".html"),
        "EdgeyHTML",
    )?;

    // RegisteredApplications
    reg_add(
        r"HKCU\Software\RegisteredApplications",
        Some("Edgey"),
        r"Software\Clients\StartMenuInternet\Edgey\Capabilities",
    )?;

    // Open Windows 11 Default Apps page scoped to Edgey
    let _ = Command::new("cmd.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["/C", "start", "", "ms-settings:defaultapps?registeredAppUser=Edgey"])
        .spawn();

    Ok(())
}
