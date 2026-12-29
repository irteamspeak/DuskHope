//! Whether the system lets us use the microphone and the camera. If it does not, a microphone is often there all the
//! same, and only silent.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Device {
    Microphone,
    Camera,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Permission {
    Allowed,
    Blocked,
    /// The system asks the user the first time that we use it.
    NotAsked,
}

/// Does not ask the user.
pub fn permission(device: Device) -> Permission {
    system::permission(device)
}

/// Has the system ask the user if it did not yet, and waits for the answer.
pub fn ask_permission(device: Device) -> Permission {
    #[cfg(target_os = "macos")]
    if permission(device) == Permission::NotAsked {
        return system::ask(device);
    }
    permission(device)
}

/// Whether the system has a page where that is allowed.
pub const PERMISSION_PAGES: bool = cfg!(any(windows, target_os = "macos"));

pub fn open_permission_page(device: Device) {
    #[cfg(target_os = "macos")]
    let (program, page) = ("/usr/bin/open", match device {
        Device::Microphone => "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone",
        Device::Camera => "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera",
    });
    #[cfg(windows)]
    let (program, page) = ("explorer.exe", match device {
        Device::Microphone => "ms-settings:privacy-microphone",
        Device::Camera => "ms-settings:privacy-webcam",
    });
    #[cfg(any(windows, target_os = "macos"))]
    match std::process::Command::new(program).arg(page).spawn() {
        Ok(mut child) => _ = std::thread::spawn(move || child.wait()),
        Err(e) => tracing::warn!("cannot open the settings of the system: {e}"),
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = device;
}

#[cfg(target_os = "macos")]
mod system {
    use std::sync::mpsc::sync_channel;

    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaType, AVMediaTypeAudio, AVMediaTypeVideo};

    use super::{Device, Permission};

    fn media(device: Device) -> Option<&'static AVMediaType> {
        // SAFETY: constants of the framework.
        unsafe {
            match device {
                Device::Microphone => AVMediaTypeAudio,
                Device::Camera => AVMediaTypeVideo,
            }
        }
    }

    pub fn permission(device: Device) -> Permission {
        let Some(media) = media(device) else { return Permission::Blocked };
        // SAFETY: a plain call into the framework.
        match unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) } {
            AVAuthorizationStatus::Authorized => Permission::Allowed,
            AVAuthorizationStatus::NotDetermined => Permission::NotAsked,
            _ => Permission::Blocked,
        }
    }

    pub fn ask(device: Device) -> Permission {
        let Some(media) = media(device) else { return Permission::Blocked };
        let (tx, rx) = sync_channel(1);
        let done = RcBlock::new(move |yes: Bool| _ = tx.try_send(yes.as_bool()));
        // SAFETY: the framework keeps the block for as long as it needs it.
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &done) };
        if rx.recv() == Ok(true) { Permission::Allowed } else { Permission::Blocked }
    }
}

#[cfg(windows)]
mod system {
    use windows::{
        core::{w, HSTRING},
        Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ},
    };

    use super::{Device, Permission};

    /// What Windows keeps there: "Allow" or "Deny".
    fn denied(root: HKEY, path: &str) -> bool {
        let mut text = [0u16; 32];
        let mut size = size_of_val(&text) as u32;
        // SAFETY: Windows writes at most `size` bytes.
        let found = unsafe { RegGetValueW(root, &HSTRING::from(path), w!("Value"), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) };
        found.is_ok() && String::from_utf16_lossy(&text).trim_end_matches('\0').eq_ignore_ascii_case("deny")
    }

    /// There are switches for the whole computer, for the user, and for all apps that are not from the store.
    pub fn permission(device: Device) -> Permission {
        let name = match device {
            Device::Microphone => "microphone",
            Device::Camera => "webcam",
        };
        let all = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\{name}");
        let blocked = denied(HKEY_LOCAL_MACHINE, &all) || denied(HKEY_CURRENT_USER, &all) || denied(HKEY_CURRENT_USER, &format!(r"{all}\NonPackaged"));
        if blocked { Permission::Blocked } else { Permission::Allowed }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::{Device, Permission};

    /// Only cameras have an owner here: the files of the system that belong to a group.
    pub fn permission(device: Device) -> Permission {
        #[cfg(target_os = "linux")]
        if device == Device::Camera {
            let cameras = std::fs::read_dir("/dev").into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("video"));
            let opened: Vec<_> = cameras.map(|e| std::fs::OpenOptions::new().read(true).write(true).open(e.path()).map_err(|e| e.kind())).collect();
            let refused = |o: &Result<std::fs::File, std::io::ErrorKind>| matches!(o, Err(std::io::ErrorKind::PermissionDenied));
            if !opened.is_empty() && opened.iter().all(refused) {
                return Permission::Blocked;
            }
        }
        let _ = device;
        Permission::Allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looking_asks_nobody_and_gives_the_same_answer_again() {
        for d in [Device::Microphone, Device::Camera] {
            assert_eq!(permission(d), permission(d));
        }
    }
}
