use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use eframe::egui;

const MAX_CACHED_ICONS: usize = 512;
const MAX_CACHED_ICON_ERRORS: usize = 256;
const MAX_PENDING_ICONS: usize = 96;

type IconResult = (PathBuf, Result<egui::ColorImage, String>);

pub struct FileIconCache {
    textures: HashMap<PathBuf, egui::TextureHandle>,
    texture_order: VecDeque<PathBuf>,
    failures: HashMap<PathBuf, String>,
    failure_order: VecDeque<PathBuf>,
    pending: HashSet<PathBuf>,
    jobs: Sender<PathBuf>,
    results: Receiver<IconResult>,
}

impl FileIconCache {
    pub fn new() -> Self {
        let (jobs_sender, jobs_receiver) = mpsc::channel::<PathBuf>();
        let (results_sender, results_receiver) = mpsc::channel::<IconResult>();

        #[cfg(windows)]
        std::thread::spawn(move || {
            let apartment = ShellApartment::initialize();
            while let Ok(path) = jobs_receiver.recv() {
                let result = apartment
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|_| load_windows_icon(&path));
                let _ = results_sender.send((path, result));
            }
        });

        #[cfg(not(windows))]
        drop((jobs_receiver, results_sender));

        Self {
            textures: HashMap::new(),
            texture_order: VecDeque::new(),
            failures: HashMap::new(),
            failure_order: VecDeque::new(),
            pending: HashSet::new(),
            jobs: jobs_sender,
            results: results_receiver,
        }
    }

    pub fn request(&mut self, path: &Path) -> Result<Option<egui::TextureId>, String> {
        #[cfg(not(windows))]
        {
            let _ = path;
            return Ok(None);
        }

        #[cfg(windows)]
        self.request_windows(path)
    }

    #[cfg(windows)]
    fn request_windows(&mut self, path: &Path) -> Result<Option<egui::TextureId>, String> {
        if let Some(texture) = self.textures.get(path) {
            return Ok(Some(texture.id()));
        }
        if let Some(error) = self.failures.get(path) {
            return Err(error.clone());
        }
        if self.pending.contains(path) || self.pending.len() >= MAX_PENDING_ICONS {
            return Ok(None);
        }

        let path = path.to_path_buf();
        self.pending.insert(path.clone());
        if let Err(error) = self.jobs.send(path.clone()) {
            self.pending.remove(&path);
            let error = format!("Could not request system icon: {error}");
            self.cache_failure(path, error.clone());
            return Err(error);
        }

        Ok(None)
    }

    fn cache_failure(&mut self, path: PathBuf, error: String) {
        if !self.failures.contains_key(&path) {
            self.failure_order.push_back(path.clone());
        }
        self.failures.insert(path, error);
        while self.failure_order.len() > MAX_CACHED_ICON_ERRORS {
            if let Some(evicted) = self.failure_order.pop_front() {
                self.failures.remove(&evicted);
            }
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let mut updated = false;
        loop {
            match self.results.try_recv() {
                Ok((path, result)) => {
                    self.pending.remove(&path);
                    match result {
                        Ok(image) => {
                            while self.textures.len() >= MAX_CACHED_ICONS {
                                if let Some(evicted) = self.texture_order.pop_front() {
                                    self.textures.remove(&evicted);
                                } else {
                                    break;
                                }
                            }
                            let texture = ctx.load_texture(
                                format!("system-file-icon:{}", path.display()),
                                image,
                                egui::TextureOptions::LINEAR,
                            );
                            self.texture_order.push_back(path.clone());
                            self.textures.insert(path, texture);
                        }
                        Err(error) => {
                            self.cache_failure(path, error);
                        }
                    }
                    updated = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) if !self.pending.is_empty() => {
                    let pending = std::mem::take(&mut self.pending);
                    for path in pending {
                        self.cache_failure(
                            path,
                            "The system icon worker stopped unexpectedly".to_string(),
                        );
                    }
                    updated = true;
                    break;
                }
                Err(TryRecvError::Disconnected) => break,
            }
        }

        if updated {
            ctx.request_repaint();
        }
        !self.pending.is_empty()
    }
}

