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
pub(crate) fn confirm_with(title: &str, action: &str, prompt: &str) -> Result<bool, String> {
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
pub(crate) fn confirm_with(_title: &str, _action: &str, _prompt: &str) -> Result<bool, String> {
    panic!("tests must inject consent instead of displaying a native dialog")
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
