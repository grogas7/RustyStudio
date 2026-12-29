//! A plain top-level window for a plugin to put its editor into.
//!
//! Made with Win32 directly because winit cannot do it: a program can have only one winit
//! event loop, which is eframe's on the UI thread, while plugins and therefore their windows
//! have to stay on the control thread. That thread handles the messages.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::rc::Rc;
use std::sync::Once;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_STYLE,
    GWLP_USERDATA, GetWindowLongPtrW, IDC_ARROW, IsIconic, LoadCursorW, RegisterClassW, SW_RESTORE,
    SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WINDOW_STYLE, WM_CLOSE,
    WM_NCCREATE, WM_NCDESTROY, WM_SIZE, WNDCLASSW, WS_CAPTION, WS_CLIPCHILDREN, WS_MAXIMIZEBOX,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_THICKFRAME,
};

use super::PluginError;

const FIXED_STYLE: WINDOW_STYLE =
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
const RESIZABLE_STYLE: WINDOW_STYLE = FIXED_STYLE | WS_THICKFRAME | WS_MAXIMIZEBOX;

/// For plugins that do not tell their size in advance.
const INITIAL_SIZE: (u32, u32) = (800, 600);

const STANDARD_DPI: f64 = 96.0;

/// Destroyed when dropped, so what the plugin has put inside must be gone by then.
///
/// Not `Send`: Windows ties a window to the thread that created it.
pub(super) struct EditorWindow {
    handle: HWND,
    state: Rc<State>,
}

/// What the window's messages have to say. [`EditorWindow`] and the window itself share it.
#[derive(Default)]
struct State {
    close_requested: Cell<bool>,
    /// The size of the area inside the frame.
    client_size: Cell<(u32, u32)>,
    /// The size that the plugin knows about.
    known_size: Cell<(u32, u32)>,
}

impl EditorWindow {
    /// Creates a window, which stays hidden until [`show`](Self::show).
    pub fn new(plugin_name: &str) -> Result<Self, PluginError> {
        let class_name = wide("TrackRust plugin editor");
        let title = wide(&format!("{plugin_name} - TrackRust"));
        // SAFETY: Asks for the handle of the running program, which is always loaded.
        let module = unsafe { GetModuleHandleW(ptr::null()) };

        static REGISTER: Once = Once::new();
        REGISTER.call_once(|| {
            // SAFETY: The strings are null-terminated and outlive the call, which copies
            // them. The other handles are shared ones that belong to Windows.
            unsafe {
                RegisterClassW(&WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(handle_message),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: module,
                    hIcon: ptr::null_mut(),
                    hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                    hbrBackground: GetStockObject(BLACK_BRUSH),
                    lpszMenuName: ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                });
            }
        });

