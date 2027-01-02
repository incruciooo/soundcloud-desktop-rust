use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering},
        mpsc, Mutex, OnceLock,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager, WebviewWindow};
use windows::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{
            CreateBitmap, CreateDIBSection, DeleteObject, BI_RGB, BITMAPINFO, DIB_RGB_COLORS,
            HGDIOBJ,
        },
        System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED},
        UI::{
            Shell::{
                DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass, ITaskbarList3,
                TaskbarList, THBN_CLICKED, THB_ICON, THB_TOOLTIP, THBF_ENABLED, THUMBBUTTON,
            },
            WindowsAndMessaging::{
                CreateIconIndirect, DestroyIcon, PostMessageW, RegisterWindowMessageW, HICON,
                ICONINFO, WM_APP, WM_COMMAND, WM_NCDESTROY,
            },
        },
    },
};

const BUTTON_PREVIOUS: u32 = 1;
const BUTTON_PLAY: u32 = 2;
const BUTTON_NEXT: u32 = 3;
const BUTTON_LIKE: u32 = 4;
const SUBCLASS_ID: usize = 0x5343;
const UPDATE_MESSAGE: u32 = WM_APP + 1;
const ADD_MESSAGE: u32 = WM_APP + 2;
const ICON_SIZE: usize = 32;

static PLAYING: AtomicBool = AtomicBool::new(false);
static LIKED: AtomicBool = AtomicBool::new(false);
static ADDED: AtomicBool = AtomicBool::new(false);
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_MESSAGE: AtomicU32 = AtomicU32::new(0);
static APP: OnceLock<AppHandle> = OnceLock::new();
// Icon handles kept for the lifetime of the taskbar toolbar:
// previous, play, pause, next, like outline, like filled.
static ICONS: Mutex<[usize; 6]> = Mutex::new([0; 6]);

// Read only our own SoundCloud player state.
const STATE_SCRIPT: &str = r#"(() => {
  const host = location.hostname;
  if (host !== 'soundcloud.com' && !host.endsWith('.soundcloud.com')) return null;
  const controls = document.querySelector('.playControls__play');
  const playButton = document.querySelector('button.playControl');
  const audio = document.querySelector('audio');
  const label = (playButton?.getAttribute('aria-label') || playButton?.getAttribute('title') || '').toLowerCase();
  const playing = controls?.classList.contains('playing')
    || playButton?.classList.contains('playing')
    || label.startsWith('pause')
    || (!controls && !playButton && audio ? !audio.paused : false);
  const like = document.querySelector('.playbackSoundBadge .sc-button-like, .playbackSoundBadge button[class*="like" i], .playbackSoundBadge a[class*="like" i], .playbackSoundBadge [role="button"][class*="like" i], button.playbackSoundBadge__like, a.playbackSoundBadge__like');
  let liked = false;
  if (like) {
    const likeLabel = (like.getAttribute('aria-label') || like.getAttribute('title') || '').toLowerCase();
    liked = like.classList.contains('sc-button-selected')
      || like.classList.contains('liked')
      || like.getAttribute('aria-pressed') === 'true'
      || likeLabel.includes('unlike')
      || likeLabel.startsWith('remove');
  }
  return { playing: !!playing, liked: !!liked };
})()"#;

#[derive(Clone, Copy)]
enum Glyph {
    Previous,
    Play,
    Pause,
    Next,
    Like,
    LikeFilled,
}

fn heart_raw(x: f32, y: f32) -> f32 {
    let a = x * x + y * y - 1.0;
    a * a * a - x * x * y * y * y
}

fn heart_contains(fx: f32, fy: f32, scale: f32) -> bool {
    let hx = (fx - 16.0) / 11.8;
    let hy = (15.5 - fy) / 11.8;
    let sx = hx / scale;
    let sy = (hy - 0.15) / scale + 0.15;
    heart_raw(sx, sy) <= 0.0
}

impl Glyph {
    fn contains(self, x: f32, y: f32) -> bool {
        let rect = |x0: f32, x1: f32, y0: f32, y1: f32| x >= x0 && x <= x1 && y >= y0 && y <= y1;
        match self {
            Self::Previous => {
                rect(7.0, 10.0, 7.0, 25.0)
                    || (11.0..=25.0).contains(&x) && (y - 16.0).abs() <= (x - 11.0) * 0.5
            }
            Self::Next => {
                rect(22.0, 25.0, 7.0, 25.0)
                    || (7.0..=21.0).contains(&x) && (y - 16.0).abs() <= (21.0 - x) * 0.5
            }
            Self::Play => {
                (9.0..=27.0).contains(&x) && (y - 16.0).abs() <= (27.0 - x) * 0.5
            }
            Self::Pause => rect(8.0, 14.0, 6.0, 26.0) || rect(18.0, 24.0, 6.0, 26.0),
            Self::Like => heart_contains(x, y, 1.0) && !heart_contains(x, y, 0.66),
            Self::LikeFilled => heart_contains(x, y, 1.0),
        }
    }
}

