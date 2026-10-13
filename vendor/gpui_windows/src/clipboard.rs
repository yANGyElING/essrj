use std::sync::LazyLock;

use anyhow::Result;
use collections::FxHashMap;
use itertools::Itertools;
use windows::Win32::{
    Foundation::{GlobalFree, HANDLE, HGLOBAL},
    System::{
        DataExchange::{
            CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats,
            GetClipboardData, GetClipboardFormatNameW, GetClipboardSequenceNumber, OpenClipboard,
            RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT},
    },
    UI::Shell::{DragQueryFileW, HDROP},
};
use windows::core::{Owned, PCWSTR};

use gpui::{
    ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths, Image, ImageFormat, hash,
};

const DRAGDROP_GET_FILES_COUNT: u32 = 0xFFFFFFFF;

static CLIPBOARD_HASH_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("GPUI internal text hash")));
static CLIPBOARD_METADATA_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("GPUI internal metadata")));
static CLIPBOARD_SVG_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("image/svg+xml")));
static CLIPBOARD_GIF_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("GIF")));
static CLIPBOARD_PNG_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("PNG")));
static CLIPBOARD_JPG_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("JFIF")));

static IMAGE_FORMATS_MAP: LazyLock<FxHashMap<u32, ImageFormat>> = LazyLock::new(|| {
    let mut map = FxHashMap::default();
    map.insert(*CLIPBOARD_PNG_FORMAT, ImageFormat::Png);
    map.insert(*CLIPBOARD_GIF_FORMAT, ImageFormat::Gif);
    map.insert(*CLIPBOARD_JPG_FORMAT, ImageFormat::Jpeg);
    map.insert(*CLIPBOARD_SVG_FORMAT, ImageFormat::Svg);
    map
});

fn register_clipboard_format(format: PCWSTR) -> u32 {
    let ret = unsafe { RegisterClipboardFormatW(format) };
    if ret == 0 {
        panic!(
            "Error when registering clipboard format: {}",
            std::io::Error::last_os_error()
        );
    }
    log::debug!(
        "Registered clipboard format {} as {}",
        unsafe { format.display() },
        ret
    );
    ret
}

fn get_clipboard_data(format: u32) -> Option<LockedGlobal> {
    let global = HGLOBAL(unsafe { GetClipboardData(format).ok() }?.0);
    LockedGlobal::lock(global)
}

struct PreparedBlock {
    // An unlocked, movable global allocation. Its integer token is transferred
    // between threads; only the owning block may lock/free/transfer it.
    handle: usize,
    format: u32,
    bytes: usize,
}
impl Drop for PreparedBlock {
    fn drop(&mut self) {
        if self.handle != 0 {
            let _ = unsafe { GlobalFree(Some(HGLOBAL(self.handle as *mut _))) };
        }
    }
}
impl PreparedBlock {
    fn string(text: &str, format: u32) -> Result<Self> {
        let words = text
            .encode_utf16()
            .count()
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("clipboard length overflow"))?;
        let bytes = words
            .checked_mul(2)
            .ok_or_else(|| anyhow::anyhow!("clipboard allocation overflow"))?;
        let allocation = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes)? };
        let block = Self {
            handle: allocation.0 as usize,
            format,
            bytes: unsafe { GlobalSize(allocation) },
        };
        let address = unsafe { GlobalLock(allocation) } as *mut u16;
        anyhow::ensure!(!address.is_null(), "GlobalLock returned null");
        // Encode directly into the native allocation, without another full
        // UTF-16 Vec or a UI-thread copy of the payload.
        for (index, word) in text.encode_utf16().chain(Some(0)).enumerate() {
            unsafe {
                address.add(index).write(word);
            }
        }
        unsafe { GlobalUnlock(allocation) }.ok();
        Ok(block)
    }
}
struct PreparedText {
    blocks: Vec<PreparedBlock>,
}
impl gpui::PreparedClipboardWrite for PreparedText {
    fn allocation_bytes(&self) -> usize {
        self.blocks.iter().map(|block| block.bytes).sum()
    }
    fn commit(&mut self, expected_marker: u64) -> Result<gpui::ClipboardCommit> {
        let _guard = match unsafe { OpenClipboard(None) } {
            Ok(()) => ClipboardGuard,
            Err(_) => return Ok(gpui::ClipboardCommit::Busy),
        };
        if u64::from(unsafe { GetClipboardSequenceNumber() }) != expected_marker {
            return Ok(gpui::ClipboardCommit::Superseded);
        }
        unsafe { EmptyClipboard()? };
        for block in &mut self.blocks {
            unsafe { SetClipboardData(block.format, Some(HANDLE(block.handle as *mut _)))? };
            block.handle = 0; // OS owns the successfully transferred allocation.
        }
        Ok(gpui::ClipboardCommit::Written)
    }
}

