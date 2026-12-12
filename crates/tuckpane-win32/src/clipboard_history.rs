//! One-shot, read-only Windows clipboard history access for an explicit user action.
use windows::ApplicationModel::DataTransfer::{
    Clipboard, ClipboardHistoryItemsResultStatus as Status, StandardDataFormats,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryError {
    Disabled,
    Unavailable,
}

impl From<windows_core::Error> for HistoryError {
    fn from(_: windows_core::Error) -> Self {
        Self::Unavailable
    }
}

/// Call on a worker thread only. Do not subscribe to clipboard changes or
/// record the contents in application logs, state or the station's manual list.
pub fn read_text_history() -> Result<Vec<String>, HistoryError> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: this guard is created only after successful RoInitialize
            // and is dropped on the same thread after all WinRT objects.
            unsafe { RoUninitialize() };
        }
    }
    // SAFETY: the matching uninitialize is scoped to this synchronous function.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
    let _apartment = Apartment;
    let history = Clipboard::GetHistoryItemsAsync()?.join()?;
    match history.Status()? {
        Status::Success => (),
        Status::ClipboardHistoryDisabled => return Err(HistoryError::Disabled),
        _ => return Err(HistoryError::Unavailable),
    }
    let format = StandardDataFormats::Text()?;
    let mut records = Vec::new();
    for item in history.Items()? {
        if let Ok(data) = item.Content()
            && data.Contains(&format).unwrap_or(false)
            && let Ok(value) = data.GetTextAsync().and_then(|a| a.join())
            && !value.is_empty()
        {
            records.push(value.to_string_lossy());
        }
    }
    Ok(records)
}