        let state = Rc::new(State::default());
        // SAFETY: The strings are null-terminated and outlive the call. The window owns the
        // reference to `state` that it is given and drops it with its last message.
        let handle = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                FIXED_STYLE,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                ptr::null_mut(),
                ptr::null_mut(),
                module,
                Rc::into_raw(Rc::clone(&state)).cast(),
            )
        };
        if handle.is_null() {
            return Err(PluginError::EditorFailed(
                std::io::Error::last_os_error().to_string(),
            ));
        }
        let window = Self { handle, state };
        window.set_client_size(INITIAL_SIZE.0, INITIAL_SIZE.1);
        Ok(window)
    }

    /// The `HWND`.
    pub fn handle(&self) -> *mut c_void {
        self.handle
    }

    /// How much larger than at 96 DPI everything should be.
    pub fn scale(&self) -> f64 {
        f64::from(self.dpi()) / STANDARD_DPI
    }

    fn dpi(&self) -> u32 {
        // SAFETY: The window exists as long as `self`, here and below.
        unsafe { GetDpiForWindow(self.handle) }
    }

    pub fn show(&self) {
        unsafe { ShowWindow(self.handle, SW_SHOWNORMAL) };
        self.focus();
    }

    /// Brings the window to the front.
    pub fn focus(&self) {
        unsafe {
            if IsIconic(self.handle) != 0 {
                ShowWindow(self.handle, SW_RESTORE);
            }
            SetForegroundWindow(self.handle);
        }
    }

    /// Whether the user can resize the window.
    pub fn set_resizable(&self, resizable: bool) {
        let (width, height) = self.state.client_size.get();
        let style = if resizable {
            RESIZABLE_STYLE
        } else {
            FIXED_STYLE
        };
        unsafe {
            // Keeps flags that Windows has added, such as the one for visible windows.
            let other = GetWindowLongPtrW(self.handle, GWL_STYLE) & !(RESIZABLE_STYLE as isize);
            SetWindowLongPtrW(self.handle, GWL_STYLE, other | style as isize);
            SetWindowPos(
                self.handle,
                ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        // The frame may have become wider.
        self.set_client_size(width, height);
    }

    /// Fits the window around contents of this size.
    pub fn set_client_size(&self, width: u32, height: u32) {
        self.state.known_size.set((width, height));
        if self.state.client_size.get() == (width, height) {
            return;
        }
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: i32::try_from(width).unwrap_or(i32::MAX),
            bottom: i32::try_from(height).unwrap_or(i32::MAX),
        };
        // SAFETY: `frame` is valid for reads and writes.
        unsafe {
            let style = GetWindowLongPtrW(self.handle, GWL_STYLE) as WINDOW_STYLE;
            AdjustWindowRectExForDpi(&mut frame, style, 0, 0, self.dpi());
            SetWindowPos(
                self.handle,
                ptr::null_mut(),
                0,
                0,
                frame.right.saturating_sub(frame.left),
                frame.bottom.saturating_sub(frame.top),
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// Whether the user has clicked the close button. The window stays until it is dropped,
    /// so that the plugin can clean up first.
    pub fn close_requested(&self) -> bool {
        self.state.close_requested.get()
    }

    /// The size of the contents, if the user has changed it since the last call or since
    /// [`set_client_size`](Self::set_client_size).
    pub fn take_resize(&self) -> Option<(u32, u32)> {
        let size = self.state.client_size.get();
        (self.state.known_size.replace(size) != size).then_some(size)
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        // SAFETY: This is the thread that created the window, because `Self` is not `Send`.
        unsafe { DestroyWindow(self.handle) };
    }
}

/// Handles a message for a window. Called by Windows on the thread that owns it.
unsafe extern "system" fn handle_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    const SIZE_MINIMIZED: WPARAM = 1;

    // SAFETY: `CreateWindowExW` passes on the pointer that `EditorWindow::new` gave it. The
    // reference it stands for is dropped with the last message, `WM_NCDESTROY`, so it is
    // valid in between.
    unsafe {
        if message == WM_NCCREATE {
            let create = lparam as *const CREATESTRUCTW;
            SetWindowLongPtrW(window, GWLP_USERDATA, (*create).lpCreateParams as isize);
        }
        let state = GetWindowLongPtrW(window, GWLP_USERDATA) as *const State;
        if let Some(state) = state.as_ref() {
            match message {
                WM_CLOSE => {
                    state.close_requested.set(true);
                    return 0;
                }
                WM_SIZE if wparam != SIZE_MINIMIZED => {
                    let word = |bits: LPARAM| (bits & 0xffff) as u32;
                    state.client_size.set((word(lparam), word(lparam >> 16)));
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                    drop(Rc::from_raw(state));
                }
                _ => {}
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

/// UTF-16 with a null at the end.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, IsWindow, SendMessageW};

    fn client_size(window: &EditorWindow) -> (i32, i32) {
        let mut rect = RECT::default();
        unsafe { GetClientRect(window.handle, &mut rect) };
        (rect.right, rect.bottom)
    }

    #[test]
    fn fits_around_its_contents() {
        let window = EditorWindow::new("Test").unwrap();
        window.set_client_size(440, 412);
        assert_eq!(client_size(&window), (440, 412));
        window.set_resizable(true);
        assert_eq!(client_size(&window), (440, 412));
        // Only the user's changes count.
        assert_eq!(window.take_resize(), None);
        window.state.client_size.set((500, 412));
        assert_eq!(window.take_resize(), Some((500, 412)));
        assert_eq!(window.take_resize(), None);
    }

    #[test]
    fn closing_only_asks() {
        let window = EditorWindow::new("Test").unwrap();
        let handle = window.handle;
        assert!(!window.close_requested());
        unsafe { SendMessageW(handle, WM_CLOSE, 0, 0) };
        assert!(window.close_requested());
        assert_ne!(unsafe { IsWindow(handle) }, 0);

        let state = Rc::downgrade(&window.state);
        drop(window);
        assert_eq!(unsafe { IsWindow(handle) }, 0);
        assert!(state.upgrade().is_none());
    }
}