#[cfg(windows)]
struct ShellApartment;

#[cfg(windows)]
impl ShellApartment {
    fn initialize() -> Result<Self, String> {
        use std::ptr::null;
        use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

        let result = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        if result < 0 {
            Err(format!(
                "Could not initialize Windows Shell COM apartment (HRESULT 0x{:08X})",
                result as u32
            ))
        } else {
            Ok(Self)
        }
    }
}

#[cfg(windows)]
impl Drop for ShellApartment {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Com::CoUninitialize();
        }
    }
}

#[cfg(windows)]
fn load_windows_icon(path: &Path) -> Result<egui::ColorImage, String> {
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        SHFILEINFOW, SHGFI_ADDOVERLAYS, SHGFI_ICON, SHGetFileInfoW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;

    let mut wide_path: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide_path.push(0);
    let mut file_info = SHFILEINFOW::default();
    let result = unsafe {
        SHGetFileInfoW(
            wide_path.as_ptr(),
            0,
            &mut file_info,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_ADDOVERLAYS,
        )
    };
    if result == 0 || file_info.hIcon.is_null() {
        return Err(format!(
            "Windows Shell could not resolve {}",
            path.display()
        ));
    }

    let image = unsafe { render_native_icon(file_info.hIcon) };
    unsafe {
        DestroyIcon(file_info.hIcon);
    }
    image
}

#[cfg(windows)]
unsafe fn render_native_icon(
    icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
) -> Result<egui::ColorImage, String> {
    use std::ffi::c_void;
    use std::slice;
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, HGDIOBJ, SelectObject,
    };
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx};

    const ICON_SIZE: i32 = 32;

    let screen_dc = unsafe { GetDC(std::ptr::null_mut()) };
    if screen_dc.is_null() {
        return Err("Could not create a screen device context".to_string());
    }
    let memory_dc = unsafe { CreateCompatibleDC(screen_dc) };
    if memory_dc.is_null() {
        unsafe {
            ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
        return Err("Could not create an icon device context".to_string());
    }

    let mut bitmap_pixels: *mut c_void = std::ptr::null_mut();
    let bitmap_info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: ICON_SIZE,
            biHeight: -ICON_SIZE,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let bitmap = unsafe {
        CreateDIBSection(
            screen_dc,
            &bitmap_info,
            DIB_RGB_COLORS,
            &mut bitmap_pixels,
            std::ptr::null_mut(),
            0,
        )
    };
    if bitmap.is_null() {
        unsafe {
            DeleteDC(memory_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
        return Err("Could not allocate an icon bitmap".to_string());
    }

    let previous_bitmap = unsafe { SelectObject(memory_dc, bitmap as HGDIOBJ) };
    if previous_bitmap.is_null() || previous_bitmap as isize == -1 {
        unsafe {
            DeleteObject(bitmap as HGDIOBJ);
            DeleteDC(memory_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
        return Err("Could not select the icon bitmap".to_string());
    }

    let result = if unsafe {
        DrawIconEx(
            memory_dc,
            0,
            0,
            icon,
            ICON_SIZE,
            ICON_SIZE,
            0,
            std::ptr::null_mut(),
            DI_NORMAL,
        )
    } == 0
    {
        Err("Could not render the Windows Shell icon".to_string())
    } else if bitmap_pixels.is_null() {
        Err("Windows Shell returned an empty icon".to_string())
    } else {
        let bytes = unsafe {
            slice::from_raw_parts(
                bitmap_pixels.cast::<u8>(),
                (ICON_SIZE * ICON_SIZE * 4) as usize,
            )
        };
        let pixels = bytes
            .chunks_exact(4)
            .map(|pixel| {
                egui::Color32::from_rgba_premultiplied(pixel[2], pixel[1], pixel[0], pixel[3])
            })
            .collect();
        Ok(egui::ColorImage::new(
            [ICON_SIZE as usize, ICON_SIZE as usize],
            pixels,
        ))
    };

    unsafe {
        SelectObject(memory_dc, previous_bitmap);
        DeleteObject(bitmap as HGDIOBJ);
        DeleteDC(memory_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
    }
    result
}
