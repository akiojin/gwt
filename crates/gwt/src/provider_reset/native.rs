//! Human consent from an OS dialog, never from agent-supplied JSON or stdin.

pub(crate) const APPROVE_LABEL: &str = "Redeem free reset";

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn buttons(action: &str) -> rfd::MessageButtons {
    // The first/default and third/Escape buttons both decline. Inverting an
    // OkCancel pair would make Escape look like approval on some backends.
    rfd::MessageButtons::YesNoCancelCustom("Cancel".into(), action.into(), "Close".into())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn approved(action: &str, result: rfd::MessageDialogResult) -> bool {
    matches!(result, rfd::MessageDialogResult::Custom(label) if label == action)
}

pub(crate) fn confirm(prompt: &str) -> Result<bool, String> {
    confirm_with("GWT — Free Codex reset", APPROVE_LABEL, prompt)
}

/// Where a window of `size` stands in the middle of a screen's free area,
/// `(left, top, right, bottom)`. One that is larger begins at its corner, so
/// that its title and its first lines are always seen.
#[cfg(any(target_os = "windows", test))]
fn in_the_middle((width, height): (i32, i32), area: (i32, i32, i32, i32)) -> (i32, i32) {
    let (left, top, right, bottom) = area;
    (
        left + ((right - left - width) / 2).max(0),
        top + ((bottom - top - height) / 2).max(0),
    )
}

/// For a window that answers what the person just pressed: it opens in front of
/// the others. One that an agent asks for must not come up under the pointer.
pub(crate) fn confirm_in_front(title: &str, action: &str, prompt: &str) -> Result<bool, String> {
    #[cfg(all(target_os = "windows", not(test)))]
    let _in_front = in_front::InFront::soon();
    confirm_with(title, action, prompt)
}

/// Windows lets a program that is not in front open its window only behind the
/// others, and puts it on the main screen: the person saw a flashing taskbar
/// button at most. This keeps the window above the others, on the screen they
/// were working at. It takes no keyboard focus.
///
/// On a Mac the system itself draws rfd's window without a parent, in front of
/// every program's windows, so nothing is needed there.
#[cfg(all(target_os = "windows", not(test)))]
mod in_front {
    use super::in_the_middle;
    use std::cell::Cell;
    use windows::{
        core::BOOL,
        Win32::{
            Foundation::{HWND, LPARAM, RECT},
            Graphics::Gdi::{
                GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
            },
            System::Threading::GetCurrentThreadId,
            UI::WindowsAndMessaging::{
                EnumThreadWindows, GetForegroundWindow, GetWindowRect, IsWindowVisible, KillTimer,
                SetTimer, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE,
            },
        },
    };

    const LOOK_EVERY_MS: u32 = 50;

    thread_local! {
        // The timer's calls come from the dialog's own loop on this thread.
        static SCREEN: Cell<HMONITOR> = const { Cell::new(HMONITOR(std::ptr::null_mut())) };
    }

    /// While this lives, the window this thread opens is brought in front once.
    pub(super) struct InFront(usize);

    impl InFront {
        /// Call right before the window is opened, while the one the person
        /// pressed something in is still in front.
        pub(super) fn soon() -> Self {
            // SAFETY: plain queries, and a timer without a window, which this
            // thread's message loop calls and `Drop` ends.
            unsafe {
                SCREEN.set(MonitorFromWindow(
                    GetForegroundWindow(),
                    MONITOR_DEFAULTTONEAREST,
                ));
                Self(SetTimer(None, 0, LOOK_EVERY_MS, Some(look)))
            }
        }
    }

    impl Drop for InFront {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: this thread's own timer. It may have ended already.
                let _ = unsafe { KillTimer(None, self.0) };
            }
        }
    }

    unsafe extern "system" fn look(_: HWND, _: u32, timer: usize, _: u32) {
        let mut window = HWND::default();
        // SAFETY: `window` outlives the call, which is over before it returns.
        unsafe {
            let _ = EnumThreadWindows(
                GetCurrentThreadId(),
                Some(visible),
                LPARAM(&raw mut window as isize),
            );
            if !window.is_invalid() && raise(window).is_ok() {
                let _ = KillTimer(None, timer);
            }
        }
    }

    unsafe extern "system" fn visible(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the `HWND` of the call in `look`.
        unsafe {
            let shown = IsWindowVisible(window).as_bool();
            if shown {
                *(found.0 as *mut HWND) = window;
            }
            BOOL::from(!shown)
        }
    }

    unsafe fn raise(window: HWND) -> windows::core::Result<()> {
        let mut now = RECT::default();
        let mut screen = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: both structures are this call's own and have their sizes.
        unsafe {
            GetWindowRect(window, &mut now)?;
            let (x, y) = if GetMonitorInfoW(SCREEN.get(), &mut screen).as_bool() {
                let free = screen.rcWork;
                in_the_middle(
                    (now.right - now.left, now.bottom - now.top),
                    (free.left, free.top, free.right, free.bottom),
                )
            } else {
                (now.left, now.top)
            };
            SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            )
        }
    }
}

