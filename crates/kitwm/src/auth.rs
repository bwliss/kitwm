//! Password authentication for the emergency lock screen.
//!
//! The compositor owns the fallback lock only when the shell's lock client has
//! died. Authentication goes through PAM (the same stack `login` and `hyprlock`
//! use) so the result is the user's real account password. This module is
//! deliberately small and link-time optional in spirit: a build without libpam
//! would fail to link, which is preferable to silently accepting any password.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;

const PAM_SUCCESS: c_int = 0;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
const PAM_SERVICE: &str = "login";

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

#[repr(C)]
struct PamConversation {
    conv: Option<
        unsafe extern "C" fn(
            c_int,
            *mut *const PamMessage,
            *mut *mut PamResponse,
            *mut c_void,
        ) -> c_int,
    >,
    appdata_ptr: *mut c_void,
}

#[repr(C)]
struct PamHandle {
    _private: [u8; 0],
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(
        service: *const c_char,
        user: *const c_char,
        conversation: *const PamConversation,
        handle: *mut *mut PamHandle,
    ) -> c_int;
    fn pam_authenticate(handle: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_acct_mgmt(handle: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_end(handle: *mut PamHandle, status: c_int) -> c_int;
    fn pam_strerror(handle: *mut PamHandle, status: c_int) -> *const c_char;
}

struct Answers {
    username: CString,
    password: CString,
}

unsafe extern "C" fn conversation(
    count: c_int,
    messages: *mut *const PamMessage,
    responses: *mut *mut PamResponse,
    appdata: *mut c_void,
) -> c_int {
    if count <= 0 || messages.is_null() || responses.is_null() || appdata.is_null() {
        return 19; // PAM_CONV_ERR
    }
    let answers = unsafe { &*(appdata.cast::<Answers>()) };
    let count = count as usize;
    let memory =
        unsafe { libc::calloc(count, std::mem::size_of::<PamResponse>()) } as *mut PamResponse;
    if memory.is_null() {
        return 5; // PAM_BUF_ERR
    }
    for index in 0..count {
        let message = unsafe { *messages.add(index) };
        if message.is_null() {
            continue;
        }
        let style = unsafe { (*message).msg_style };
        let answer = match style {
            PAM_PROMPT_ECHO_OFF => Some(&answers.password),
            PAM_PROMPT_ECHO_ON => Some(&answers.username),
            PAM_ERROR_MSG | PAM_TEXT_INFO => None,
            _ => None,
        };
        if let Some(answer) = answer {
            let duplicate = unsafe { libc::strdup(answer.as_ptr()) };
            if duplicate.is_null() {
                // Free anything already allocated before returning.
                for done in 0..index {
                    let response = unsafe { &mut *memory.add(done) };
                    if !response.resp.is_null() {
                        unsafe { libc::free(response.resp.cast()) };
                    }
                }
                unsafe { libc::free(memory.cast()) };
                return 5;
            }
            unsafe {
                (*memory.add(index)).resp = duplicate;
            }
        }
    }
    unsafe {
        *responses = memory;
    }
    PAM_SUCCESS
}

fn error_text(handle: *mut PamHandle, status: c_int) -> String {
    let pointer = unsafe { pam_strerror(handle, status) };
    if pointer.is_null() {
        return format!("PAM error {status}");
    }
    unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}

/// Returns the effective user's account name.
///
/// Environment variables are only a fallback; a compositor started by a
/// display manager or a service may not have `USER` set.
#[must_use]
pub fn current_user() -> String {
    let uid = unsafe { libc::getuid() };
    let mut passwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut buffer = [0_i8; 4096];
    let mut result: *mut libc::passwd = ptr::null_mut();
    let status = unsafe {
        libc::getpwuid_r(
            uid,
            passwd.as_mut_ptr(),
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut result,
        )
    };
    if status == 0 && !result.is_null() {
        let passwd = unsafe { passwd.assume_init() };
        if !passwd.pw_name.is_null() {
            let name = unsafe { CStr::from_ptr(passwd.pw_name) };
            if let Ok(name) = name.to_str() {
                if !name.is_empty() {
                    return name.to_owned();
                }
            }
        }
    }
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "root".into())
}

/// Authenticates `password` for `username` through the `login` PAM service.
pub fn authenticate(username: &str, password: &str) -> Result<(), String> {
    let user = CString::new(username).map_err(|_| "invalid user name".to_string())?;
    let service = CString::new(PAM_SERVICE).expect("static service name");
    let answers = Answers {
        username: user.clone(),
        password: CString::new(password).map_err(|_| "password contains a NUL".to_string())?,
    };
    let conversation = PamConversation {
        conv: Some(conversation),
        appdata_ptr: (&answers as *const Answers).cast_mut().cast(),
    };
    let mut handle: *mut PamHandle = ptr::null_mut();
    let status = unsafe { pam_start(service.as_ptr(), user.as_ptr(), &conversation, &mut handle) };
    if status != PAM_SUCCESS {
        return Err(error_text(handle, status));
    }
    let authenticated = unsafe { pam_authenticate(handle, 0) };
    if authenticated != PAM_SUCCESS {
        let message = error_text(handle, authenticated);
        unsafe { pam_end(handle, authenticated) };
        return Err(message);
    }
    let account = unsafe { pam_acct_mgmt(handle, 0) };
    unsafe { pam_end(handle, account) };
    if account != PAM_SUCCESS {
        return Err(format!("account check failed: {account}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_username_without_calling_pam() {
        assert!(authenticate("bad\0user", "secret").is_err());
    }

    #[test]
    fn current_user_is_non_empty() {
        assert!(!current_user().is_empty());
    }

    #[test]
    fn rejects_nul_passwords() {
        assert!(authenticate("miles", "bad\0password").is_err());
    }
}
