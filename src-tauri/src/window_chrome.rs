#[cfg(windows)]
use tauri::WebviewWindow;

#[cfg(windows)]
pub fn sync_maximized(window: &WebviewWindow) {
    if let Ok(maximized) = window.is_maximized() {
        let _ = window.eval(&format!(
            "window.dispatchEvent(new CustomEvent('sc-window-maximized',{{detail:{maximized}}}))"
        ));
    }
}

#[cfg(windows)]
pub fn attach(window: &WebviewWindow) {
    use tauri_runtime::ResizeDirection;
    use webview2_com::{take_pwstr, WebMessageReceivedEventHandler};
    use windows_core::PWSTR;

    let target = window.clone();
    let _ = window.with_webview(move |webview| unsafe {
        let Ok(core) = webview.controller().CoreWebView2() else {
            return;
        };
        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut source = PWSTR::null();
            if args.Source(&mut source).is_err() {
                return Ok(());
            }
            let source = take_pwstr(source);
            let local_page = reqwest::Url::parse(&source)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .is_some_and(|host| {
                    matches!(host.as_str(), "tauri.localhost" | "localhost")
                        || crate::host_allowed(&host)
                });
            if !local_page {
                return Ok(());
            }
            let mut message = PWSTR::null();
            if args.TryGetWebMessageAsString(&mut message).is_err() {
                return Ok(());
            }
            let message = take_pwstr(message);
            let Some(action) = message.strip_prefix("sc-window:") else {
                return Ok(());
            };
            match action {
                "drag" => {
                    let _ = target.start_dragging();
                }
                "minimize" => {
                    let _ = target.minimize();
                }
                "maximize" => {
                    if target.is_maximized().unwrap_or(false) {
                        let _ = target.unmaximize();
                    } else {
                        let _ = target.maximize();
                    }
                    sync_maximized(&target);
                }
                "close" => {
                    let _ = target.close();
                }
                "state" => sync_maximized(&target),
                _ => {
                    let direction = match action {
                        "resize:north" => Some(ResizeDirection::North),
                        "resize:south" => Some(ResizeDirection::South),
                        "resize:east" => Some(ResizeDirection::East),
                        "resize:west" => Some(ResizeDirection::West),
                        "resize:northeast" => Some(ResizeDirection::NorthEast),
                        "resize:northwest" => Some(ResizeDirection::NorthWest),
                        "resize:southeast" => Some(ResizeDirection::SouthEast),
                        "resize:southwest" => Some(ResizeDirection::SouthWest),
                        _ => None,
                    };
                    if let Some(direction) = direction {
                        let _ = target.as_ref().window().start_resize_dragging(direction);
                    }
                }
            }
            Ok(())
        }));
        let mut token = Default::default();
        let _ = core.add_WebMessageReceived(&handler, &mut token);
    });
}
