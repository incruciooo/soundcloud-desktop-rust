#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod presence;
#[cfg(windows)]
mod taskbar;
mod window_chrome;
mod window_state;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    webview::NewWindowResponse,
    Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

static POPUP_ID: AtomicUsize = AtomicUsize::new(1);
static QUITTING: AtomicBool = AtomicBool::new(false);
static WEBVIEW_VISIBLE: AtomicBool = AtomicBool::new(true);
const SOUNDCLOUD: &str = "https://soundcloud.com";
const SOUNDCLOUD_DOMAINS: &[&str] = &["soundcloud.com", "snd.sc"];
// Google OAuth may pass through accounts.youtube.com (SetSID) and its regional
// continuation accounts.google.ru before returning to accounts.google.com.
const AUTH_PROVIDER_DOMAINS: &[&str] = &[
    "google.com",
    "google.ru",
    "accounts.youtube.com",
    "apple.com",
    "facebook.com",
];
const AUTH_PATHS: &[&str] = &["/signin", "/signup", "/auth", "/connect"];
const PURCHASE_HOST: &str = "checkout.soundcloud.com";
const PURCHASE_PATHS: &[&str] = &[
    "/go",
    "/go-plus",
    "/trial",
    "/premium",
    "/pro",
    "/next-pro",
    "/artist/soundcloud-go",
];

fn host_in(host: &str, domains: &[&str]) -> bool {
    let host = host.to_ascii_lowercase();
    domains
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

fn host_allowed(host: &str) -> bool {
    host_in(host, SOUNDCLOUD_DOMAINS)
}

fn path_under(path: &str, prefix: &str) -> bool {
    let path = path.to_ascii_lowercase();
    path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn is_purchase_url(url: &tauri::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case(PURCHASE_HOST) {
        return true;
    }
    host_allowed(host)
        && PURCHASE_PATHS
            .iter()
            .any(|prefix| path_under(url.path(), prefix))
}

fn is_auth_url(url: &tauri::Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if host_in(host, AUTH_PROVIDER_DOMAINS) {
        return true;
    }
    if !host_allowed(host) {
        return false;
    }
    let path = url.path().to_ascii_lowercase();
    path.starts_with("/web-auth")
        || AUTH_PATHS.iter().any(|prefix| path_under(&path, prefix))
}

// Main window: SoundCloud pages, except subscription and checkout pages.
fn is_allowed_url(url: &tauri::Url) -> bool {
    url.scheme() == "https" && url.host_str().is_some_and(host_allowed) && !is_purchase_url(url)
}

// Popup windows: only sign-in, sign-up and OAuth provider pages.
fn is_allowed_popup_target(url: &tauri::Url) -> bool {
    url.as_str() == "about:blank" || is_auth_url(url)
}

fn is_app_url(url: &tauri::Url) -> bool {
    match url.scheme() {
        "http" | "https" => url.host_str() == Some("tauri.localhost"),
        "tauri" => url.host_str() == Some("localhost"),
        _ => false,
    }
}

fn is_web_url(url: &tauri::Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| !host.is_empty())
}

fn should_close_popup(url: &str, visited_page: bool) -> bool {
    visited_page && url == "about:blank"
}

#[cfg(windows)]
fn open_in_browser(url: &tauri::Url) {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    if !is_web_url(url) {
        return;
    }
    let target = HSTRING::from(url.as_str());
    unsafe {
        let _ = ShellExecuteW(
            None,
            windows::core::w!("open"),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn close_popup_when_blank(app: &tauri::AppHandle, label: &str) {
    let app = app.clone();
    let label = label.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if let Some(window) = app.get_webview_window(&label) {
            if window
                .url()
                .map(|url| url.as_str() == "about:blank")
                .unwrap_or(false)
            {
                let _ = window.close();
            }
        }
    });
}

fn close_popup_soon(app: &tauri::AppHandle, label: &str) {
    let app = app.clone();
    let label = label.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        if let Some(window) = app.get_webview_window(&label) {
            let _ = window.close();
        }
    });
}

fn startup_log_path() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("local.soundcloud.desktop").join("startup.log")
}

fn write_startup_log(message: &str) -> Option<std::path::PathBuf> {
    use std::io::Write;
    let path = startup_log_path();
    std::fs::create_dir_all(path.parent()?).ok()?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    writeln!(file, "[{seconds}] {message}").ok()?;
    Some(path)
}

