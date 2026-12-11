mod popout;

use crate::{playback::Playback, preferences::Minimize};
use anyhow::{bail, Context, Result};
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ptr::null_mut;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{
        CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn, RGN_DIFF,
    },
    System::SystemServices::SS_BLACKRECT,
    UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, IsIconic, PostMessageW, RegisterWindowMessageW,
        SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOSIZE, SWP_NOZORDER,
        SW_HIDE, SW_SHOWNA, WM_LBUTTONDOWN, WM_NCDESTROY, WM_SIZE, WS_CHILD, WS_CLIPCHILDREN,
        WS_CLIPSIBLINGS,
    },
    UI::{
        Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
    },
};

/// A separate child owns the native video surface. All positions are client pixels.
type SurfaceRegion = ([i32; 4], [Option<[i32; 5]>; 3]);
type SurfaceClip = (Option<egui::Rect>, [Option<egui::Rect>; 3]);

pub struct VideoWindow {
    hwnd: HWND,
    parent: HWND,
    observer: Box<WindowObserver>,
    bounds: Option<[i32; 4]>,
    visible: bool,
    surface_region: Option<SurfaceRegion>,
    mouse_input: bool,
    popout: Option<popout::Popout>,
}

struct WindowObserver {
    message: u32,
    installed: Cell<bool>,
    minimized: Cell<bool>,
    policy: Cell<Minimize>,
    detached: Cell<bool>,
    player: RefCell<Option<Weak<dyn Playback>>>,
}

impl WindowObserver {
    fn apply(&self) {
        let Some(player) = self.player.borrow().as_ref().and_then(Weak::upgrade) else {
            return;
        };
        let mode = self.policy.get();
        let minimized = self.minimized.get() && !self.detached.get();
        crate::diagnostics::log(
            serde_json::json!({"event":"minimize","minimized":minimized,"mode":mode}),
        );
        if player
            .set_minimized(minimized, mode == Minimize::Pause)
            .is_err()
        {
            crate::diagnostics::log(serde_json::json!({"event":"minimize-error"}));
        }
    }
}

// Windows can stop scheduling egui frames while minimized. Deliver transitions on the
// UI message loop outside WM_SIZE so resizing the WebView cannot re-enter this handler.
unsafe extern "system" fn observe_size(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    if msg == WM_LBUTTONDOWN {
        // A click in the already-active parent need not trigger native activation.
        // Return keyboard input from the child WebView before winit handles the click.
        if GetFocus() != hwnd {
            SetFocus(hwnd);
        }
        return DefSubclassProc(hwnd, msg, w, l);
    }
    let state = &*(data as *const WindowObserver);
    if msg == state.message {
        let minimized = IsIconic(hwnd) != 0;
        if state.minimized.replace(minimized) != minimized {
            state.apply();
        }
        return DefSubclassProc(hwnd, msg, w, l);
    }
    if msg == WM_SIZE {
        PostMessageW(hwnd, state.message, 0, 0);
    } else if msg == WM_NCDESTROY {
        state.installed.set(false);
        RemoveWindowSubclass(hwnd, Some(observe_size), id);
    }
    DefSubclassProc(hwnd, msg, w, l)
}

#[cfg(test)]
#[test]
fn clicking_the_parent_returns_keyboard_focus_from_the_embedded_surface() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WS_POPUP};
    unsafe {
        let parent = CreateWindowExW(
            0,
            windows_sys::core::w!("STATIC"),
            null_mut(),
            WS_POPUP,
            0,
            0,
            640,
            480,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        assert!(!parent.is_null());
        let window = VideoWindow::under(parent).unwrap();
        SetFocus(window.hwnd);
        assert_eq!(GetFocus(), window.hwnd);
        SendMessageW(window.hwnd, WM_LBUTTONDOWN, 0, 0);
        assert_eq!(GetFocus(), window.hwnd);
        SendMessageW(parent, WM_LBUTTONDOWN, 0, 0);
        assert_eq!(GetFocus(), parent);
        drop(window);
        DestroyWindow(parent);
    }
}

impl VideoWindow {
    pub fn hide_host_for_shutdown(&mut self) {
        unsafe { ShowWindow(self.parent, SW_HIDE) };
        let _ = self.dock();
    }