pub(crate) fn prepare_clipboard_text(
    item: ClipboardItem,
) -> Result<Box<dyn gpui::PreparedClipboardWrite>> {
    let mut blocks = Vec::new();
    for entry in item.entries() {
        let ClipboardEntry::String(string) = entry else {
            anyhow::bail!("text preparation cannot replace non-text clipboard entries");
        };
        anyhow::ensure!(
            string.metadata.is_none(),
            "metadata must use the original clipboard path"
        );
        blocks.push(PreparedBlock::string(
            &string.text,
            CF_UNICODETEXT.0 as u32,
        )?);
    }
    anyhow::ensure!(!blocks.is_empty(), "empty clipboard request");
    Ok(Box::new(PreparedText { blocks }))
}

pub(crate) fn write_to_clipboard(item: ClipboardItem) {
    let Some(_clip) = ClipboardGuard::open() else {
        return;
    };

    let result: Result<()> = (|| {
        unsafe { EmptyClipboard()? };
        for entry in item.entries() {
            match entry {
                ClipboardEntry::String(string) => write_string(string)?,
                ClipboardEntry::Image(image) => write_image(image)?,
                ClipboardEntry::ExternalPaths(_) => {}
            }
        }
        Ok(())
    })();

    if let Err(e) = result {
        log::error!("Failed to write to clipboard: {e}");
    }
}

pub(crate) fn read_from_clipboard() -> Option<ClipboardItem> {
    let _clip = ClipboardGuard::open()?;

    let mut entries = Vec::new();
    let mut have_text = false;
    let mut have_image = false;
    let mut have_files = false;

    let count = unsafe { CountClipboardFormats() };
    let mut format = 0;
    for _ in 0..count {
        format = unsafe { EnumClipboardFormats(format) };

        if !have_text && format == CF_UNICODETEXT.0 as u32 {
            if let Some(entry) = read_string() {
                entries.push(entry);
                have_text = true;
            }
        } else if !have_image && is_image_format(format) {
            if let Some(entry) = read_image(format) {
                entries.push(entry);
                have_image = true;
            }
        } else if !have_files && format == CF_HDROP.0 as u32 {
            if let Some(entry) = read_files() {
                entries.push(entry);
                have_files = true;
            }
        }
    }

    if entries.is_empty() {
        log_unsupported_clipboard_formats();
        return None;
    }
    Some(ClipboardItem { entries })
}

pub(crate) fn with_file_names<F>(hdrop: HDROP, mut f: F)
where
    F: FnMut(String),
{
    let file_count = unsafe { DragQueryFileW(hdrop, DRAGDROP_GET_FILES_COUNT, None) };
    for file_index in 0..file_count {
        let filename_length = unsafe { DragQueryFileW(hdrop, file_index, None) } as usize;
        let mut buffer = vec![0u16; filename_length + 1];
        let ret = unsafe { DragQueryFileW(hdrop, file_index, Some(buffer.as_mut_slice())) };
        if ret == 0 {
            log::error!("unable to read file name of dragged file");
            continue;
        }
        match String::from_utf16(&buffer[0..filename_length]) {
            Ok(file_name) => f(file_name),
            Err(e) => log::error!("dragged file name is not UTF-16: {}", e),
        }
    }
}