#[cfg(windows)]
fn show_error_dialog(message: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
    };
    let text = HSTRING::from(message);
    let caption = HSTRING::from("SoundCloud Desktop");
    unsafe {
        MessageBoxW(
            None,
            &text,
            &caption,
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

fn report_fatal_error(message: &str) {
    let mut text = format!(
        "SoundCloud Desktop не смог запуститься или столкнулся с критической ошибкой.\n\n{message}"
    );
    match write_startup_log(message) {
        Some(path) => text.push_str(&format!(
            "\n\nПодробности записаны в файл:\n{}",
            path.display()
        )),
        None => text.push_str("\n\nНе удалось записать файл лога."),
    }
    #[cfg(windows)]
    show_error_dialog(&text);
}

fn describe_error(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(&format!("\nПричина: {cause}"));
        source = cause.source();
    }
    text
}

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
            (*text).to_string()
        } else if let Some(text) = info.payload().downcast_ref::<String>() {
            text.clone()
        } else {
            "неизвестная ошибка".to_string()
        };
        let location = info
            .location()
            .map(|location| format!(" ({}:{})", location.file(), location.line()))
            .unwrap_or_default();
        report_fatal_error(&format!("Внутренняя ошибка: {payload}{location}"));
        default_hook(info);
    }));
}

#[cfg(windows)]
fn watch_popup_close(window: &WebviewWindow) {
    use webview2_com::WindowCloseRequestedEventHandler;
    let popup = window.clone();
    let _ = window.with_webview(move |webview| unsafe {
        if let Ok(core) = webview.controller().CoreWebView2() {
            let handler = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                let popup = popup.clone();
                std::thread::spawn(move || {
                    let _ = popup.close();
                });
                Ok(())
            }));
            let mut token = Default::default();
            let _ = core.add_WindowCloseRequested(&handler, &mut token);
        }
    });
}

#[cfg(windows)]
fn set_memory_saving(window: &WebviewWindow, low: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use windows_core::Interface;
    let _ = window.with_webview(move |webview| unsafe {
        if let Ok(core) = webview.controller().CoreWebView2() {
            if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                let level = if low {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                } else {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                };
                let _ = core19.SetMemoryUsageTargetLevel(level);
            }
        }
    });
}

#[cfg(windows)]
fn set_webview_visible(window: &WebviewWindow, visible: bool) {
    if WEBVIEW_VISIBLE.swap(visible, Ordering::Relaxed) == visible {
        return;
    }
    let _ = window.with_webview(move |webview| unsafe {
        let _ = webview.controller().SetIsVisible(visible);
    });
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        #[cfg(windows)]
        {
            set_memory_saving(&window, false);
            set_webview_visible(&window, true);
        }
    }
}

#[tauri::command]
async fn connect(window: WebviewWindow) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|_| "Не удалось подготовить подключение.".to_string())?;
    let response = client.get(SOUNDCLOUD).send().await.map_err(|_| {
        "Нет соединения с SoundCloud. Проверьте интернет и повторите попытку.".to_string()
    })?;
    if response.status().is_server_error() {
        return Err("SoundCloud временно недоступен. Попробуйте позже.".into());
    }
    let url = SOUNDCLOUD
        .parse()
        .map_err(|_| "Некорректный адрес.".to_string())?;
    window
        .navigate(url)
        .map_err(|_| "Не удалось открыть SoundCloud.".to_string())
}

fn media_script(action: &str) -> Option<&'static str> {
    match action {
        "play" => Some("document.querySelector('button.playControl')?.click()"),
        "next" => Some("document.querySelector('button.skipControl__next')?.click()"),
        "previous" => Some("document.querySelector('button.skipControl__previous')?.click()"),
        "like" => Some(
            r#"document.querySelector('.playbackSoundBadge .sc-button-like, .playbackSoundBadge button[class*="like" i], .playbackSoundBadge a[class*="like" i], .playbackSoundBadge [role="button"][class*="like" i], button.playbackSoundBadge__like, a.playbackSoundBadge__like')?.click()"#,
        ),
        "volume_up" => Some(volume_script(0.1)),
        "volume_down" => Some(volume_script(-0.1)),
        _ => None,
    }
}