    pub fn new(host: &impl HasWindowHandle) -> Result<Self> {
        let RawWindowHandle::Win32(parent) = host.window_handle()?.as_raw() else {
            bail!("{}", crate::i18n::text("Требуется окно Windows"));
        };
        Self::under(parent.hwnd.get() as HWND)
    }

    fn under(parent: HWND) -> Result<Self> {
        let class: Vec<_> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | SS_BLACKRECT,
                0,
                0,
                1,
                1,
                parent,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error())
                .context(crate::i18n::text("Создание области видео"));
        }
        let message_name: Vec<_> = "StreamDesk.WindowSizeChanged.1\0".encode_utf16().collect();
        let message = unsafe { RegisterWindowMessageW(message_name.as_ptr()) };
        let observer = Box::new(WindowObserver {
            message,
            installed: Cell::new(true),
            minimized: Cell::new(unsafe { IsIconic(parent) } != 0),
            policy: Cell::new(Minimize::Sound),
            detached: Cell::new(false),
            player: RefCell::new(None),
        });
        let id = hwnd as usize;
        if message == 0
            || unsafe {
                SetWindowSubclass(
                    parent,
                    Some(observe_size),
                    id,
                    &*observer as *const _ as usize,
                )
            } == 0
        {
            let err = std::io::Error::last_os_error();
            unsafe {
                DestroyWindow(hwnd);
            }
            return Err(err).context(crate::i18n::text("Наблюдение за сворачиванием окна"));
        }
        Ok(Self {
            hwnd,
            parent,
            observer,
            bounds: None,
            visible: false,
            surface_region: None,
            mouse_input: true,
            popout: None,
        })
    }

    pub fn sibling(&self) -> Result<Self> {
        Self::under(self.parent)
    }

    pub fn is_detached(&self) -> bool {
        self.popout.is_some()
    }

    pub fn detach(&mut self, title: &str, scale: f32) -> Result<()> {
        self.set_video_mouse_input(true);
        self.show_under_overlay(None, scale);
        self.popout = Some(popout::Popout::new(self.hwnd, self.parent, title, scale)?);
        self.observer.detached.set(true);
        self.observer.apply();
        Ok(())
    }

    pub fn dock(&mut self) -> Result<()> {
        if let Some(popout) = &mut self.popout {
            popout.dock()?;
            self.popout.take();
            self.visible = false;
            self.bounds = None;
            self.observer.detached.set(false);
            self.observer.apply();
        }
        Ok(())
    }

    pub fn poll_popout(&mut self) -> Result<()> {
        if self.popout.as_ref().is_some_and(|popout| !popout.visible()) {
            self.dock()?;
        }
        Ok(())
    }

    pub fn attach(&self, player: &Rc<dyn Playback>, mode: Minimize) {
        self.observer.policy.set(mode);
        *self.observer.player.borrow_mut() = Some(Rc::downgrade(player));
        self.observer.apply();
    }
    pub fn set_policy(&self, mode: Minimize) {
        self.observer.policy.set(mode);
        if self.observer.minimized.get() {
            self.observer.apply();
        }
    }

    pub fn handle(&self) -> isize {
        self.hwnd as isize
    }
    pub fn owner_handle(&self) -> isize {
        self.parent as isize
    }
    pub fn is_minimized(&self) -> bool {
        unsafe { IsIconic(self.parent) != 0 }
    }

    pub fn show_under_overlay(&mut self, popup: Option<egui::Rect>, scale: f32) {
        self.clip_surface(None, [popup, None], scale);
    }

    #[cfg(test)]
    pub fn show_under_overlays(&mut self, popups: [Option<egui::Rect>; 2], scale: f32) {
        self.clip_surface(None, popups, scale);
    }

    pub fn set_video_mouse_input(&mut self, enabled: bool) {
        let enabled = enabled || self.is_detached();
        if self.mouse_input != enabled {
            unsafe {
                EnableWindow(self.hwnd, i32::from(enabled));
            }
            self.mouse_input = enabled;
        }
    }

    pub fn clip_surface(
        &mut self,
        viewport: Option<egui::Rect>,
        popups: [Option<egui::Rect>; 2],
        scale: f32,
    ) {
        let bounds = self.bounds.filter(|_| self.visible && !self.is_detached());
        self.apply_surface_region(
            bounds,
            (viewport, [popups[0], popups[1], None]),
            scale,
            true,
        );
    }

    fn apply_surface_region(
        &mut self,
        bounds: Option<[i32; 4]>,
        (viewport, popups): SurfaceClip,
        scale: f32,
        redraw: bool,
    ) {
        // Preserve the native window's size. Reveal egui only where a popup covers it.
        let next = bounds.and_then(|[x, y, w, h]| {
            let full = [0, 0, w, h];
            let clip = viewport.map_or(full, |rect| {
                [
                    ((rect.left() * scale).ceil() as i32 - x).clamp(0, w),
                    ((rect.top() * scale).ceil() as i32 - y).clamp(0, h),
                    ((rect.right() * scale).floor() as i32 - x).clamp(0, w),
                    ((rect.bottom() * scale).floor() as i32 - y).clamp(0, h),
                ]
            });
            let holes = popups.map(|popup| {
                let popup = popup?;
                let left = (popup.left() * scale).ceil() as i32 - x;
                let top = (popup.top() * scale).ceil() as i32 - y;
                let right = (popup.right() * scale).floor() as i32 - x;
                let bottom = (popup.bottom() * scale).floor() as i32 - y;
                (right > 0 && bottom > 0 && left < w && top < h && right > left && bottom > top)
                    .then_some([left, top, right, bottom, (11. * scale).round() as i32])
            });
            (clip != full || holes.iter().any(Option::is_some)).then_some((clip, holes))
        });
        if next == self.surface_region {
            return;
        }
        unsafe {
            if let Some(([left, top, right, bottom], holes)) = next {
                let visible = CreateRectRgn(left, top, right, bottom);
                if visible.is_null() {
                    return;
                }
                let applied = holes.into_iter().flatten().all(|[x0, y0, x1, y1, radius]| {
                    let cover = CreateRoundRectRgn(x0, y0, x1, y1, radius, radius);
                    if cover.is_null() {
                        return false;
                    }
                    let combined = CombineRgn(visible, visible, cover, RGN_DIFF) != 0;
                    DeleteObject(cover);
                    combined
                }) && SetWindowRgn(self.hwnd, visible, i32::from(redraw)) != 0;
                if !applied {
                    DeleteObject(visible);
                    return;
                }
            } else if SetWindowRgn(self.hwnd, null_mut(), i32::from(redraw)) == 0 {
                return;
            }
        }
        self.surface_region = next;
    }

    pub fn place(&mut self, rect: Option<egui::Rect>, scale: f32) -> bool {
        self.place_surface(rect, scale, rect.is_some())
    }

    pub fn place_surface(&mut self, rect: Option<egui::Rect>, scale: f32, visible: bool) -> bool {
        self.place_with_clip(rect, scale, visible, None)
    }

    pub fn place_clipped(
        &mut self,
        rect: Option<egui::Rect>,
        scale: f32,
        clip: SurfaceClip,
    ) -> bool {
        self.place_with_clip(rect, scale, rect.is_some(), Some(clip))
    }

    fn place_with_clip(
        &mut self,
        rect: Option<egui::Rect>,
        scale: f32,
        visible: bool,
        clip: Option<SurfaceClip>,
    ) -> bool {
        // Minimized egui frames can have an empty layout. Keep the video HWND
        // at its normal size until restore; the player handles the chosen policy.
        if self.is_minimized() || self.is_detached() {
            return false;
        }
        let next = rect.map(|r| {
            [
                (r.min.x * scale).round() as i32,
                (r.min.y * scale).round() as i32,
                (r.width() * scale).round().max(1.0) as i32,
                (r.height() * scale).round().max(1.0) as i32,
            ]
        });
        let moved = self.bounds != next;
        if let Some(clip) = clip {
            // Prepare the final mask before moving the window so the compositor does
            // not briefly redraw it with the clip from the previous scroll position.
            self.apply_surface_region(next.filter(|_| visible), clip, scale, !moved);
        }
        if !moved && self.visible == visible {
            return false;
        }
        let resized = self.bounds.map(|[_, _, w, h]| (w, h)) != next.map(|[_, _, w, h]| (w, h));
        let visibility_changed = self.visible != visible;
        unsafe {
            if let Some([x, y, w, h]) = next.filter(|_| moved) {
                let mut flags = SWP_NOACTIVATE | SWP_NOZORDER;
                if !resized {
                    flags |= SWP_NOSIZE;
                }
                if clip.is_some() {
                    flags |= SWP_NOCOPYBITS;
                }
                SetWindowPos(self.hwnd, null_mut(), x, y, w, h, flags);
            }
            if visibility_changed {
                ShowWindow(self.hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
            }
        }
        self.bounds = next;
        self.visible = visible;
        // A translation alone leaves the WebView's client size and visibility intact.
        resized || visibility_changed
    }
}