fn set_clipboard_bytes<T>(data: &[T], format: u32) -> Result<()> {
    unsafe {
        let global = Owned::new(GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(data))?);
        let ptr = GlobalLock(*global);
        anyhow::ensure!(!ptr.is_null(), "GlobalLock returned null");
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as _, data.len());
        GlobalUnlock(*global).ok();
        SetClipboardData(format, Some(HANDLE(global.0)))?;
        // SetClipboardData succeeded — the system now owns the memory.
        std::mem::forget(global);
    }
    Ok(())
}

fn get_clipboard_string(format: u32) -> Option<String> {
    let locked = get_clipboard_data(format)?;
    let bytes = locked.as_bytes();
    let words_len = bytes.len() / std::mem::size_of::<u16>();
    if words_len == 0 {
        return Some(String::new());
    }
    let slice = unsafe { std::slice::from_raw_parts(bytes.as_ptr() as *const u16, words_len) };
    let actual_len = slice.iter().position(|&c| c == 0).unwrap_or(words_len);
    Some(String::from_utf16_lossy(&slice[..actual_len]))
}

fn is_image_format(format: u32) -> bool {
    IMAGE_FORMATS_MAP.contains_key(&format) || format == CF_DIB.0 as u32
}

fn write_string(item: &ClipboardString) -> Result<()> {
    let wide: Vec<u16> = item.text.encode_utf16().chain(Some(0)).collect_vec();
    set_clipboard_bytes(&wide, CF_UNICODETEXT.0 as u32)?;

    if let Some(metadata) = item.metadata.as_ref() {
        let hash_bytes = ClipboardString::text_hash(&item.text).to_ne_bytes();
        set_clipboard_bytes(&hash_bytes, *CLIPBOARD_HASH_FORMAT)?;

        let wide: Vec<u16> = metadata.encode_utf16().chain(Some(0)).collect_vec();
        set_clipboard_bytes(&wide, *CLIPBOARD_METADATA_FORMAT)?;
    }
    Ok(())
}

fn write_image(item: &Image) -> Result<()> {
    let native_format = match item.format {
        ImageFormat::Svg => Some(*CLIPBOARD_SVG_FORMAT),
        ImageFormat::Gif => Some(*CLIPBOARD_GIF_FORMAT),
        ImageFormat::Png => Some(*CLIPBOARD_PNG_FORMAT),
        ImageFormat::Jpeg => Some(*CLIPBOARD_JPG_FORMAT),
        _ => None,
    };
    if let Some(format) = native_format {
        set_clipboard_bytes(item.bytes(), format)?;
    }

    // Also provide a PNG copy for broad compatibility.
    // SVG can't be rasterized by the image crate, so skip it.
    if item.format != ImageFormat::Svg && native_format != Some(*CLIPBOARD_PNG_FORMAT) {
        if let Some(png_bytes) = convert_to_png(item.bytes(), item.format) {
            set_clipboard_bytes(&png_bytes, *CLIPBOARD_PNG_FORMAT)?;
        }
    }
    Ok(())
}

fn convert_to_png(bytes: &[u8], format: ImageFormat) -> Option<Vec<u8>> {
    let img_format = gpui_to_image_format(format)?;
    let image = image::load_from_memory_with_format(bytes, img_format)
        .map_err(|e| log::warn!("Failed to decode image for PNG conversion: {e}"))
        .ok()?;
    let mut buf = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(|e| log::warn!("Failed to encode PNG: {e}"))
        .ok()?;
    Some(buf)
}

fn read_string() -> Option<ClipboardEntry> {
    let text = get_clipboard_string(CF_UNICODETEXT.0 as u32)?;
    let metadata = read_clipboard_metadata(&text);
    Some(ClipboardEntry::String(ClipboardString { text, metadata }))
}

fn read_clipboard_metadata(text: &str) -> Option<String> {
    let locked = get_clipboard_data(*CLIPBOARD_HASH_FORMAT)?;
    let hash_bytes: [u8; 8] = locked.as_bytes().get(..8)?.try_into().ok()?;
    let hash = u64::from_ne_bytes(hash_bytes);
    if hash != ClipboardString::text_hash(text) {
        return None;
    }
    get_clipboard_string(*CLIPBOARD_METADATA_FORMAT)
}

