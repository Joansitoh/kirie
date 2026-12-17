//! "Share" through the Windows share sheet (`DataTransferManager` + `IDataTransferManagerInterop`,
//! the documented path for desktop apps). Falls back to revealing the file in Explorer.

use std::cell::RefCell;
use std::path::Path;

use windows::core::{factory, AgileReference, Interface, HSTRING};
use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
use windows::Foundation::Collections::IIterable;
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::Storage::{IStorageItem, StorageFile};
use windows::Win32::UI::Shell::IDataTransferManagerInterop;
use windows_sys::Win32::Foundation::HWND;

thread_local! {
    /// The handler registered for the last share, removed before the next one so they don't pile up.
    static REGISTRATION: RefCell<Option<(DataTransferManager, i64)>> = const { RefCell::new(None) };
}

fn try_share(owner: HWND, path: &Path) -> windows::core::Result<()> {
    let hwnd = windows::Win32::Foundation::HWND(owner);
    let interop = factory::<DataTransferManager, IDataTransferManagerInterop>()?;
    let manager: DataTransferManager = unsafe { interop.GetForWindow(hwnd)? };
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.to_string_lossy().as_ref()))?.get()?;
    // The share sheet calls back on another thread: hand it an agile reference.
    let file = AgileReference::new(&file)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let title = HSTRING::from(if name.is_empty() { "Kirie" } else { name.as_str() });
    let handler = TypedEventHandler::<DataTransferManager, DataRequestedEventArgs>::new(move |_, args| {
        let args = args.ok()?;
        let file = file.resolve()?;
        let data = args.Request()?.Data()?;
        data.Properties()?.SetTitle(&title)?;
        let item: IStorageItem = file.cast()?;
        let items: IIterable<IStorageItem> = vec![Some(item)].into();
        data.SetStorageItemsReadOnly(&items)?;
        data.SetBitmap(&RandomAccessStreamReference::CreateFromFile(&file)?)?;
        Ok(())
    });
    let token = manager.DataRequested(&handler)?;
    REGISTRATION.with(|r| {
        if let Some((old, t)) = r.borrow_mut().replace((manager, token)) {
            let _ = old.RemoveDataRequested(t);
        }
    });
    unsafe { interop.ShowShareUIForWindow(hwnd) }
}

/// Opens the Windows share sheet for a file (falls back to showing it in Explorer).
pub fn share_file(owner: HWND, path: &Path) {
    if try_share(owner, path).is_err() {
        crate::actions::reveal(owner, path);
    }
}