fn create_icon(glyph: Glyph) -> Option<HICON> {
    let mut pixels = [[0u8; 4]; ICON_SIZE * ICON_SIZE];
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let mut hits = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let fx = x as f32 + (sx as f32 + 0.5) / 4.0;
                    let fy = y as f32 + (sy as f32 + 0.5) / 4.0;
                    if glyph.contains(fx, fy) {
                        hits += 1;
                    }
                }
            }
            // White glyph, premultiplied alpha.
            let alpha = (hits * 255 / 16) as u8;
            pixels[y * ICON_SIZE + x] = [alpha, alpha, alpha, alpha];
        }
    }
    unsafe {
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
        info.bmiHeader.biWidth = ICON_SIZE as i32;
        info.bmiHeader.biHeight = -(ICON_SIZE as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(
                pixels.as_ptr() as *const u8,
                bits as *mut u8,
                pixels.len() * 4,
            );
        }
        let mask_bits = [0u8; ICON_SIZE * ICON_SIZE / 8];
        let mask = CreateBitmap(
            ICON_SIZE as i32,
            ICON_SIZE as i32,
            1,
            1,
            Some(mask_bits.as_ptr() as *const c_void),
        );
        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&icon_info).ok();
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        icon
    }
}

fn tip(text: &str) -> [u16; 260] {
    let mut buffer = [0u16; 260];
    for (slot, unit) in buffer.iter_mut().zip(text.encode_utf16()) {
        *slot = unit;
    }
    buffer
}

fn make_buttons(playing: bool, liked: bool) -> Option<[THUMBBUTTON; 4]> {
    let icons = *ICONS.lock().ok()?;
    if icons.contains(&0) {
        return None;
    }
    let icon = |index: usize| HICON(icons[index] as *mut c_void);
    let button = |id: u32, icon: HICON, label: &str| THUMBBUTTON {
        dwMask: THB_ICON | THB_TOOLTIP,
        iId: id,
        iBitmap: 0,
        hIcon: icon,
        szTip: tip(label),
        dwFlags: THBF_ENABLED,
    };
    Some([
        if liked {
            button(BUTTON_LIKE, icon(5), "Убрать отметку «Нравится»")
        } else {
            button(BUTTON_LIKE, icon(4), "Нравится")
        },
        button(BUTTON_PREVIOUS, icon(0), "Предыдущий трек"),
        if playing {
            button(BUTTON_PLAY, icon(2), "Пауза")
        } else {
            button(BUTTON_PLAY, icon(1), "Воспроизведение")
        },
        button(BUTTON_NEXT, icon(3), "Следующий трек"),
    ])
}

unsafe fn taskbar_list() -> Option<ITaskbarList3> {
    let taskbar: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_ALL).ok()?;
    taskbar.HrInit().ok()?;
    Some(taskbar)
}

unsafe fn add_buttons(hwnd: HWND) -> bool {
    let Some(buttons) = make_buttons(
        PLAYING.load(Ordering::Relaxed),
        LIKED.load(Ordering::Relaxed),
    ) else {
        return false;
    };
    let Some(taskbar) = taskbar_list() else {
        return false;
    };
    let added = taskbar.ThumbBarAddButtons(hwnd, &buttons).is_ok();
    ADDED.store(added, Ordering::Relaxed);
    added
}

unsafe fn update_buttons(hwnd: HWND) {
    let Some(buttons) = make_buttons(
        PLAYING.load(Ordering::Relaxed),
        LIKED.load(Ordering::Relaxed),
    ) else {
        return;
    };
    if let Some(taskbar) = taskbar_list() {
        let _ = taskbar.ThumbBarUpdateButtons(hwnd, &buttons);
    }
}

unsafe fn destroy_icons() {
    if let Ok(mut icons) = ICONS.lock() {
        for icon in icons.iter_mut() {
            if *icon != 0 {
                let _ = DestroyIcon(HICON(*icon as *mut c_void));
                *icon = 0;
            }
        }
    }
}