/// GTK's dialog, opened from the system library only when it is needed.
///
/// Linking GTK made every gwtd start load about seventy libraries, and a gwtd
/// starts for each tool call of each agent (docs/perf/issue-8631/seats.md).
#[cfg(all(target_os = "linux", not(test)))]
mod gtk_dialog {
    use std::{
        ffi::{c_char, c_int, c_uint, c_void, CStr, CString},
        ptr,
    };

    const MODAL: c_uint = 1;
    const WARNING: c_int = 1;
    const NO_BUTTONS: c_int = 0;
    const ACCEPT: c_int = -3;
    const CANCEL: c_int = -6;
    const NO_DISPLAY: &str = "Native confirmation requires an available desktop display";

    type Widget = *mut c_void;
    type New = unsafe extern "C" fn(Widget, c_uint, c_int, c_int, *const c_char, ...) -> Widget;

    /// Returns true only for the action's own button.
    pub(super) fn confirm(
        title: &str,
        text: &str,
        prompt: &str,
        action: &str,
    ) -> Result<bool, String> {
        let text_of = |value: &str| CString::new(value).map_err(|error| error.to_string());
        let (title, text, prompt, action) = (
            text_of(title)?,
            text_of(text)?,
            text_of(prompt)?,
            text_of(action)?,
        );
        // SAFETY: the names and signatures are GTK 3's stable C interface, the
        // strings outlive the dialog, and this is the process's main thread.
        unsafe {
            let library = libc::dlopen(c"libgtk-3.so.0".as_ptr(), libc::RTLD_NOW);
            if library.is_null() {
                return Err(NO_DISPLAY.into());
            }
            let symbol = |name: &CStr| {
                let found = libc::dlsym(library, name.as_ptr());
                (!found.is_null()).then_some(found).ok_or(NO_DISPLAY)
            };
            let init: unsafe extern "C" fn(*mut c_int, *mut c_void) -> c_int =
                std::mem::transmute(symbol(c"gtk_init_check")?);
            let new: New = std::mem::transmute(symbol(c"gtk_message_dialog_new")?);
            let set_prompt: unsafe extern "C" fn(Widget, *const c_char, ...) =
                std::mem::transmute(symbol(c"gtk_message_dialog_format_secondary_text")?);
            let set_title: unsafe extern "C" fn(Widget, *const c_char) =
                std::mem::transmute(symbol(c"gtk_window_set_title")?);
            let add_button: unsafe extern "C" fn(Widget, *const c_char, c_int) -> Widget =
                std::mem::transmute(symbol(c"gtk_dialog_add_button")?);
            let set_default: unsafe extern "C" fn(Widget, c_int) =
                std::mem::transmute(symbol(c"gtk_dialog_set_default_response")?);
            let run: unsafe extern "C" fn(Widget) -> c_int =
                std::mem::transmute(symbol(c"gtk_dialog_run")?);
            let close: unsafe extern "C" fn(Widget) =
                std::mem::transmute(symbol(c"gtk_window_close")?);

            if init(ptr::null_mut(), ptr::null_mut()) == 0 {
                return Err(NO_DISPLAY.into());
            }
            let verbatim = c"%s".as_ptr();
            let dialog = new(
                ptr::null_mut(),
                MODAL,
                WARNING,
                NO_BUTTONS,
                verbatim,
                text.as_ptr(),
            );
            if dialog.is_null() {
                return Err(NO_DISPLAY.into());
            }
            set_prompt(dialog, verbatim, prompt.as_ptr());
            set_title(dialog, title.as_ptr());
            add_button(dialog, c"Cancel".as_ptr(), CANCEL);
            add_button(dialog, action.as_ptr(), ACCEPT);
            set_default(dialog, CANCEL);
            let response = run(dialog);
            close(dialog);
            Ok(response == ACCEPT)
        }
    }
}

