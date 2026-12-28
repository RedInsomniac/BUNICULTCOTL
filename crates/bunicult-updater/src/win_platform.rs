use std::path::PathBuf;

use crate::{Result, UpdaterError};

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as isize;
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;

    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_LOCATION: u32 = 33;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
    const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
    const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;

    #[repr(C)]
    struct PROCESSENTRY32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut PROCESSENTRY32W) -> i32;
        fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut PROCESSENTRY32W) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
    }

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(
            psz_agent_w: *const u16,
            dw_access_type: u32,
            psz_proxy_w: *const u16,
            psz_proxy_bypass_w: *const u16,
            dw_flags: u32,
        ) -> *mut c_void;
        fn WinHttpSetTimeouts(
            h_internet: *mut c_void,
            n_resolve_timeout: i32,
            n_connect_timeout: i32,
            n_send_timeout: i32,
            n_receive_timeout: i32,
        ) -> i32;
        fn WinHttpSetOption(
            h_internet: *mut c_void,
            dw_option: u32,
            lp_buffer: *const c_void,
            dw_buffer_length: u32,
        ) -> i32;
        fn WinHttpConnect(
            h_session: *mut c_void,
            pswz_server_name: *const u16,
            n_server_port: u16,
            dw_reserved: u32,
        ) -> *mut c_void;
        fn WinHttpOpenRequest(
            h_connect: *mut c_void,
            pwsz_verb: *const u16,
            pwsz_object_name: *const u16,
            pwsz_version: *const u16,
            pwsz_referrer: *const u16,
            ppwsz_accept_types: *const *const u16,
            dw_flags: u32,
        ) -> *mut c_void;
        fn WinHttpAddRequestHeaders(
            h_request: *mut c_void,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            dw_modifiers: u32,
        ) -> i32;
        fn WinHttpSendRequest(
            h_request: *mut c_void,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            lp_optional: *mut c_void,
            dw_optional_length: u32,
            dw_total_length: u32,
            dw_context: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(h_request: *mut c_void, lp_reserved: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(
            h_request: *mut c_void,
            dw_info_level: u32,
            pwsz_name: *const u16,
            lp_buffer: *mut c_void,
            lpdw_buffer_length: *mut u32,
            lpdw_index: *mut u32,
        ) -> i32;
        fn WinHttpReadData(
            h_request: *mut c_void,
            lp_buffer: *mut c_void,
            dw_number_of_bytes_to_read: u32,
            lpdw_number_of_bytes_read: *mut u32,
        ) -> i32;
        fn WinHttpCloseHandle(h_internet: *mut c_void) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }


    pub fn is_process_running(exe_name_ci: &str) -> Result<bool> {
        let target = exe_name_ci.to_ascii_lowercase();
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            let err = unsafe { GetLastError() };
            return Err(UpdaterError::new(
                "ERR_PROCESS_CHECK",
                format!("CreateToolhelp32Snapshot failed (Win32 error {err})"),
            ));
        }
        let mut entry = PROCESSENTRY32W {
            dw_size: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0u16; 260],
        };
        let mut found = false;
        let mut ok = unsafe { Process32FirstW(snap, &mut entry) };
        while ok != 0 {
            let nul = entry
                .sz_exe_file
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.sz_exe_file.len());
            let name = String::from_utf16_lossy(&entry.sz_exe_file[..nul]).to_ascii_lowercase();
            if name == target {
                found = true;
                break;
            }
            ok = unsafe { Process32NextW(snap, &mut entry) };
        }
        unsafe {
            CloseHandle(snap);
        }
        Ok(found)
    }

    fn reg_read_string(hkey: isize, subkey: &str, value: &str) -> Option<String> {
        let sub_w = to_wide(subkey);
        let val_w = to_wide(value);
        let mut cb_data: u32 = 0;
        let rc = unsafe {
            RegGetValueW(
                hkey,
                sub_w.as_ptr(),
                val_w.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut cb_data,
            )
        };
        if rc != 0 || cb_data < 2 || cb_data > 4096 {
            return None;
        }
        let mut buf = vec![0u16; (cb_data as usize).div_ceil(2)];
        let rc2 = unsafe {
            RegGetValueW(
                hkey,
                sub_w.as_ptr(),
                val_w.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                buf.as_mut_ptr() as *mut c_void,
                &mut cb_data,
            )
        };
        if rc2 != 0 {
            return None;
        }
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..nul]);
        if s.trim().is_empty() {
            None
        } else {
            Some(s)
        }
    }

    pub fn read_steam_path_from_registry() -> Option<PathBuf> {
        reg_read_string(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath")
            .or_else(|| {
                reg_read_string(
                    HKEY_LOCAL_MACHINE,
                    r"SOFTWARE\WOW6432Node\Valve\Steam",
                    "InstallPath",
                )
            })
            .or_else(|| reg_read_string(HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath"))
            .map(PathBuf::from)
    }

    struct WinHttpHandle(*mut c_void);
    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    pub fn http_get_no_redirect(
        url: &url::Url,
        headers: &[(&str, &str)],
        max_bytes: usize,
    ) -> Result<HttpResponse> {
        let host = url.host_str().ok_or_else(|| {
            UpdaterError::new("ERR_UNTRUSTED_ORIGIN", "URL is missing a host")
        })?;
        let is_https = url.scheme() == "https";
        let port = url.port_or_known_default().unwrap_or(if is_https { 443 } else { 80 });
        let mut path_and_query = url.path().to_string();
        if path_and_query.is_empty() {
            path_and_query.push('/');
        }
        if let Some(q) = url.query() {
            path_and_query.push('?');
            path_and_query.push_str(q);
        }

        let agent_w = to_wide("BUNICULTUpdater/0.1 (MC-010)");
        let h_session = WinHttpHandle(unsafe {
            WinHttpOpen(
                agent_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            )
        });
        if h_session.0.is_null() {
            let err = unsafe { GetLastError() };
            return Err(UpdaterError::new(
                "ERR_OFFLINE",
                format!("WinHttpOpen failed (Win32 error {err})"),
            ));
        }
        unsafe {
            WinHttpSetTimeouts(h_session.0, 10_000, 10_000, 15_000, 30_000);
        }

        let host_w = to_wide(host);
        let h_connect =
            WinHttpHandle(unsafe { WinHttpConnect(h_session.0, host_w.as_ptr(), port, 0) });
        if h_connect.0.is_null() {
            let err = unsafe { GetLastError() };
            return Err(UpdaterError::new(
                "ERR_OFFLINE",
                format!("WinHttpConnect failed (Win32 error {err})"),
            ));
        }

        let verb_w = to_wide("GET");
        let path_w = to_wide(&path_and_query);
        let req_flags = if is_https { WINHTTP_FLAG_SECURE } else { 0 };
        let h_req = WinHttpHandle(unsafe {
            WinHttpOpenRequest(
                h_connect.0,
                verb_w.as_ptr(),
                path_w.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                req_flags,
            )
        });
        if h_req.0.is_null() {
            let err = unsafe { GetLastError() };
            return Err(UpdaterError::new(
                "ERR_OFFLINE",
                format!("WinHttpOpenRequest failed (Win32 error {err})"),
            ));
        }

        // Disable automatic redirects so caller validates every redirect target against the allowlist.
        let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        unsafe {
            WinHttpSetOption(
                h_req.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                &never as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }

        for (k, v) in headers {
            let hdr_w = to_wide(&format!("{k}: {v}\r\n"));
            unsafe {
                WinHttpAddRequestHeaders(
                    h_req.0,
                    hdr_w.as_ptr(),
                    (hdr_w.len() - 1) as u32,
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                );
            }
        }

        let sent = unsafe {
            WinHttpSendRequest(h_req.0, ptr::null(), 0, ptr::null_mut(), 0, 0, 0)
        };
        if sent == 0 {
            let err = unsafe { GetLastError() };
            return Err(UpdaterError::new(
                "ERR_OFFLINE",
                format!("HTTP request failed / offline (Win32 error {err})"),
            ));
        }

        let recv = unsafe { WinHttpReceiveResponse(h_req.0, ptr::null_mut()) };
        if recv == 0 {
            let err = unsafe { GetLastError() };
            return Err(UpdaterError::new(
                "ERR_OFFLINE",
                format!("Failed receiving HTTP response (Win32 error {err})"),
            ));
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let ok_status = unsafe {
            WinHttpQueryHeaders(
                h_req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                &mut status as *mut u32 as *mut c_void,
                &mut status_len,
                ptr::null_mut(),
            )
        };
        if ok_status == 0 {
            return Err(UpdaterError::new(
                "ERR_HTTP_PROTOCOL",
                "Failed to read HTTP status code",
            ));
        }

        let mut location: Option<String> = None;
        let mut loc_len: u32 = 0;
        unsafe {
            WinHttpQueryHeaders(
                h_req.0,
                WINHTTP_QUERY_LOCATION,
                ptr::null(),
                ptr::null_mut(),
                &mut loc_len,
                ptr::null_mut(),
            );
        }
        if loc_len >= 2 && loc_len <= 8192 {
            let mut loc_buf = vec![0u16; (loc_len as usize).div_ceil(2)];
            let ok_loc = unsafe {
                WinHttpQueryHeaders(
                    h_req.0,
                    WINHTTP_QUERY_LOCATION,
                    ptr::null(),
                    loc_buf.as_mut_ptr() as *mut c_void,
                    &mut loc_len,
                    ptr::null_mut(),
                )
            };
            if ok_loc != 0 {
                let nul = loc_buf.iter().position(|&c| c == 0).unwrap_or(loc_buf.len());
                let s = String::from_utf16_lossy(&loc_buf[..nul]);
                if !s.is_empty() {
                    location = Some(s);
                }
            }
        }

        let mut body = Vec::new();
        let mut chunk = [0u8; 32 * 1024];
        loop {
            let mut read_bytes: u32 = 0;
            let ok_read = unsafe {
                WinHttpReadData(
                    h_req.0,
                    chunk.as_mut_ptr() as *mut c_void,
                    chunk.len() as u32,
                    &mut read_bytes,
                )
            };
            if ok_read == 0 {
                let err = unsafe { GetLastError() };
                return Err(UpdaterError::new(
                    "ERR_OFFLINE",
                    format!("WinHttpReadData failed (Win32 error {err})"),
                ));
            }
            if read_bytes == 0 {
                break;
            }
            let new_len = body.len().saturating_add(read_bytes as usize);
            if new_len > max_bytes {
                return Err(UpdaterError::new(
                    "ERR_RESPONSE_OVERSIZED",
                    format!(
                        "Remote response exceeded maximum allowed size of {max_bytes} bytes"
                    ),
                ));
            }
            body.extend_from_slice(&chunk[..read_bytes as usize]);
        }

        Ok(HttpResponse {
            status: status as u16,
            location,
            body,
        })
    }

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const BIF_RETURNONLYFSDIRS: u32 = 0x0000_0001;
    const BIF_NEWDIALOGSTYLE: u32 = 0x0000_0040;
    const BIF_NONEWFOLDERBUTTON: u32 = 0x0000_0200;

    #[repr(C)]
    struct BROWSEINFOW {
        hwnd_owner: *mut c_void,
        pidl_root: *const c_void,
        psz_display_name: *mut u16,
        lpsz_title: *const u16,
        ul_flags: u32,
        lpfn: *const c_void,
        l_param: isize,
        i_image: i32,
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
        fn CoTaskMemFree(pv: *mut c_void);
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHBrowseForFolderW(lpbi: *mut BROWSEINFOW) -> *mut c_void;
        fn SHGetPathFromIDListW(pidl: *const c_void, psz_path: *mut u16) -> i32;
    }

    pub fn browse_for_folder(title: &str) -> Option<PathBuf> {
        let title_w = to_wide(title);
        let mut display_buf = [0u16; 260];
        let mut path_buf = [0u16; 1024];
        let hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED) };
        let com_inited = hr >= 0;
        let mut bi = BROWSEINFOW {
            hwnd_owner: ptr::null_mut(),
            pidl_root: ptr::null(),
            psz_display_name: display_buf.as_mut_ptr(),
            lpsz_title: title_w.as_ptr(),
            ul_flags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_NONEWFOLDERBUTTON,
            lpfn: ptr::null(),
            l_param: 0,
            i_image: 0,
        };
        let pidl = unsafe { SHBrowseForFolderW(&mut bi) };
        let result = if !pidl.is_null() {
            let ok = unsafe { SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr()) };
            unsafe { CoTaskMemFree(pidl) };
            if ok != 0 {
                let nul = path_buf.iter().position(|&c| c == 0).unwrap_or(path_buf.len());
                let p = String::from_utf16_lossy(&path_buf[..nul]);
                if p.is_empty() { None } else { Some(PathBuf::from(p)) }
            } else {
                None
            }
        } else {
            None
        };
        if com_inited {
            unsafe { CoUninitialize() };
        }
        result
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn is_process_running(_exe_name_ci: &str) -> Result<bool> {
        Ok(false)
    }

    pub fn read_steam_path_from_registry() -> Option<PathBuf> {
        None
    }

    pub fn http_get_no_redirect(
        _url: &url::Url,
        _headers: &[(&str, &str)],
        _max_bytes: usize,
    ) -> Result<HttpResponse> {
        Err(UpdaterError::new(
            "ERR_PLATFORM",
            "WinHTTP client is only available on Windows",
        ))
    }

    pub fn browse_for_folder(_title: &str) -> Option<PathBuf> {
        None
    }
}

pub fn is_process_running(exe_name_ci: &str) -> Result<bool> {
    imp::is_process_running(exe_name_ci)
}

pub fn read_steam_path_from_registry() -> Option<PathBuf> {
    imp::read_steam_path_from_registry()
}

pub fn http_get_no_redirect(
    url: &url::Url,
    headers: &[(&str, &str)],
    max_bytes: usize,
) -> Result<HttpResponse> {
    imp::http_get_no_redirect(url, headers, max_bytes)
}

pub fn browse_for_folder(title: &str) -> Option<PathBuf> {
    imp::browse_for_folder(title)
}
