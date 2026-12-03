//! Reading plain text from the operating system clipboard.
//!
//! <para>Dioxus 0.7's `ClipboardEvent` carries no text, and WebView2 gates
//! `navigator.clipboard.readText()` behind a permission prompt. A spreadsheet
//! paste has to see every tab and newline BEFORE the browser flattens them into
//! a single-line input, so the native clipboard is read here and the grid
//! parses the block itself.</para>

/// The clipboard as plain text, or a sentence the toast can show.
#[cfg(windows)]
pub fn read_text() -> Result<String, String> {
    use std::time::Duration;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };

    // CF_UNICODETEXT. Declared locally so this module does not need the whole
    // Win32_Ole feature just for one integer.
    const CF_UNICODETEXT: u32 = 13;
    const MAX_CHARS: usize = 8 * 1024 * 1024 / 2;

    unsafe fn read_handle(handle: HANDLE, max_chars: usize) -> Result<String, String> {
        use windows::Win32::Foundation::HGLOBAL;
        use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

        // Unsafe operations live in one explicit block even though the fn is
        // already unsafe: Rust 2024 no longer treats the fn body as opt-in.
        unsafe {
            let memory = HGLOBAL(handle.0);
            let size = GlobalSize(memory);
            let pointer = GlobalLock(memory) as *const u16;
            if pointer.is_null() {
                return Err("The clipboard text could not be opened.".into());
            }
            let limit = (size / 2).min(max_chars);
            let mut length = 0usize;
            while length < limit && *pointer.add(length) != 0 {
                length += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(pointer, length));
            // Unlock returning FALSE for an empty string is normal; the content
            // is already copied into `text`, so the result is deliberately ignored.
            let _ = GlobalUnlock(memory);
            Ok(text)
        }
    }

    // Another process can hold the clipboard for a few milliseconds while it
    // copies. Five short attempts cover that without hanging the click.
    let mut opened = false;
    for attempt in 0..5 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            opened = true;
            break;
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    if !opened {
        return Err("Another program is using the clipboard. Try Ctrl+V again.".into());
    }

    let result = unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            Err("The clipboard does not contain text.".to_string())
        } else {
            match GetClipboardData(CF_UNICODETEXT) {
                Ok(handle) => read_handle(handle, MAX_CHARS),
                Err(error) => Err(format!("The clipboard could not be read: {error}")),
            }
        }
    };
    // Close even when the read failed: the clipboard is a global lock.
    let _ = unsafe { CloseClipboard() };
    result
}

/// Put plain text on the clipboard. The grid uses this for Ctrl+C so a copied
/// range round-trips into Excel as tab-separated cells instead of the single
/// flattened line a browser paste event would hand back.
#[cfg(windows)]
pub fn write_text(text: &str) -> Result<(), String> {
    use std::time::Duration;
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

    const CF_UNICODETEXT: u32 = 13;
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = units.len().saturating_mul(2);

    let mut opened = false;
    for attempt in 0..5 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            opened = true;
            break;
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    if !opened {
        return Err("Another program is using the clipboard. Try again.".into());
    }

    let result = (|| -> Result<(), String> {
        unsafe { EmptyClipboard() }
            .map_err(|error| format!("The clipboard could not be cleared: {error}"))?;
        // CF_UNICODETEXT must stay moveable: the system takes ownership on a
        // successful SetClipboardData and frees it when another app pastes.
        let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }
            .map_err(|error| format!("The clipboard could not allocate memory: {error}"))?;
        let pointer = unsafe { GlobalLock(memory) } as *mut u16;
        if pointer.is_null() {
            let _ = unsafe { GlobalFree(Some(memory)) };
            return Err("The clipboard memory could not be locked.".into());
        }
        unsafe { std::ptr::copy_nonoverlapping(units.as_ptr(), pointer, units.len()) };
        let _ = unsafe { GlobalUnlock(memory) };
        match unsafe { SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0))) } {
            Ok(_) => Ok(()),
            Err(error) => {
                let _ = unsafe { GlobalFree(Some(memory)) };
                Err(format!("The clipboard could not be written: {error}"))
            }
        }
    })();

    // Close even when the write failed: the clipboard is a global lock.
    let _ = unsafe { CloseClipboard() };
    result
}

/// The desktop build is Windows-only; this keeps a non-Windows compile honest
/// instead of hiding a second clipboard implementation nobody tests.
#[cfg(not(windows))]
pub fn read_text() -> Result<String, String> {
    Err("Reading the clipboard is only available on Windows.".into())
}

#[cfg(not(windows))]
pub fn write_text(_text: &str) -> Result<(), String> {
    Err("Writing the clipboard is only available on Windows.".into())
}
