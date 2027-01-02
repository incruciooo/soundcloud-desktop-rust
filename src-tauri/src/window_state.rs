use std::{
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Manager, Monitor, PhysicalPosition, PhysicalSize, WebviewWindow};

const MIN_WIDTH: u32 = 200;
const MIN_HEIGHT: u32 = 150;
const MAX_SIZE: u32 = 16_384;
const FILE_NAME: &str = "window.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowState {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    maximized: bool,
}

fn state_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    Some(app.path().app_data_dir().ok()?.join(FILE_NAME))
}

fn read_state(app: &AppHandle) -> Option<WindowState> {
    let path = state_path(app)?;
    let data = std::fs::read(path).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&data).ok()?;
    let state = WindowState {
        x: i32::try_from(value.get("x")?.as_i64()?).ok()?,
        y: i32::try_from(value.get("y")?.as_i64()?).ok()?,
        width: u32::try_from(value.get("width")?.as_u64()?).ok()?,
        height: u32::try_from(value.get("height")?.as_u64()?).ok()?,
        maximized: value
            .get("maximized")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    };
    valid_size(state.width, state.height).then_some(state)
}

fn valid_size(width: u32, height: u32) -> bool {
    (MIN_WIDTH..=MAX_SIZE).contains(&width) && (MIN_HEIGHT..=MAX_SIZE).contains(&height)
}

fn write_state(app: &AppHandle, state: &WindowState) {
    let Some(path) = state_path(app) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let data = serde_json::json!({
        "x": state.x,
        "y": state.y,
        "width": state.width,
        "height": state.height,
        "maximized": state.maximized,
    });
    if let Ok(data) = serde_json::to_vec(&data) {
        let _ = std::fs::write(path, data);
    }
}

fn rect_visible(x: i32, y: i32, width: u32, height: u32, work: (i32, i32, u32, u32)) -> bool {
    let (wx, wy, ww, wh) = work;
    let right = x.saturating_add(width as i32);
    let bottom = y.saturating_add(height as i32);
    let work_right = wx.saturating_add(ww as i32);
    let work_bottom = wy.saturating_add(wh as i32);
    let overlap_w = right.min(work_right) - x.max(wx);
    let overlap_h = bottom.min(work_bottom) - y.max(wy);
    // Keep the titlebar reachable and a usable part of the window on screen.
    let titlebar_visible = y + 40 > wy && y < work_bottom.saturating_sub(40);
    overlap_w >= 160 && overlap_h >= 80 && titlebar_visible
}

fn position_visible(state: &WindowState, monitors: &[Monitor]) -> bool {
    monitors.iter().any(|monitor| {
        let work = monitor.work_area();
        rect_visible(
            state.x,
            state.y,
            state.width,
            state.height,
            (
                work.position.x,
                work.position.y,
                work.size.width,
                work.size.height,
            ),
        )
    })
}

pub fn restore(window: &WebviewWindow, app: &AppHandle) -> Option<WindowState> {
    let state = read_state(app)?;
    let monitors = app.available_monitors().ok()?;
    if monitors.is_empty() || !position_visible(&state, &monitors) {
        return None;
    }
    let _ = window.set_position(PhysicalPosition::new(state.x, state.y));
    let _ = window.set_size(PhysicalSize::new(state.width, state.height));
    if state.maximized {
        let _ = window.maximize();
    }
    Some(state)
}

fn writer_loop(app: AppHandle, rx: mpsc::Receiver<WindowState>) {
    while let Ok(mut state) = rx.recv() {
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(next) => state = next,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    write_state(&app, &state);
                    break;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    write_state(&app, &state);
                    return;
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct Tracker {
    app: AppHandle,
    tx: mpsc::Sender<WindowState>,
    last: Arc<Mutex<Option<WindowState>>>,
}

impl Tracker {
    pub fn new(app: AppHandle) -> Self {
        let (tx, rx) = mpsc::channel();
        let writer_app = app.clone();
        std::thread::spawn(move || writer_loop(writer_app, rx));
        Self {
            app,
            tx,
            last: Arc::new(Mutex::new(None)),
        }
    }

    pub fn seed(&self, state: WindowState) {
        if let Ok(mut last) = self.last.lock() {
            *last = Some(state);
        }
    }

    pub fn record(&self, window: &WebviewWindow) {
        if window.is_minimized().unwrap_or(false) {
            return;
        }
        let Ok(mut last) = self.last.lock() else {
            return;
        };
        let mut maximized = window.is_maximized().unwrap_or(false);
        let mut normal = None;
        if !maximized && window.is_visible().unwrap_or(true) {
            if let (Ok(position), Ok(size)) = (window.outer_position(), window.inner_size()) {
                if valid_size(size.width, size.height) {
                    // Some resize events arrive before the maximized flag flips;
                    // treat a window filling the whole work area as maximized so
                    // maximized geometry never replaces the normal bounds.
                    let fills_monitor = window.current_monitor().ok().flatten().is_some_and(|monitor| {
                        let work = monitor.work_area();
                        size.width.saturating_add(2) >= work.size.width
                            && size.height.saturating_add(2) >= work.size.height
                            && (position.x - work.position.x).abs() <= 16
                            && (position.y - work.position.y).abs() <= 16
                    });
                    if fills_monitor {
                        maximized = true;
                    } else {
                        normal = Some(WindowState {
                            x: position.x,
                            y: position.y,
                            width: size.width,
                            height: size.height,
                            maximized: false,
                        });
                    }
                }
            }
        }
        let next = if let Some(state) = normal {
            state
        } else if maximized {
            let Some(mut state) = last.as_ref().cloned() else {
                return;
            };
            state.maximized = true;
            state
        } else {
            return;
        };
        if last.as_ref() == Some(&next) {
            return;
        }
        *last = Some(next.clone());
        let _ = self.tx.send(next);
    }

    pub fn flush(&self, window: &WebviewWindow) {
        self.record(window);
        if let Ok(last) = self.last.lock() {
            if let Some(state) = last.as_ref() {
                write_state(&self.app, state);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::rect_visible;

    #[test]
    fn accepts_visible_rects() {
        assert!(rect_visible(100, 100, 1200, 800, (0, 0, 1920, 1040)));
        assert!(rect_visible(-200, 50, 1200, 800, (0, 0, 1920, 1040)));
        assert!(rect_visible(1500, 600, 1200, 800, (0, 0, 1920, 1040)));
    }

    #[test]
    fn rejects_offscreen_and_tiny_overlaps() {
        assert!(!rect_visible(5000, 5000, 1200, 800, (0, 0, 1920, 1040)));
        assert!(!rect_visible(-1100, 100, 1200, 800, (0, 0, 1920, 1040)));
        assert!(!rect_visible(100, -750, 1200, 800, (0, 0, 1920, 1040)));
        assert!(!rect_visible(100, 1020, 1200, 800, (0, 0, 1920, 1040)));
    }
}