fn volume_script(delta: f32) -> &'static str {
    if delta > 0.0 {
        r#"(() => {
  const wrap = document.querySelector('.volume__sliderWrapper');
  const track = document.querySelector('.volume__sliderBackground');
  if (!wrap || !track) return;
  const rect = track.getBoundingClientRect();
  if (rect.height <= 0) return;
  let volume = null;
  let muted = false;
  try {
    const settings = JSON.parse(localStorage.getItem('V2::local::settings') || '{}');
    if (Number.isFinite(settings.volume)) volume = settings.volume;
    muted = settings.muted === true;
  } catch (_) {}
  if (volume === null) {
    const aria = parseFloat(wrap.getAttribute('aria-valuenow') || '');
    volume = Number.isFinite(aria) ? aria : 1;
  }
  const effective = muted ? 0 : volume;
  const target = Math.min(1, Math.max(0, Math.round((effective + 0.1) * 10) / 10));
  const x = rect.left + rect.width / 2;
  let y;
  if (target <= 0) y = rect.bottom + 6;
  else if (target >= 1) y = rect.top - 6;
  else y = rect.top + rect.height * (1.04 - target);
  const options = { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0, buttons: 1, view: window };
  wrap.dispatchEvent(new MouseEvent('mousedown', options));
  document.dispatchEvent(new MouseEvent('mousemove', Object.assign({}, options, { buttons: 1 })));
  document.dispatchEvent(new MouseEvent('mouseup', Object.assign({}, options, { buttons: 0 })));
})()"#
    } else {
        r#"(() => {
  const wrap = document.querySelector('.volume__sliderWrapper');
  const track = document.querySelector('.volume__sliderBackground');
  if (!wrap || !track) return;
  const rect = track.getBoundingClientRect();
  if (rect.height <= 0) return;
  let volume = null;
  let muted = false;
  try {
    const settings = JSON.parse(localStorage.getItem('V2::local::settings') || '{}');
    if (Number.isFinite(settings.volume)) volume = settings.volume;
    muted = settings.muted === true;
  } catch (_) {}
  if (volume === null) {
    const aria = parseFloat(wrap.getAttribute('aria-valuenow') || '');
    volume = Number.isFinite(aria) ? aria : 1;
  }
  const effective = muted ? 0 : volume;
  const target = Math.min(1, Math.max(0, Math.round((effective - 0.1) * 10) / 10));
  const x = rect.left + rect.width / 2;
  let y;
  if (target <= 0) y = rect.bottom + 6;
  else if (target >= 1) y = rect.top - 6;
  else y = rect.top + rect.height * (1.04 - target);
  const options = { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0, buttons: 1, view: window };
  wrap.dispatchEvent(new MouseEvent('mousedown', options));
  document.dispatchEvent(new MouseEvent('mousemove', Object.assign({}, options, { buttons: 1 })));
  document.dispatchEvent(new MouseEvent('mouseup', Object.assign({}, options, { buttons: 0 })));
})()"#
    }
}

fn media_action(app: &tauri::AppHandle, action: &str) {
    if let (Some(window), Some(script)) = (app.get_webview_window("main"), media_script(action)) {
        let _ = window.eval(script);
    }
}

