//! Genuine `System32\version.dll` dynamic symbol forwarder for Windows Project Phoenix injection.
//!
//! When compiled as `version.dll` and placed next to `Discord.exe`, Windows loads this library
//! automatically without modifying Discord's signed PE binary while every Win32 `version.dll` export
//! forwards transparently to `C:\Windows\System32\version.dll`.

use std::ffi::{c_char, c_void};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

type RawFarProc = unsafe extern "system" fn() -> isize;

struct RealVersionDll(HMODULE);
// SAFETY: `HMODULE` is an immutable process-wide OS module base address once loaded.
unsafe impl Send for RealVersionDll {}
unsafe impl Sync for RealVersionDll {}

static SYSTEM_VERSION_DLL: OnceLock<Option<RealVersionDll>> = OnceLock::new();

fn real_version_dll() -> Option<HMODULE> {
    SYSTEM_VERSION_DLL
        .get_or_init(|| {
            let mut sys_dir = [0u16; 260];
            // SAFETY: `sys_dir` is a valid stack buffer of 260 UTF-16 code units.
            let len =
                unsafe { GetSystemDirectoryW(sys_dir.as_mut_ptr(), sys_dir.len() as u32) } as usize;
            if len == 0 || len + 13 >= sys_dir.len() {
                return None;
            }
            let suffix: Vec<u16> = "\\version.dll\0".encode_utf16().collect();
            let mut full_path = Vec::with_capacity(len + suffix.len());
            full_path.extend_from_slice(&sys_dir[..len]);
            full_path.extend_from_slice(&suffix);

            // SAFETY: `full_path` is NUL-terminated UTF-16 pointing to `System32\version.dll`.
            let handle = unsafe { LoadLibraryW(full_path.as_ptr()) };
            if handle.is_null() {
                None
            } else {
                Some(RealVersionDll(handle))
            }
        })
        .as_ref()
        .map(|h| h.0)
}

unsafe fn resolve_proc(nul_terminated_name: &[u8]) -> Option<RawFarProc> {
    let module = real_version_dll()?;
    // SAFETY: `nul_terminated_name` is NUL-terminated ASCII and `module` is a valid `HMODULE`.
    unsafe { GetProcAddress(module, nul_terminated_name.as_ptr()) }
}

macro_rules! forward_version_export {
    ($fn_name:ident ( $( $arg:ident : $arg_ty:ty ),* $(,)? ) -> $ret_ty:ty, $symbol_bytes:literal) => {
        /// Forwards directly to the corresponding Win32 `C:\Windows\System32\version.dll` export.
        ///
        /// # Safety
        /// Caller must uphold the Win32 ABI pointer validity invariants required by Microsoft's
        /// `version.dll` specification for this export.
        #[no_mangle]
        pub unsafe extern "system" fn $fn_name( $( $arg : $arg_ty ),* ) -> $ret_ty {
            type TargetFn = unsafe extern "system" fn( $( $arg_ty ),* ) -> $ret_ty;
            // SAFETY: `$symbol_bytes` resolves the exact matching Win32 export from `System32\version.dll`.
            unsafe {
                match resolve_proc($symbol_bytes) {
                    Some(raw) => {
                        let target = std::mem::transmute::<RawFarProc, TargetFn>(raw);
                        target( $( $arg ),* )
                    }
                    None => 0 as $ret_ty,
                }
            }
        }
    };
}

