use std::process::{Command, Stdio};

use codenova_ide_core::cpp_toolchain::detect_browsers;
use tracing::{info, warn};

/// Launches the local IDE URL inside a dedicated app-mode window when Edge/Chrome/Brave
/// is available, falling back cleanly to the OS URL handler via argv (never via shell).
pub fn launch_browser(url: &str) {
    let browsers = detect_browsers();
    if let Some(browser) = browsers.first() {
        let app_arg = format!("--app={url}");
        match Command::new(&browser.path)
            .arg(&app_arg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(_) => {
                info!("launched {} in app mode", browser.name);
                return;
            }
            Err(err) => {
                warn!(
                    "failed launching {} ({}): {err}",
                    browser.name, browser.path
                );
            }
        }
    }

    #[cfg(windows)]
    {
        let rundll = std::env::var_os("SystemRoot")
            .filter(|r| !r.is_empty())
            .map(|r| {
                std::path::PathBuf::from(r)
                    .join("System32")
                    .join("rundll32.exe")
            })
            .unwrap_or_else(|| std::path::PathBuf::from("rundll32.exe"));
        let res = Command::new(rundll)
            .args(["url.dll,FileProtocolHandler", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Err(err) = res {
            warn!("fallback browser launch via rundll32 failed: {err}");
        }
    }

    #[cfg(not(windows))]
    {
        let res = Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Err(err) = res {
            warn!("fallback browser launch via xdg-open failed: {err}");
        }
    }
}
