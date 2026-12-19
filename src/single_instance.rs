use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null,
    thread,
    time::{Duration, Instant},
};

use windows_sys::{
    Win32::{
        Foundation::{HWND, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
        UI::WindowsAndMessaging::{
            FindWindowW, IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow,
            ShowWindowAsync,
        },
    },
    core::w,
};

pub const WINDOW_CLASS: &str = "AkiShimo.LightCraftLauncher.MainWindow";
const INSTANCE_MUTEX: windows_sys::core::PCWSTR = w!("Local\\AkiShimo.LightCraftLauncher.Instance");
const WINDOW_WAIT: Duration = Duration::from_secs(4);
const POLL_INTERVAL: Duration = Duration::from_millis(40);

pub struct LauncherInstance(OwnedHandle);

impl LauncherInstance {
    pub fn claim(restarting: bool) -> io::Result<Option<Self>> {
        // Holding the mutex for the lifetime of the UI also covers WebView setup.
        let mutex = unsafe { CreateMutexW(null(), 0, INSTANCE_MUTEX) };
        if mutex.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mutex = unsafe { OwnedHandle::from_raw_handle(mutex) };
        if restarting {
            return match unsafe { WaitForSingleObject(mutex.as_raw_handle(), 30_000) } {
                WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Some(Self(mutex))),
                WAIT_TIMEOUT => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "等待旧版本启动器退出超时，请手动结束旧进程后重试",
                )),
                _ => Err(io::Error::last_os_error()),
            };
        }
        let class_name: Vec<u16> = WINDOW_CLASS.encode_utf16().chain([0]).collect();
        let deadline = Instant::now() + WINDOW_WAIT;
        loop {
            match unsafe { WaitForSingleObject(mutex.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 | WAIT_ABANDONED => return Ok(Some(Self(mutex))),
                WAIT_TIMEOUT => {}
                _ => return Err(io::Error::last_os_error()),
            }

            // Dioxus initially hides the window until the WebView is ready.
            let window = unsafe { FindWindowW(class_name.as_ptr(), null()) };
            if !window.is_null() && unsafe { IsWindowVisible(window) != 0 } {
                activate_existing_window(window);
                return Ok(None);
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
}

impl Drop for LauncherInstance {
    fn drop(&mut self) {
        unsafe { ReleaseMutex(self.0.as_raw_handle()) };
    }
}

fn activate_existing_window(window: HWND) {
    unsafe {
        if IsIconic(window) != 0 && ShowWindowAsync(window, SW_RESTORE) != 0 {
            let deadline = Instant::now() + Duration::from_millis(200);
            while IsIconic(window) != 0 && Instant::now() < deadline {
                thread::sleep(POLL_INTERVAL);
            }
        }
        SetForegroundWindow(window);
    }
}