fn read_image(format: u32) -> Option<ClipboardEntry> {
    let locked = get_clipboard_data(format)?;
    let (bytes, image_format) = if format == CF_DIB.0 as u32 {
        (convert_dib_to_bmp(locked.as_bytes())?, ImageFormat::Bmp)
    } else {
        let image_format = *IMAGE_FORMATS_MAP.get(&format)?;
        (locked.as_bytes().to_vec(), image_format)
    };
    let id = hash(&bytes);
    Some(ClipboardEntry::Image(Image {
        format: image_format,
        bytes,
        id,
    }))
}

fn read_files() -> Option<ClipboardEntry> {
    let locked = get_clipboard_data(CF_HDROP.0 as u32)?;
    let hdrop = HDROP(locked.ptr as *mut _);
    let mut filenames = Vec::new();
    with_file_names(hdrop, |name| filenames.push(std::path::PathBuf::from(name)));
    Some(ClipboardEntry::ExternalPaths(ExternalPaths(
        filenames.into(),
    )))
}

/// DIB is BMP without the 14-byte BITMAPFILEHEADER. Prepend one.
fn convert_dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }

    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?);
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);

    let color_table_size = if bit_count <= 8 {
        let colors_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);
        (if colors_used == 0 {
            1u32 << bit_count
        } else {
            colors_used
        }) * 4
    } else if compression == 3 {
        12 // BI_BITFIELDS
    } else {
        0
    };

    let pixel_offset = 14 + header_size + color_table_size;
    let file_size = 14 + dib.len() as u32;

    let mut bmp = Vec::with_capacity(file_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&[0u8; 4]); // reserved
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

fn log_unsupported_clipboard_formats() {
    let count = unsafe { CountClipboardFormats() };
    let mut format = 0;
    for _ in 0..count {
        format = unsafe { EnumClipboardFormats(format) };
        let mut buffer = [0u16; 64];
        unsafe { GetClipboardFormatNameW(format, &mut buffer) };
        let format_name = String::from_utf16_lossy(&buffer);
        log::warn!(
            "Try to paste with unsupported clipboard format: {}, {}.",
            format,
            format_name
        );
    }
}

fn gpui_to_image_format(value: ImageFormat) -> Option<image::ImageFormat> {
    match value {
        ImageFormat::Png => Some(image::ImageFormat::Png),
        ImageFormat::Jpeg => Some(image::ImageFormat::Jpeg),
        ImageFormat::Webp => Some(image::ImageFormat::WebP),
        ImageFormat::Gif => Some(image::ImageFormat::Gif),
        ImageFormat::Bmp => Some(image::ImageFormat::Bmp),
        ImageFormat::Tiff => Some(image::ImageFormat::Tiff),
        other => {
            log::warn!("No image crate equivalent for format: {other:?}");
            None
        }
    }
}

#[cfg(test)]
mod prepared_text_tests {
    use super::*;

    #[test]
    fn prepared_text_counts_native_utf16_and_never_opens_the_clipboard() {
        // Allocation/encoding only: deliberately do not call commit, open,
        // read, or write any system clipboard data.
        let prepared = prepare_clipboard_text(ClipboardItem::new_string("A🙂终".into())).unwrap();
        assert!(prepared.allocation_bytes() >= 10); // Include GlobalAlloc rounding.
        drop(prepared);
    }