/// Call on gwtd's main thread, outside an async runtime. Linux deliberately
/// uses GTK directly: rfd's default Linux message backend runs PATH's zenity,
/// which is not an appropriate authority for an agent-requested approval.
#[cfg(not(test))]
fn confirm_with(title: &str, action: &str, prompt: &str) -> Result<bool, String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        Ok(approved(
            action,
            rfd::MessageDialog::new()
                .set_title(title)
                .set_description(prompt)
                .set_level(rfd::MessageLevel::Warning)
                .set_buttons(buttons(action))
                .show(),
        ))
    }
    #[cfg(target_os = "linux")]
    {
        let text = if action == APPROVE_LABEL {
            "Redeem one free Codex reset?"
        } else {
            action
        };
        gtk_dialog::confirm(title, text, prompt, action)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (title, prompt);
        Err(if action == APPROVE_LABEL {
            "Native free-reset confirmation is unavailable on this platform"
        } else {
            "Native confirmation is unavailable on this platform"
        }
        .into())
    }
}

#[cfg(test)]
fn confirm_with(_title: &str, _action: &str, _prompt: &str) -> Result<bool, String> {
    panic!("tests must inject consent instead of displaying a native dialog")
}

#[cfg(test)]
mod place_tests {
    use super::in_the_middle;

    #[test]
    fn a_window_stands_in_the_middle_of_the_screen_in_use() {
        assert_eq!(
            in_the_middle((400, 300), (0, 0, 1920, 1040)),
            (760, 370),
            "the main screen"
        );
        assert_eq!(
            in_the_middle((400, 300), (-2560, -200, 0, 1240)),
            (-1480, 370),
            "one that is left of it"
        );
        assert_eq!(
            in_the_middle((900, 800), (1920, 0, 2720, 600)),
            (1920, 0),
            "one that is smaller than the window shows its beginning"
        );
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
mod tests {
    use super::*;

    #[test]
    fn generic_action_requires_its_exact_explicit_button() {
        let action = "Send feedback";
        let accepts = |result| approved(action, result);
        assert!(
            matches!(buttons(action), rfd::MessageButtons::YesNoCancelCustom(first, middle, last)
            if first == "Cancel" && middle == action && last == "Close")
        );
        for label in [
            "Cancel",
            "Close",
            APPROVE_LABEL,
            "send feedback",
            "Send feedback ",
        ] {
            assert!(!accepts(rfd::MessageDialogResult::Custom(label.into())));
        }
        assert!(accepts(rfd::MessageDialogResult::Custom(action.into())));
    }

    #[test]
    fn only_explicit_middle_button_approves() {
        assert!(
            matches!(buttons(APPROVE_LABEL), rfd::MessageButtons::YesNoCancelCustom(first, middle, last)
            if first == "Cancel" && middle == APPROVE_LABEL && last == "Close")
        );
        for result in [
            rfd::MessageDialogResult::Cancel,
            rfd::MessageDialogResult::Ok,
            rfd::MessageDialogResult::Yes,
            rfd::MessageDialogResult::No,
            rfd::MessageDialogResult::Custom("Cancel".into()),
            rfd::MessageDialogResult::Custom("Close".into()),
        ] {
            assert!(!approved(APPROVE_LABEL, result));
        }
        assert!(approved(
            APPROVE_LABEL,
            rfd::MessageDialogResult::Custom(APPROVE_LABEL.into())
        ));
    }
}