forward_version_export!(
    GetFileVersionInfoSizeA(lptstr_filename: *const u8, lpdw_handle: *mut u32) -> u32,
    b"GetFileVersionInfoSizeA\0"
);
forward_version_export!(
    GetFileVersionInfoSizeW(lptstr_filename: *const u16, lpdw_handle: *mut u32) -> u32,
    b"GetFileVersionInfoSizeW\0"
);
forward_version_export!(
    GetFileVersionInfoA(
        lptstr_filename: *const u8,
        dw_handle: u32,
        dw_len: u32,
        lp_data: *mut c_void,
    ) -> i32,
    b"GetFileVersionInfoA\0"
);
forward_version_export!(
    GetFileVersionInfoW(
        lptstr_filename: *const u16,
        dw_handle: u32,
        dw_len: u32,
        lp_data: *mut c_void,
    ) -> i32,
    b"GetFileVersionInfoW\0"
);
forward_version_export!(
    GetFileVersionInfoSizeExA(
        dw_flags: u32,
        lpwstr_filename: *const u8,
        lpdw_handle: *mut u32,
    ) -> u32,
    b"GetFileVersionInfoSizeExA\0"
);
forward_version_export!(
    GetFileVersionInfoSizeExW(
        dw_flags: u32,
        lpwstr_filename: *const u16,
        lpdw_handle: *mut u32,
    ) -> u32,
    b"GetFileVersionInfoSizeExW\0"
);
forward_version_export!(
    GetFileVersionInfoExA(
        dw_flags: u32,
        lpwstr_filename: *const u8,
        dw_handle: u32,
        dw_len: u32,
        lp_data: *mut c_void,
    ) -> i32,
    b"GetFileVersionInfoExA\0"
);
forward_version_export!(
    GetFileVersionInfoExW(
        dw_flags: u32,
        lpwstr_filename: *const u16,
        dw_handle: u32,
        dw_len: u32,
        lp_data: *mut c_void,
    ) -> i32,
    b"GetFileVersionInfoExW\0"
);
forward_version_export!(
    GetFileVersionInfoByHandle(
        dw_flags: u32,
        h_file: *mut c_void,
        lplp_data: *mut *mut c_void,
        pdw_len: *mut u32,
    ) -> i32,
    b"GetFileVersionInfoByHandle\0"
);
forward_version_export!(
    VerFindFileA(
        u_flags: u32,
        sz_file_name: *const u8,
        sz_win_dir: *const u8,
        sz_app_dir: *const u8,
        sz_cur_dir: *mut u8,
        pu_cur_dir_len: *mut u32,
        sz_dest_dir: *mut u8,
        pu_dest_dir_len: *mut u32,
    ) -> u32,
    b"VerFindFileA\0"
);
forward_version_export!(
    VerFindFileW(
        u_flags: u32,
        sz_file_name: *const u16,
        sz_win_dir: *const u16,
        sz_app_dir: *const u16,
        sz_cur_dir: *mut u16,
        pu_cur_dir_len: *mut u32,
        sz_dest_dir: *mut u16,
        pu_dest_dir_len: *mut u32,
    ) -> u32,
    b"VerFindFileW\0"
);
forward_version_export!(
    VerInstallFileA(
        u_flags: u32,
        sz_src_file_name: *const u8,
        sz_dest_file_name: *const u8,
        sz_src_dir: *const u8,
        sz_dest_dir: *const u8,
        sz_cur_dir: *const u8,
        sz_tmp_file: *mut u8,
        pu_tmp_file_len: *mut u32,
    ) -> u32,
    b"VerInstallFileA\0"
);
forward_version_export!(
    VerInstallFileW(
        u_flags: u32,
        sz_src_file_name: *const u16,
        sz_dest_file_name: *const u16,
        sz_src_dir: *const u16,
        sz_dest_dir: *const u16,
        sz_cur_dir: *const u16,
        sz_tmp_file: *mut u16,
        pu_tmp_file_len: *mut u32,
    ) -> u32,
    b"VerInstallFileW\0"
);
forward_version_export!(
    VerLanguageNameA(w_lang: u32, sz_lang: *mut u8, cch_lang: u32) -> u32,
    b"VerLanguageNameA\0"
);
forward_version_export!(
    VerLanguageNameW(w_lang: u32, sz_lang: *mut u16, cch_lang: u32) -> u32,
    b"VerLanguageNameW\0"
);
forward_version_export!(
    VerQueryValueA(
        p_block: *const c_void,
        lp_sub_block: *const c_char,
        lplp_buffer: *mut *mut c_void,
        pu_len: *mut u32,
    ) -> i32,
    b"VerQueryValueA\0"
);
forward_version_export!(
    VerQueryValueW(
        p_block: *const c_void,
        lp_sub_block: *const u16,
        lplp_buffer: *mut *mut c_void,
        pu_len: *mut u32,
    ) -> i32,
    b"VerQueryValueW\0"
);
