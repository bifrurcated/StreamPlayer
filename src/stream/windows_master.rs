use anyhow::{ensure, Result};
use std::{
    ffi::c_void,
    io,
    mem::size_of,
    ptr::{null, null_mut, NonNull},
    time::Instant,
};
use url::{Position, Url};
use windows_sys::{core::w, Win32::Networking::WinHttp::*};

struct Handle(NonNull<c_void>);

impl Handle {
    fn new(raw: *mut c_void) -> io::Result<Self> {
        NonNull::new(raw)
            .map(Self)
            .ok_or_else(io::Error::last_os_error)
    }
    fn raw(&self) -> *mut c_void {
        self.0.as_ptr()
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.raw());
        }
    }
}

fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Read only the already-authorized live master from Twitch, using Windows'
/// system HTTPS client. The caller keeps its original manifest on any failure.
pub(super) fn read(url: &Url) -> Result<String> {
    ensure!(
        url.scheme() == "https"
            && url.host_str() == Some("usher.ttvnw.net")
            && url.port_or_known_default() == Some(443)
            && url.path().starts_with("/api/v2/channel/hls/"),
        "{}",
        crate::i18n::text("Некорректный адрес плейлиста Twitch")
    );
    let target: Vec<u16> = url[Position::BeforePath..Position::AfterQuery]
        .encode_utf16()
        .chain([0])
        .collect();
    // Use the URL query's original percent-encoding, including the signature.
    // WinHTTP does not follow redirects or use automatic logon/cookies here.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("StreamPlayer/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        checked(WinHttpSetTimeouts(session.raw(), 1500, 2000, 2000, 2500))?;
        let connection = Handle::new(WinHttpConnect(session.raw(), w!("usher.ttvnw.net"), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.raw(),
            w!("GET"),
            target.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE_QUERY,
        ))?;
        let disabled =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        checked(WinHttpSetOption(
            request.raw(),
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&disabled as *const u32).cast(),
            size_of::<u32>() as u32,
        ))?;
        checked(WinHttpSendRequest(
            request.raw(),
            null(),
            0,
            null(),
            0,
            0,
            0,
        ))?;
        checked(WinHttpReceiveResponse(request.raw(), null_mut()))?;
        let mut status = 0u32;
        let mut size = size_of::<u32>() as u32;
        checked(WinHttpQueryHeaders(
            request.raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status as *mut u32).cast(),
            &mut size,
            null_mut(),
        ))?;
        ensure!(
            status == 200,
            "{}",
            crate::i18n::format(
                "Плейлист Twitch недоступен (HTTP {0})",
                &[(status).to_string()]
            )
        );
        let mut body = Vec::new();
        let mut buf = [0u8; 8192];
        let start = Instant::now();
        loop {
            let mut count = 0;
            checked(WinHttpReadData(
                request.raw(),
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut count,
            ))?;
            if count == 0 {
                break;
            }
            ensure!(
                body.len() + count as usize <= super::MAX_PLAYLIST as usize
                    && start.elapsed().as_secs() < 5,
                "{}",
                crate::i18n::text("Превышен предел чтения плейлиста Twitch")
            );
            body.extend_from_slice(&buf[..count as usize]);
        }
        Ok(String::from_utf8(body)?)
    }
}
