//! Whether the system clipboard changed, without reading it (Universal
//! Clipboard, ADR-024): the system's own change counter, which goes up on
//! every copy, by any app. The app compares it with the last one it saw
//! and reads the clipboard (through NSH) only when it moved, so watching
//! costs nothing and, on iOS, never shows the paste prompt.
//!
//! - **Windows**: `GetClipboardSequenceNumber`.
//! - **macOS**: `NSPasteboard.generalPasteboard.changeCount`.
//! - **iOS**: `UIPasteboard.generalPasteboard.changeCount` (reading the
//!   count asks nothing; reading the content may).
//! - **Linux, Android**: none (`None`): the app compares what the
//!   clipboard holds instead (Android lets only the app in front read it).

/// The system clipboard's change counter, where the system has one.
pub fn change_count() -> Option<u64> {
    imp::change_count()
}

/// Whether [`change_count`] answers on this platform.
pub fn has_change_count() -> bool {
    cfg!(any(windows, target_os = "macos", target_os = "ios"))
}

#[cfg(windows)]
mod imp {
    pub fn change_count() -> Option<u64> {
        // SAFETY: no arguments; reads a counter. 0 means no access to the
        // window station's clipboard.
        let n = unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() };
        (n != 0).then_some(u64::from(n))
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod imp {
    use objc2::{
        msg_send,
        rc::Retained,
        runtime::{AnyClass, AnyObject},
    };

    pub fn change_count() -> Option<u64> {
        #[cfg(target_os = "macos")]
        let class = AnyClass::get(c"NSPasteboard")?;
        #[cfg(target_os = "ios")]
        let class = AnyClass::get(c"UIPasteboard")?;
        // SAFETY: `generalPasteboard` and `changeCount` are the class's,
        // with these types (NSInteger is isize).
        unsafe {
            let board: Option<Retained<AnyObject>> = msg_send![class, generalPasteboard];
            let count: isize = msg_send![&*board?, changeCount];
            Some(count as u64)
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "ios")))]
mod imp {
    pub fn change_count() -> Option<u64> {
        None
    }
}
