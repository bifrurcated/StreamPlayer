use anyhow::{Context, Result};
use std::{ptr::null_mut, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::{GetLastError, SetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        GetMonitorInfoW, GetStockObject, MonitorFromWindow, BLACK_BRUSH, MONITORINFO,
        MONITOR_DEFAULTTONEAREST,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

pub(super) struct Popout {
    hwnd: HWND,
    video: HWND,
    home: HWND,
}

fn resize(hwnd: HWND) {
    unsafe {
        let video = GetWindow(hwnd, GW_CHILD);
        let mut area: RECT = std::mem::zeroed();
        if !video.is_null() && GetClientRect(hwnd, &mut area) != 0 {
            SetWindowPos(
                video,
                null_mut(),
                0,
                0,
                area.right,
                area.bottom,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            return 0;
        }
        WM_SIZE => resize(hwnd),
        _ => {}
    }
    DefWindowProcW(hwnd, msg, w, l)
}

fn register_window_class() -> Result<u16> {
    static CLASS: OnceLock<std::result::Result<u16, u32>> = OnceLock::new();
    (*CLASS.get_or_init(|| unsafe {
        let class: Vec<_> = "StreamPlayer.PictureInPicture\0".encode_utf16().collect();
        let atom = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(null_mut()),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetStockObject(BLACK_BRUSH).cast(),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        });
        if atom == 0 {
            Err(GetLastError())
        } else {
            Ok(atom)
        }
    }))
    .map_err(|error| std::io::Error::from_raw_os_error(error as i32))
    .context(crate::i18n::text("Не удалось зарегистрировать окно PiP"))
}

fn reparent(video: HWND, target: HWND) -> Result<()> {
    unsafe {
        SetLastError(0);
        if SetParent(video, target).is_null() && GetLastError() != 0 {
            return Err(std::io::Error::last_os_error())
                .context(crate::i18n::text("Не удалось перенести видео"));
        }
    }
    Ok(())
}

impl Popout {
    pub(super) fn new(video: HWND, home: HWND, title: &str, scale: f32) -> Result<Self> {
        let class = register_window_class()?;
        let title: Vec<_> = title.encode_utf16().chain(Some(0)).collect();
        let width = (480. * scale) as i32;
        let height = (300. * scale) as i32;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class as usize as *const u16,
                title.as_ptr(),
                WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_CLIPCHILDREN,
                0,
                0,
                width,
                height,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null_mut()),
                null_mut(),
            )
        };
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error())
                .context(crate::i18n::text("Не удалось открыть окно PiP"));
        }
        let mut popout = Self {
            hwnd,
            video: null_mut(),
            home,
        };
        reparent(video, hwnd)?;
        popout.video = video;
        unsafe {
            let mut origin: RECT = std::mem::zeroed();
            let monitor = MonitorFromWindow(home, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..std::mem::zeroed()
            };
            if GetWindowRect(home, &mut origin) != 0 && GetMonitorInfoW(monitor, &mut info) != 0 {
                let area = info.rcWork;
                let x = (origin.right - width - 24)
                    .clamp(area.left, (area.right - width).max(area.left));
                let y = (origin.bottom - height - 48)
                    .clamp(area.top, (area.bottom - height).max(area.top));
                SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE);
            }
            ShowWindow(video, SW_SHOWNA);
            ShowWindow(hwnd, SW_SHOWNA);
        }
        resize(hwnd);
        Ok(popout)
    }

    pub(super) fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd) != 0 }
    }

    pub(super) fn dock(&mut self) -> Result<()> {
        if !self.video.is_null() {
            reparent(self.video, self.home)?;
            unsafe { ShowWindow(self.video, SW_HIDE) };
            self.video = null_mut();
        }
        Ok(())
    }
}

impl Drop for Popout {
    fn drop(&mut self) {
        let _ = self.dock();
        unsafe { DestroyWindow(self.hwnd) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_button_docks_the_same_topmost_video_surface() {
        let class: Vec<_> = "STATIC\0".encode_utf16().collect();
        let make = |style, parent| unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                null_mut(),
                style,
                0,
                0,
                320,
                220,
                parent,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        let home = make(WS_POPUP, null_mut());
        assert!(!home.is_null());
        let video = make(WS_CHILD, home);
        assert!(!video.is_null());
        {
            let mut popout = Popout::new(video, home, "Тест PiP", 1.).unwrap();
            unsafe {
                assert_eq!(GetParent(video), popout.hwnd);
                assert_ne!(
                    GetWindowLongW(popout.hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST,
                    0
                );
                SendMessageW(popout.hwnd, WM_CLOSE, 0, 0);
            }
            assert!(!popout.visible());
            popout.dock().unwrap();
            assert_eq!(unsafe { GetParent(video) }, home);
        }
        unsafe { DestroyWindow(home) };
    }
}