impl Drop for VideoWindow {
    fn drop(&mut self) {
        let _ = self.dock();
        unsafe {
            if self.observer.installed.get() {
                RemoveWindowSubclass(self.parent, Some(observe_size), self.hwnd as usize);
            }
            DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
#[test]
fn native_overlays_do_not_move_or_resize_the_video_surface() {
    use egui::{pos2, vec2, Rect};
    use windows_sys::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{GetWindowRgn, PtInRegion},
        UI::WindowsAndMessaging::{GetWindowRect, WS_POPUP},
    };
    unsafe {
        let parent = CreateWindowExW(
            0,
            windows_sys::core::w!("STATIC"),
            null_mut(),
            WS_POPUP,
            0,
            0,
            640,
            480,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        assert!(!parent.is_null());
        let mut window = VideoWindow::under(parent).unwrap();
        window.place(
            Some(Rect::from_min_size(pos2(80., 52.), vec2(420., 300.))),
            1.25,
        );
        let initial = window.bounds;
        let hwnd = window.hwnd;
        let physical_rect = || {
            let mut rect: RECT = std::mem::zeroed();
            assert_ne!(GetWindowRect(hwnd, &mut rect), 0);
            [rect.left, rect.top, rect.right, rect.bottom]
        };
        let initial_rect = physical_rect();
        window.show_under_overlays(
            [
                Some(Rect::from_min_size(pos2(140., 56.), vec2(180., 160.))),
                Some(Rect::from_min_size(pos2(340., 200.), vec2(150., 144.))),
            ],
            1.25,
        );
        assert_eq!(window.bounds, initial);
        assert_eq!(physical_rect(), initial_rect);
        let region = CreateRectRgn(0, 0, 1, 1);
        assert_ne!(GetWindowRgn(window.hwnd, region), 0);
        assert_eq!(PtInRegion(region, 100, 42), 0);
        assert_ne!(PtInRegion(region, 8, 42), 0);
        assert_ne!(PtInRegion(region, 100, 260), 0);
        assert_eq!(PtInRegion(region, 415, 260), 0);
        window.show_under_overlay(None, 1.25);
        assert_eq!(GetWindowRgn(window.hwnd, region), 0);
        assert_eq!(physical_rect(), initial_rect);

        // Scrolling moves the surface and clips the portion above the viewport.
        let viewport = Rect::from_min_size(pos2(80., 52.), vec2(420., 370.));
        for y in [31., -7., -28., -260., -28.] {
            let video = Rect::from_min_size(pos2(80., y), vec2(420., 300.));
            assert!(!window.place_clipped(Some(video), 1.25, (Some(viewport), [None, None, None])));
            let scrolled = physical_rect();
            assert_eq!(scrolled[3] - scrolled[1], initial_rect[3] - initial_rect[1]);
            assert_eq!(
                scrolled[1] - initial_rect[1],
                (y * 1.25_f32).round() as i32 - 65
            );
            assert_ne!(GetWindowRgn(window.hwnd, region), 0);
            let clip_y = ((viewport.top() - y) * 1.25).round() as i32;
            assert_eq!(PtInRegion(region, 20, clip_y - 2), 0);
            assert_eq!(PtInRegion(region, 20, clip_y + 2) != 0, y > -248.);
        }
        assert_ne!(GetWindowRgn(window.hwnd, region), 0);
        assert_eq!(PtInRegion(region, 20, 70), 0);
        assert_ne!(PtInRegion(region, 20, 140), 0);

        DeleteObject(region);
        drop(window);
        DestroyWindow(parent);
    }
}
