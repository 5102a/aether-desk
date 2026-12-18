//! In-app updates replace the binaries without rerunning the per-user Inno installer.
use std::io;
use std::path::Path;
use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};
use winreg::RegKey;

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{7E8B7A6E-49C2-44C1-B9A1-A37E2D5E0001}_is1";

fn matches_install(exe: &Path, location: &str, icon: &str) -> bool {
    !location.is_empty()
        && exe == Path::new(location).join("AetherDesk.exe")
        && exe == Path::new(icon)
}

pub fn sync() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let key = match RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(UNINSTALL, KEY_QUERY_VALUE | KEY_SET_VALUE)
    {
        Ok(key) => key,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let location: String = key.get_value("InstallLocation")?;
    let icon: String = key.get_value("DisplayIcon")?;
    if !matches_install(&exe, &location, &icon) {
        return Ok(());
    }
    let version = aether_core::version::APP_VERSION;
    let old: String = key.get_value("DisplayVersion")?;
    let name: String = key.get_value("DisplayName")?;
    if name == format!("AetherDesk v{old}") && old != version {
        key.set_value("DisplayName", &format!("AetherDesk v{version}"))?;
    }
    if old != version {
        key.set_value("DisplayVersion", &version)?;
    }
    Ok(())
}

#[test]
fn portable_and_development_executables_cannot_relabel_the_installation() {
    let dir = r"C:\Apps\AD\";
    let icon = r"C:\Apps\AD\AetherDesk.exe";
    assert!(matches_install(Path::new(icon), dir, icon));
    assert!(!matches_install(Path::new(icon), r"C:\Other", icon));
    assert!(!matches_install(Path::new(icon), dir, ""));
    assert!(!matches_install(
        Path::new(r"C:\Other\AetherDesk.exe"),
        dir,
        icon
    ));
    assert!(!matches_install(
        Path::new(r"C:\Apps\AD\viewer.exe"),
        dir,
        icon
    ));
}
