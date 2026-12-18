//! Thin Win32 wrappers: WinHTTP fetch, local time, paths, startup registration.

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;

use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::Foundation::SYSTEMTIME;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Local time
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct LocalNow {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
}

pub fn local_now() -> LocalNow {
    let mut st = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    unsafe {
        GetLocalTime(&mut st);
    }
    LocalNow {
        year: st.wYear,
        month: st.wMonth,
        day: st.wDay,
        hour: st.wHour,
        minute: st.wMinute,
    }
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| exe_dir());
    base.join("ModelRadar")
}

pub fn state_path() -> PathBuf {
    data_dir().join("state.json")
}

pub fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("OPENCODE_CONFIG") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("opencode").join("opencode.json")
}

// ---------------------------------------------------------------------------
// WinHTTP fetch (system TLS, proxy aware, no third-party TLS stack)
// ---------------------------------------------------------------------------

const USER_AGENT: &str = "ModelRadar/0.1 (Windows; +https://models.dev)";

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

pub fn http_get(host: &str, path: &str) -> Result<Vec<u8>, String> {
    http_get_headers(host, path, "")
}

/// GET with extra request headers. `extra` must terminate every header line
/// with CRLF (it is appended verbatim after the default headers).
pub fn http_get_headers(host: &str, path: &str, extra: &str) -> Result<Vec<u8>, String> {
    let agent = wide(USER_AGENT);
    let host_w = wide(host);
    let path_w = wide(path);
    let verb_w = wide("GET");
    let headers = wide(&format!(
        "Accept: application/json\r\nAccept-Encoding: identity\r\nCache-Control: no-cache\r\n{extra}"
    ));

    unsafe {
        let session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
        if session.is_null() {
            return Err(format!("WinHttpOpen failed ({})", GetLastError()));
        }
        let session = Handle(session);
        WinHttpSetTimeouts(session.0, 8_000, 8_000, 10_000, 25_000);

        let connect = WinHttpConnect(session.0, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0);
        if connect.is_null() {
            return Err(format!("WinHttpConnect failed ({})", GetLastError()));
        }
        let connect = Handle(connect);

        let request = WinHttpOpenRequest(
            connect.0,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            return Err(format!("WinHttpOpenRequest failed ({})", GetLastError()));
        }
        let request = Handle(request);

        let header_len = (headers.len() - 1) as u32; // without trailing NUL
        if WinHttpSendRequest(
            request.0,
            headers.as_ptr(),
            header_len,
            ptr::null_mut(),
            0,
            0,
            0,
        ) == 0
        {
            return Err(format!("request failed ({})", GetLastError()));
        }

        if WinHttpReceiveResponse(request.0, ptr::null_mut()) == 0 {
            return Err(format!("no response ({})", GetLastError()));
        }

        let mut status: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_len,
            ptr::null_mut(),
        );
        if status != 200 {
            return Err(format!("HTTP {status}"));
        }

        let mut body: Vec<u8> = Vec::with_capacity(1024 * 1024);
        loop {
            let mut available: u32 = 0;
            if WinHttpQueryDataAvailable(request.0, &mut available) == 0 {
                return Err(format!("read failed ({})", GetLastError()));
            }
            if available == 0 {
                break;
            }
            let want = available.min(256 * 1024) as usize;
            let start = body.len();
            body.resize(start + want, 0);
            let mut read: u32 = 0;
            if WinHttpReadData(
                request.0,
                body.as_mut_ptr().add(start) as *mut c_void,
                want as u32,
                &mut read,
            ) == 0
            {
                return Err(format!("read failed ({})", GetLastError()));
            }
            body.truncate(start + read as usize);
            if read == 0 {
                break;
            }
            if body.len() > 64 * 1024 * 1024 {
                return Err("response too large".into());
            }
        }
        if body.is_empty() {
            return Err("empty response".into());
        }
        Ok(body)
    }
}

// ---------------------------------------------------------------------------
// Startup registration (HKCU Run, no admin, no scheduled task)
// ---------------------------------------------------------------------------

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "ModelRadar";

fn open_run_key(access: u32) -> Option<HKEY> {
    let sub = wide(RUN_KEY);
    let mut key: HKEY = ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, access, &mut key) };
    if rc == 0 && !key.is_null() {
        Some(key)
    } else {
        None
    }
}

/// Register (or refresh) the autostart entry pointing at the current exe.
pub fn register_startup() {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return,
    };
    let cmd = format!("\"{}\"", exe.display());
    let sub = wide(RUN_KEY);
    let name = wide(RUN_VALUE);
    let data = wide(&cmd);
    let mut key: HKEY = ptr::null_mut();
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            ptr::null(),
            0,
            KEY_SET_VALUE,
            ptr::null(),
            &mut key,
            ptr::null_mut(),
        )
    };
    if rc != 0 || key.is_null() {
        return;
    }
    unsafe {
        RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr() as *const u8,
            (data.len() * 2) as u32,
        );
        RegCloseKey(key);
    }
}

/// Remove the autostart entry (used by `--uninstall`).
pub fn unregister_startup() {
    let name = wide(RUN_VALUE);
    if let Some(key) = open_run_key(KEY_SET_VALUE) {
        unsafe {
            let _ = windows_sys::Win32::System::Registry::RegDeleteValueW(key, name.as_ptr());
            RegCloseKey(key);
        }
    }
}

/// Returns true if another instance already owns the single-instance mutex.
pub fn already_running() -> bool {
    let name = wide("Local\\ModelRadarSingleton");
    unsafe {
        let h = CreateMutexW(ptr::null(), 0, name.as_ptr());
        if h.is_null() {
            return false;
        }
        // Intentionally leaked: the mutex must live for the whole process.
        GetLastError() == ERROR_ALREADY_EXISTS
    }
}
