//! Nebia desktop shell. A thin wrapper around the hosted web app: no business
//! rules, no node/fs exposed to the page (CLAUDE.md §4.3, ADR draft DESKTOP-1).

use tauri::{WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;
use url::Url;

/// Hosted app, overridable per environment at build time: NEBIA_APP_URL.
const APP_URL: &str = match option_env!("NEBIA_APP_URL") {
    Some(v) => v,
    None => "https://nebia-app.vercel.app",
};
/// First screen of the window. The app's root `/` redirects visitors to the marketing site, so the shell opens the sign-in page.
const START_PATH: &str = match option_env!("NEBIA_START_PATH") {
    Some(v) => v,
    None => "/login",
};
/// Marketing-site hosts (comma-separated, build time). The app redirects signed-out visitors there; inside the shell such a
/// redirect to the site's home or sign-in page brings the window back to the app's sign-in page instead of opening a browser.
const SITE_HOSTS: &str = match option_env!("NEBIA_SITE_HOSTS") {
    Some(v) => v,
    None => "nebia-www.vercel.app,nebia.vn,www.nebia.vn",
};

fn is_site_entry(url: &Url) -> bool {
    let host = match url.host_str() {
        Some(h) => h,
        None => return false,
    };
    if !SITE_HOSTS.split(',').map(str::trim).any(|h| !h.is_empty() && h.eq_ignore_ascii_case(host)) {
        return false;
    }
    let path = url.path().trim_end_matches('/');
    matches!(path, "" | "/vi" | "/en" | "/login" | "/vi/login" | "/en/login")
}

/// Extra comma-separated hosts allowed inside the window (API host, auth), build time.
const EXTRA_HOSTS: &str = match option_env!("NEBIA_ALLOWED_HOSTS") {
    Some(v) => v,
    None => "",
};

fn is_allowed(url: &Url, app_host: &str) -> bool {
    // Windows (WebView2) serves the bundled splash from http(s)://tauri.localhost.
    if url.host_str() == Some("tauri.localhost") && matches!(url.scheme(), "http" | "https") {
        return true;
    }
    if url.scheme() != "https" {
        // about:blank and tauri internal pages only
        return matches!(url.scheme(), "about" | "tauri" | "blob" | "data");
    }
    match url.host_str() {
        Some(h) => h == app_host || EXTRA_HOSTS.split(',').map(str::trim).any(|x| !x.is_empty() && x == h),
        None => false,
    }
}

/// Silent update check at start. The manifest is verified against the public key in
/// tauri.conf.json (Nebia's own minisign key); an unsigned or tampered build is refused.
/// Failures (offline, endpoint down) are ignored: the app keeps working on the old version.
async fn check_for_update(app: tauri::AppHandle) {
    use tauri_plugin_notification::NotificationExt;
    use tauri_plugin_updater::UpdaterExt;
    let Ok(updater) = app.updater() else { return };
    let Ok(Some(update)) = updater.check().await else { return };
    let version = update.version.clone();
    if update.download_and_install(|_, _| {}, || {}).await.is_ok() {
        // Windows relaunches through the installer; on macOS the new version starts at next launch.
        let _ = app
            .notification()
            .builder()
            .title("Nebia")
            .body(format!(
                "Nebia {version} installed. Restart to use it. / Đã cài Nebia {version}. Hãy khởi động lại để dùng."
            ))
            .show();
    }
}

pub fn run() {
    let app_url = Url::parse(APP_URL).expect("NEBIA_APP_URL must be a valid URL");
    let app_host = app_url.host_str().expect("NEBIA_APP_URL needs a host").to_string();
    let start_url = app_url.join(START_PATH).expect("NEBIA_START_PATH must be a valid path");
    let sign_in_url = start_url.clone();

    tauri::Builder::default()
        // Second launch focuses the existing window (deep link arrives as an arg).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            use tauri::Manager;
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let handle = app.handle().clone();
            let host = app_host.clone();
            // The window opens on the bundled splash (never blank); the splash probes the hosted app and
            // navigates to it once it answers (Render free tier cold start can take 30-60 s).
            let splash_init = format!("window.__NEBIA_URL__ = {:?};", start_url.as_str());
            let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .initialization_script(&splash_init)
                .title("Nebia")
                // Size after the window is restored from maximized; the app itself starts maximized.
                .inner_size(1440.0, 900.0)
                .min_inner_size(1024.0, 680.0)
                .maximized(true)
                // The webview's own zoom (Ctrl/⌘ + wheel and, past the app's "Display size" range, Ctrl/⌘ + = / −).
                .zoom_hotkeys_enabled(true)
                .on_navigation(move |url| {
                    if is_allowed(url, &host) {
                        true
                    } else if is_site_entry(url) {
                        // A signed-out redirect to the marketing site: stay in the app and show its sign-in page.
                        let h = handle.clone();
                        let target = sign_in_url.clone();
                        tauri::async_runtime::spawn(async move {
                            use tauri::Manager;
                            if let Some(w) = h.get_webview_window("main") {
                                let _ = w.navigate(target);
                            }
                        });
                        false
                    } else {
                        // External links go to the default browser, never inside the shell.
                        if matches!(url.scheme(), "https" | "http" | "mailto" | "tel") {
                            let _ = handle.opener().open_url(url.as_str(), None::<&str>);
                        }
                        false
                    }
                })
                .build()?;
            // The window-state plugin restores the last size while the window is created; the app still opens maximized.
            let _ = window.maximize();
            tauri::async_runtime::spawn(check_for_update(app.handle().clone()));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Nebia desktop");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(url: &str) -> bool {
        is_allowed(&Url::parse(url).unwrap(), "app.example.test")
    }

    #[test]
    fn splash_host_is_allowed_over_http_and_https() {
        assert!(allowed("http://tauri.localhost/index.html"));
        assert!(allowed("https://tauri.localhost/index.html"));
    }

    #[test]
    fn lookalike_hosts_and_other_schemes_are_refused() {
        assert!(!allowed("http://tauri.localhost.example.com/"));
        assert!(!allowed("https://tauri.localhost.example.com/"));
        assert!(!allowed("https://eviltauri.localhost/"));
        assert!(!allowed("ftp://tauri.localhost/"));
        assert!(!allowed("http://app.example.test/"));
        assert!(allowed("https://app.example.test/login"));
    }
}