    // This test's ordinary invocation only launches a fresh, exactly filtered
    // child. No clipboard API or station switch runs in the parent process.
    #[test]
    #[ignore = "explicit isolated window-station test; requires station creation permission"]
    fn private_station_real_clipboard_retry_and_supersession() {
        const FILTER: &str =
            "clipboard::prepared_text_tests::private_station_real_clipboard_retry_and_supersession";
        const CHILD: &str = "GPUI_PRIVATE_CLIPBOARD_TEST_CHILD";
        if std::env::var_os(CHILD).as_deref() != Some(std::ffi::OsStr::new("1")) {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", FILTER, "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .output()
                .expect("launch isolated clipboard test child");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stdout.contains("PRIVATE_CLIPBOARD_VERIFIED"),
                "isolated clipboard child failed: {}\n{stdout}\n{stderr}",
                output.status
            );
            print!("{stdout}");
            return;
        }
        private_os::exercise();
    }

    mod private_os {
        use super::*;
        use gpui::PreparedClipboardWrite;
        use std::{ffi::c_void, ptr::null_mut, sync::mpsc, time::Duration};
        use windows::Win32::Foundation::HWND;

        type NativeHandle = *mut c_void;
        // Win32 user32 ABI: HWINSTA/HDESK/HWND are pointer-sized opaque handles,
        // BOOL is i32, DWORD/ACCESS_MASK are u32, and LPCWSTR is *const u16.
        // SECURITY_ATTRIBUTES and DEVMODE pointers are always NULL here. Raw
        // declarations avoid adding the WindowsAndMessaging desktop feature.
        #[link(name = "user32")]
        unsafe extern "system" {
            fn CreateWindowStationW(name: *const u16, flags: u32, access: u32, security: *const c_void) -> NativeHandle;
            fn GetProcessWindowStation() -> NativeHandle;
            fn SetProcessWindowStation(station: NativeHandle) -> i32;
            fn CloseWindowStation(station: NativeHandle) -> i32;
            fn CreateDesktopW(name: *const u16, device: *const u16, mode: *const c_void, flags: u32, access: u32, security: *const c_void) -> NativeHandle;
            fn GetThreadDesktop(thread: u32) -> NativeHandle;
            fn SetThreadDesktop(desktop: NativeHandle) -> i32;
            fn CloseDesktop(desktop: NativeHandle) -> i32;
            fn CreateWindowExW(ex_style: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, width: i32, height: i32, parent: NativeHandle, menu: NativeHandle, instance: NativeHandle, param: *const c_void) -> NativeHandle;
            fn DestroyWindow(window: NativeHandle) -> i32;
        }
        fn wide(text: &str) -> Vec<u16> {
            text.encode_utf16().chain(Some(0)).collect()
        }
        fn thread_id() -> u32 {
            unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
        }
        fn check(ok: bool, operation: &str) {
            assert!(ok, "private isolation blocked at {operation}: {}", std::io::Error::last_os_error());
        }

        struct Isolation {
            previous_station: NativeHandle,
            previous_desktop: NativeHandle,
            station: NativeHandle,
            desktop: NativeHandle,
            window: NativeHandle,
        }
        impl Isolation {
            fn create() -> Self {
                let mut owned = Self {
                    previous_station: unsafe { GetProcessWindowStation() },
                    previous_desktop: unsafe { GetThreadDesktop(thread_id()) },
                    station: null_mut(), desktop: null_mut(), window: null_mut(),
                };
                check(!owned.previous_station.is_null() && !owned.previous_desktop.is_null(), "original handles");
                let name = wide(&format!("gpui-private-{}-{}", std::process::id(), uuid::Uuid::new_v4()));
                // WINSTA_ALL_ACCESS, default ACL, no elevation or ACL changes.
                owned.station = unsafe { CreateWindowStationW(name.as_ptr(), 0, 0x37f, null_mut()) };
                check(!owned.station.is_null(), "CreateWindowStationW");
                check(owned.station != owned.previous_station, "distinct station");
                check(unsafe { SetProcessWindowStation(owned.station) } != 0, "SetProcessWindowStation");
                let desktop = wide("private");
                // DESKTOP_ALL_ACCESS. This station is never made interactive.
                owned.desktop = unsafe { CreateDesktopW(desktop.as_ptr(), null_mut(), null_mut(), 0, 0x1ff, null_mut()) };
                check(!owned.desktop.is_null(), "CreateDesktopW");
                check(unsafe { SetThreadDesktop(owned.desktop) } != 0, "SetThreadDesktop");
                owned.verify();
                // Built-in STATIC class, hidden HWND_MESSAGE, owned desktop only.
                let class = wide("STATIC");
                owned.window = unsafe { CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, -3isize as NativeHandle, null_mut(), null_mut(), null_mut()) };
                check(!owned.window.is_null(), "CreateWindowExW");
                eprintln!("private handles: station={:?}, desktop={:?}, HWND={:?}; original station={:?}, desktop={:?}", owned.station, owned.desktop, owned.window, owned.previous_station, owned.previous_desktop);
                owned
            }
            fn verify(&self) {
                assert_eq!(unsafe { GetProcessWindowStation() }, self.station);
                assert_eq!(unsafe { GetThreadDesktop(thread_id()) }, self.desktop);
                assert!(!self.station.is_null() && !self.desktop.is_null());
                assert_ne!(self.station, self.previous_station);
            }
            fn open(&self) -> ClipboardGuard {
                self.verify();
                unsafe { OpenClipboard(Some(HWND(self.window))) }.expect("open owned station clipboard");
                ClipboardGuard
            }
            fn read_exact(&self, expected: &str) -> usize {
                let _open = self.open();
                let global = HGLOBAL(unsafe { GetClipboardData(CF_UNICODETEXT.0 as u32) }.unwrap().0);
                let locked = LockedGlobal::lock(global).expect("lock OS-owned text");
                let expected_words: Vec<u16> = expected.encode_utf16().chain(Some(0)).collect();
                assert!(locked.size >= expected_words.len() * 2);
                let actual = unsafe { std::slice::from_raw_parts(locked.ptr.cast::<u16>(), expected_words.len()) };
                assert_eq!(actual, expected_words, "exact CF_UNICODETEXT including surrogate pairs and NUL");
                global.0 as usize
            }
        }
        impl Drop for Isolation {
            fn drop(&mut self) {
                // Clipboard cleanup is allowed only while both identities still
                // equal the owned handles. Never open the restored clipboard.
                if !self.desktop.is_null()
                    && unsafe { GetProcessWindowStation() } == self.station
                    && unsafe { GetThreadDesktop(thread_id()) } == self.desktop
                {
                    if let Ok(()) = unsafe { OpenClipboard(Some(HWND(self.window))) } {
                        let _open = ClipboardGuard;
                        unsafe { EmptyClipboard() }.expect("release private station clipboard allocations");
                    }
                }
                if !self.window.is_null() {
                    check(unsafe { DestroyWindow(self.window) } != 0, "DestroyWindow own HWND");
                }
                check(unsafe { SetProcessWindowStation(self.previous_station) } != 0, "restore process station");
                check(unsafe { SetThreadDesktop(self.previous_desktop) } != 0, "restore thread desktop");
                if !self.desktop.is_null() {
                    check(unsafe { CloseDesktop(self.desktop) } != 0, "CloseDesktop own handle");
                }
                if !self.station.is_null() {
                    check(unsafe { CloseWindowStation(self.station) } != 0, "CloseWindowStation own handle");
                }
            }
        }

        pub(super) fn exercise() {
            let owned = Isolation::create();
            let text = format!("{}中文🙂𐐷终", "A".repeat(24 * 1024 * 1024));
            owned.verify();
            let mut prepared = prepare_clipboard_text(ClipboardItem::new_string(text.clone())).unwrap();
            let bytes = prepared.allocation_bytes();
            assert!(bytes >= (text.encode_utf16().count() + 1) * 2);
            let marker = u64::from(unsafe { GetClipboardSequenceNumber() });
            let station = owned.station as usize;
            let desktop = owned.desktop as usize;
            let window = owned.window as usize;
            let (ready_tx, ready_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let busy = std::thread::spawn(move || {
                check(unsafe { SetThreadDesktop(desktop as NativeHandle) } != 0, "busy thread desktop");
                assert_eq!(unsafe { GetProcessWindowStation() } as usize, station);
                assert_eq!(unsafe { GetThreadDesktop(thread_id()) } as usize, desktop);
                unsafe { OpenClipboard(Some(HWND(window as NativeHandle))) }.expect("real OS clipboard lock");
                {
                    let _open = ClipboardGuard;
                    ready_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(30)).expect("release clipboard lock");
                }
                // This fresh helper thread exits here; the parent closes its
                // private desktop only after join. No borrowed desktop switch.
            });
            ready_rx.recv_timeout(Duration::from_secs(30)).expect("busy thread acquired clipboard");
            owned.verify();
            let result = prepared.commit(marker);
            // Release/join before assertions so failures cannot leak a live lock.
            release_tx.send(()).unwrap();
            busy.join().unwrap();
            assert!(matches!(result.unwrap(), gpui::ClipboardCommit::Busy));
            assert_eq!(prepared.allocation_bytes(), bytes);
            owned.verify();
            let written = prepared.commit(marker);
            assert!(matches!(written.as_ref(), Ok(gpui::ClipboardCommit::Written)), "production commit after real Busy: {written:?}");
            let transferred = owned.read_exact(&text);
            drop(prepared);
            assert_eq!(owned.read_exact(&text), transferred, "dropping prepared owner must not free OS-owned allocation");
            eprintln!("real Busy -> Written: {bytes} allocation bytes; exact UTF-16 and OS ownership verified");

            let old_marker = u64::from(unsafe { GetClipboardSequenceNumber() });
            let mut old = prepare_clipboard_text(ClipboardItem::new_string("obsolete🙂".into())).unwrap();
            let old_bytes = old.allocation_bytes();
            let replacement = "newer private clipboard 中文🙂";
            let mut new = prepare_clipboard_text(ClipboardItem::new_string(replacement.into())).unwrap();
            owned.verify();
            assert!(matches!(new.commit(old_marker).unwrap(), gpui::ClipboardCommit::Written));
            let replacement_handle = owned.read_exact(replacement);
            assert_ne!(u64::from(unsafe { GetClipboardSequenceNumber() }), old_marker);
            owned.verify();
            assert!(matches!(old.commit(old_marker).unwrap(), gpui::ClipboardCommit::Superseded));
            assert_eq!(old.allocation_bytes(), old_bytes);
            drop(old);
            drop(new);
            assert_eq!(owned.read_exact(replacement), replacement_handle);

            // Inspect the concrete same implementation to prove local ownership
            // tokens are cleared after successful OS transfer.
            let block = PreparedBlock::string("ownership🙂", CF_UNICODETEXT.0 as u32).unwrap();
            let token = block.handle;
            let mut concrete = PreparedText { blocks: vec![block] };
            owned.verify();
            let marker = u64::from(unsafe { GetClipboardSequenceNumber() });
            assert!(matches!(concrete.commit(marker).unwrap(), gpui::ClipboardCommit::Written));
            assert_eq!(concrete.blocks[0].handle, 0);
            assert_eq!(owned.read_exact("ownership🙂"), token);
            drop(concrete);
            owned.read_exact("ownership🙂");
            drop(owned); // Restore/close all owned resources before success marker.
            println!("PRIVATE_CLIPBOARD_VERIFIED: real Busy/Written/Superseded, exact 24MiB ASCII+CJK+surrogates; only private station clipboard touched");
        }
    }

    #[test]
    fn prepared_text_rejects_empty_requests_before_any_clipboard_change() {
        assert!(
            prepare_clipboard_text(ClipboardItem {
                entries: Vec::new()
            })
            .is_err()
        );
    }
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Option<Self> {
        match unsafe { OpenClipboard(None) } {
            Ok(()) => Some(Self),
            Err(e) => {
                log::error!("Failed to open clipboard: {e}");
                None
            }
        }
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        if let Err(e) = unsafe { CloseClipboard() } {
            log::error!("Failed to close clipboard: {e}");
        }
    }
}

struct LockedGlobal {
    global: HGLOBAL,
    ptr: *const u8,
    size: usize,
}

impl LockedGlobal {
    fn lock(global: HGLOBAL) -> Option<Self> {
        let size = unsafe { GlobalSize(global) };
        let ptr = unsafe { GlobalLock(global) };
        if ptr.is_null() {
            return None;
        }
        Some(Self {
            global,
            ptr: ptr as *const u8,
            size,
        })
    }

    fn as_bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.size) }
    }
}

impl Drop for LockedGlobal {
    fn drop(&mut self) {
        unsafe { GlobalUnlock(self.global).ok() };
    }
}