unsafe fn refresh_state(script: &str) -> Option<(bool, bool)> {
    let app = APP.get()?;
    let window = app.get_webview_window("main")?;
    let (tx, rx) = mpsc::channel();
    window
        .eval_with_callback(script, move |value| {
            let _ = tx.send(value);
        })
        .ok()?;
    let response = rx.recv_timeout(Duration::from_millis(900)).ok()?;
    let mut data: serde_json::Value = serde_json::from_str(&response).ok()?;
    if let Some(encoded) = data.as_str() {
        data = serde_json::from_str(encoded).ok()?;
    }
    let object = data.as_object()?;
    Some((
        object.get("playing").and_then(|v| v.as_bool()).unwrap_or(false),
        object.get("liked").and_then(|v| v.as_bool()).unwrap_or(false),
    ))
}

fn request_icon_update() {
    let hwnd = MAIN_HWND.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd as *mut c_void)),
                UPDATE_MESSAGE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    if id == SUBCLASS_ID {
        let taskbar_message = TASKBAR_MESSAGE.load(Ordering::Relaxed);
        if taskbar_message != 0 && message == taskbar_message {
            add_buttons(hwnd);
            return DefSubclassProc(hwnd, message, wparam, lparam);
        }
        if message == ADD_MESSAGE {
            if !ADDED.load(Ordering::Relaxed) {
                add_buttons(hwnd);
            }
            return LRESULT(0);
        }
        if message == UPDATE_MESSAGE {
            update_buttons(hwnd);
            return LRESULT(0);
        }
        if message == WM_COMMAND {
            let notification = ((wparam.0 >> 16) & 0xffff) as u32;
            let button = (wparam.0 & 0xffff) as u32;
            if notification == THBN_CLICKED {
                let Some(app) = APP.get() else {
                    return LRESULT(0);
                };
                match button {
                    BUTTON_LIKE => {
                        let liked = !LIKED.load(Ordering::Relaxed);
                        LIKED.store(liked, Ordering::Relaxed);
                        crate::media_action(app, "like");
                        update_buttons(hwnd);
                    }
                    BUTTON_PREVIOUS => crate::media_action(app, "previous"),
                    BUTTON_PLAY => {
                        let playing = !PLAYING.load(Ordering::Relaxed);
                        PLAYING.store(playing, Ordering::Relaxed);
                        crate::media_action(app, "play");
                        update_buttons(hwnd);
                    }
                    BUTTON_NEXT => crate::media_action(app, "next"),
                    _ => (),
                }
                return LRESULT(0);
            }
        }
        if message == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
            MAIN_HWND.store(0, Ordering::Relaxed);
            ADDED.store(false, Ordering::Relaxed);
            destroy_icons();
        }
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

pub fn attach(window: &WebviewWindow) {
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let _ = APP.set(window.app_handle().clone());
    let icons = [
        create_icon(Glyph::Previous),
        create_icon(Glyph::Play),
        create_icon(Glyph::Pause),
        create_icon(Glyph::Next),
        create_icon(Glyph::Like),
        create_icon(Glyph::LikeFilled),
    ];
    if icons.iter().any(Option::is_none) {
        unsafe {
            for icon in icons.into_iter().flatten() {
                let _ = DestroyIcon(icon);
            }
        }
        return;
    }
    if let Ok(mut stored) = ICONS.lock() {
        for (slot, icon) in stored.iter_mut().zip(icons.into_iter().flatten()) {
            *slot = icon.0 as usize;
        }
    }
    unsafe {
        // The shell taskbar COM object needs COM on this thread; ignore an already
        // initialized apartment (STA or MTA).
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let message = RegisterWindowMessageW(w!("TaskbarButtonCreated"));
        TASKBAR_MESSAGE.store(message, Ordering::Relaxed);
        MAIN_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        let _ = SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0);
    }
    let added_hwnd = hwnd.0 as isize;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1200));
        if MAIN_HWND.load(Ordering::Relaxed) == added_hwnd {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(added_hwnd as *mut c_void)),
                    ADD_MESSAGE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    });
    std::thread::spawn(move || {
        while !crate::QUITTING.load(Ordering::Relaxed) {
            if let Some((playing, liked)) = unsafe { refresh_state(STATE_SCRIPT) } {
                let mut changed = false;
                if playing != PLAYING.swap(playing, Ordering::Relaxed) {
                    changed = true;
                }
                if liked != LIKED.swap(liked, Ordering::Relaxed) {
                    changed = true;
                }
                if changed {
                    request_icon_update();
                }
            }
            std::thread::sleep(Duration::from_millis(800));
        }
    });
}