fn main() {
    install_panic_hook();
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show_main(app)
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .invoke_handler(tauri::generate_handler![connect])
        .setup(|app| {
            presence::start(app.handle().clone());
            // Enable once, so a later user choice is preserved.
            if let Ok(data_dir) = app.path().app_data_dir() {
                let marker = data_dir.join("autostart-initialized");
                if !marker.exists()
                    && std::fs::create_dir_all(&data_dir).is_ok()
                    && app.autolaunch().enable().is_ok()
                {
                    let _ = std::fs::write(marker, b"1");
                }
            }
            let handle = app.handle().clone();
            let main_window =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title("SoundCloud Desktop")
                    .theme(Some(tauri::Theme::Dark))
                    .decorations(false)
                    .initialization_script(include_str!("window_chrome.js"))
                    .inner_size(1200.0, 800.0)
                    .min_inner_size(720.0, 480.0)
                    .on_navigation(|url| {
                        if is_app_url(url) || is_allowed_url(url) {
                            return true;
                        }
                        open_in_browser(url);
                        false
                    })
                    .on_new_window(move |url, features| {
                        if !is_allowed_popup_target(&url) {
                            open_in_browser(&url);
                            return NewWindowResponse::Deny;
                        }
                        let id = POPUP_ID.fetch_add(1, Ordering::Relaxed);
                        let visited = std::sync::Arc::new(AtomicBool::new(false));
                        let label = format!("popup-{id}");
                        let navigation_label = label.clone();
                        let navigation_handle = handle.clone();
                        let Ok(blank) = "about:blank".parse() else {
                            return NewWindowResponse::Deny;
                        };
                        let popup =
                            WebviewWindowBuilder::new(&handle, label, WebviewUrl::External(blank))
                                .title("SoundCloud — Sign in")
                                .theme(Some(tauri::Theme::Dark))
                                .inner_size(520.0, 720.0)
                                .window_features(features)
                                .on_navigation(move |url| {
                                    if url.scheme() == "about" {
                                        if should_close_popup(
                                            url.as_str(),
                                            visited.load(Ordering::Relaxed),
                                        ) {
                                            close_popup_when_blank(
                                                &navigation_handle,
                                                &navigation_label,
                                            );
                                        }
                                        return url.as_str() == "about:blank";
                                    }
                                    if is_auth_url(url) {
                                        visited.store(true, Ordering::Relaxed);
                                        return true;
                                    }
                                    open_in_browser(url);
                                    if visited.load(Ordering::Relaxed) {
                                        close_popup_soon(&navigation_handle, &navigation_label);
                                    } else {
                                        close_popup_when_blank(
                                            &navigation_handle,
                                            &navigation_label,
                                        );
                                    }
                                    false
                                })
                                .build();
                        match popup {
                            Ok(window) => {
                                #[cfg(windows)]
                                watch_popup_close(&window);
                                NewWindowResponse::Create { window }
                            }
                            Err(_) => NewWindowResponse::Deny,
                        }
                    })
                    .build()?;

            let tracker = window_state::Tracker::new(app.handle().clone());
            if let Some(state) = window_state::restore(&main_window, app.handle()) {
                tracker.seed(state);
            }
            tracker.record(&main_window);

            let app_icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))?;
            main_window.set_icon(app_icon.clone())?;

            #[cfg(windows)]
            {
                window_chrome::attach(&main_window);
                taskbar::attach(&main_window);
            }

            let show = MenuItem::with_id(app, "show", "Открыть SoundCloud", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
            let autostart = tauri::menu::CheckMenuItem::with_id(
                app,
                "autostart",
                "Автозапуск Windows",
                true,
                app.autolaunch().is_enabled().unwrap_or(false),
                None::<&str>,
            )?;
            let autostart_toggle = autostart.clone();
            let quit_tracker = tracker.clone();
            let menu = Menu::with_items(app, &[&show, &autostart, &quit])?;
            let mut tray = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("SoundCloud Desktop")
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "show" => show_main(app),
                    "autostart" => {
                        let manager = app.autolaunch();
                        if manager.is_enabled().unwrap_or(false) {
                            let _ = manager.disable();
                        } else {
                            let _ = manager.enable();
                        }
                        let _ = autostart_toggle.set_checked(manager.is_enabled().unwrap_or(false));
                    }
                    "quit" => {
                        if let Some(window) = app.get_webview_window("main") {
                            quit_tracker.flush(&window);
                        }
                        QUITTING.store(true, Ordering::Relaxed);
                        app.exit(0);
                    }
                    _ => (),
                })
                .on_tray_icon_event(|tray, event| {
                    if matches!(
                        event,
                        tauri::tray::TrayIconEvent::Click {
                            button: tauri::tray::MouseButton::Left,
                            button_state: tauri::tray::MouseButtonState::Up,
                            ..
                        }
                    ) {
                        show_main(tray.app_handle());
                    }
                });
            tray = tray.icon(app_icon);
            let _tray = tray.build(app)?;

            let window = main_window.clone();
            let event_tracker = tracker.clone();
            main_window.on_window_event(move |event| match event {
                tauri::WindowEvent::CloseRequested { api, .. }
                    if !QUITTING.load(Ordering::Relaxed) =>
                {
                    event_tracker.record(&window);
                    api.prevent_close();
                    let _ = window.hide();
                    #[cfg(windows)]
                    {
                        set_memory_saving(&window, true);
                        set_webview_visible(&window, false);
                    }
                }
                #[cfg(windows)]
                tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Focused(_) => {
                    window_chrome::sync_maximized(&window);
                    let minimized = window.is_minimized().unwrap_or(false);
                    let hidden = !window.is_visible().unwrap_or(true);
                    set_memory_saving(&window, minimized || hidden);
                    set_webview_visible(&window, !(minimized || hidden));
                    event_tracker.record(&window);
                }
                tauri::WindowEvent::Moved(_) => event_tracker.record(&window),
                #[cfg(not(windows))]
                tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Focused(_) => {
                    event_tracker.record(&window);
                }
                _ => (),
            });

            // Some keyboards or other players may already own these keys.
            for (key, action) in [
                ("MediaPlayPause", "play"),
                ("MediaTrackNext", "next"),
                ("MediaTrackPrevious", "previous"),
                ("Ctrl+Alt+Space", "play"),
                ("Ctrl+Alt+ArrowLeft", "previous"),
                ("Ctrl+Alt+ArrowRight", "next"),
                ("Ctrl+Alt+ArrowUp", "volume_up"),
                ("Ctrl+Alt+ArrowDown", "volume_down"),
            ] {
                let _ = app
                    .global_shortcut()
                    .on_shortcut(key, move |app, _, event| {
                        if event.state() == ShortcutState::Pressed {
                            media_action(app, action);
                        }
                    });
            }
            Ok(())
        })
        .run(tauri::generate_context!());
    if let Err(error) = result {
        report_fatal_error(&describe_error(&error));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_allowed_popup_target, is_allowed_url, is_app_url, is_auth_url, is_purchase_url,
        is_web_url, media_script, should_close_popup,
    };
    use tauri::Url;

    fn allowed(url: &str) -> bool {
        is_allowed_url(&Url::parse(url).unwrap())
    }

    fn auth(url: &str) -> bool {
        is_auth_url(&Url::parse(url).unwrap())
    }

    fn purchase(url: &str) -> bool {
        is_purchase_url(&Url::parse(url).unwrap())
    }

    #[test]
    fn soundcloud_content_opens_in_main_window() {
        for url in [
            "https://soundcloud.com/artist/track",
            "https://www.soundcloud.com/discover",
            "https://m.soundcloud.com/artist",
            "https://snd.sc/abc",
        ] {
            assert!(allowed(url), "{url}");
        }
    }

    #[test]
    fn main_window_sends_purchases_and_auth_providers_to_browser() {
        for url in [
            "https://soundcloud.com/go",
            "https://soundcloud.com/go/artist",
            "https://soundcloud.com/go-plus",
            "https://soundcloud.com/trial",
            "https://soundcloud.com/premium",
            "https://soundcloud.com/pro",
            "https://soundcloud.com/next-pro",
            "https://soundcloud.com/artist/soundcloud-go",
            "https://checkout.soundcloud.com/go",
            "https://checkout.soundcloud.com/artist",
            "https://accounts.google.com/o/oauth2/auth",
            "https://appleid.apple.com/auth/authorize",
            "https://m.facebook.com/login",
            "https://soundcloud.com.evil.example/login",
            "https://evilsoundcloud.com/login",
            "https://soundcloud.com@evil.example/login",
            "https://accounts.google.com.evil.example/",
            "https://evil.example/soundcloud.com",
            "http://soundcloud.com/",
            "javascript:alert(1)",
            "data:text/html,login",
            "file:///C:/Windows/win.ini",
            "about:blank",
        ] {
            assert!(!allowed(url), "{url}");
        }
    }

    #[test]
    fn purchase_pages_are_detected() {
        for url in [
            "https://checkout.soundcloud.com/go",
            "https://checkout.soundcloud.com/artist#planPicker",
            "https://soundcloud.com/go",
            "https://soundcloud.com/go-plus",
            "https://soundcloud.com/trial",
            "https://soundcloud.com/pro",
            "https://soundcloud.com/next-pro",
            "https://soundcloud.com/artist/soundcloud-go",
        ] {
            assert!(purchase(url), "{url}");
        }
        for url in [
            "https://soundcloud.com/artist/track",
            "https://soundcloud.com/artist",
            "https://soundcloud.com/goodbye",
            "https://evil.example/go",
        ] {
            assert!(!purchase(url), "{url}");
        }
    }

    #[test]
    fn auth_only_in_popup() {
        for url in [
            "https://soundcloud.com/signin",
            "https://soundcloud.com/signup",
            "https://soundcloud.com/auth",
            "https://soundcloud.com/connect",
            "https://secure.soundcloud.com/connect",
            "https://secure.soundcloud.com/web-auth?client_id=x",
            "https://secure.soundcloud.com/web-auth-callback-google?provider_params=x",
            "https://accounts.google.com/o/oauth2/auth",
            "https://myaccount.google.com/",
            "https://accounts.youtube.com/accounts/SetSID?ssdc=1&continue=https%3A%2F%2Faccounts.google.com%2Fsignin%2Foauth%2Fv3%2Fconsent",
            "https://accounts.google.ru/accounts/SetSID",
            "https://appleid.apple.com/auth/authorize",
            "https://m.facebook.com/login",
        ] {
            assert!(auth(url), "{url}");
        }
        for url in [
            "https://soundcloud.com/artist/track",
            "https://soundcloud.com/discover",
            "https://soundcloud.com/go",
            "https://soundcloud.com/go-plus",
            "https://soundcloud.com/trial",
            "https://checkout.soundcloud.com/go",
            "https://soundcloud.com.evil.example/signin",
            "https://accounts.google.com.evil.example/",
            "https://accounts.youtube.com.evil.example/accounts/SetSID",
            "https://accounts.google.ru.evil.example/accounts/SetSID",
            "https://youtube.com/accounts/SetSID",
            "https://www.youtube.com/",
            "https://evil.example/signin",
            "http://soundcloud.com/signin",
            "javascript:alert(1)",
            "about:blank",
        ] {
            assert!(!auth(url), "{url}");
        }
    }

    #[test]
    fn popup_targets_allow_blank_and_auth_only() {
        assert!(is_allowed_popup_target(&Url::parse("about:blank").unwrap()));
        assert!(is_allowed_popup_target(
            &Url::parse("https://soundcloud.com/signin").unwrap()
        ));
        assert!(is_allowed_popup_target(
            &Url::parse("https://accounts.google.com/o/oauth2/auth").unwrap()
        ));
        assert!(is_allowed_popup_target(
            &Url::parse("https://accounts.youtube.com/accounts/SetSID").unwrap()
        ));
        assert!(is_allowed_popup_target(
            &Url::parse("https://accounts.google.ru/accounts/SetSID").unwrap()
        ));
        assert!(!is_allowed_popup_target(
            &Url::parse("https://soundcloud.com/go-plus").unwrap()
        ));
        assert!(!is_allowed_popup_target(
            &Url::parse("https://checkout.soundcloud.com/go").unwrap()
        ));
        assert!(!is_allowed_popup_target(
            &Url::parse("https://evil.example/login").unwrap()
        ));
    }

    #[test]
    fn app_pages_are_recognized() {
        assert!(is_app_url(&Url::parse("http://tauri.localhost/index.html").unwrap()));
        assert!(is_app_url(&Url::parse("tauri://localhost/index.html").unwrap()));
        assert!(!is_app_url(&Url::parse("http://tauri.localhost.evil.example/").unwrap()));
        assert!(is_web_url(&Url::parse("https://evil.example/").unwrap()));
        assert!(is_web_url(&Url::parse("http://evil.example/").unwrap()));
        assert!(!is_web_url(&Url::parse("mailto:test@example.com").unwrap()));
        assert!(!is_web_url(&Url::parse("javascript:alert(1)").unwrap()));
    }

    #[test]
    fn media_actions_have_controls() {
        for action in ["play", "next", "previous", "like", "volume_up", "volume_down"] {
            assert!(media_script(action).is_some());
        }
        assert!(media_script("unknown").is_none());
    }
    #[test]
    fn initial_blank_stays_open() {
        assert!(!should_close_popup("about:blank", false));
    }
    #[test]
    fn blank_after_navigation_closes() {
        assert!(should_close_popup("about:blank", true));
    }
    #[test]
    fn active_page_stays_open() {
        assert!(!should_close_popup("https://soundcloud.com", true));
    }
}
