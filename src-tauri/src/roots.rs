//! The places a drive the server wants is looked for from
//! (`Host::drive_roots`), asked of the system at each search, on a thread
//! that may wait. On Windows: the drive letters there are (mapped network
//! drives among them); the network's shares Windows is connected to or
//! remembers; and every disk share of the hosts of those, and of the hosts
//! that announce SMB on the local network (mDNS, `_smb._tcp.local`, heard for
//! a few seconds), each as `\\host\share`. On a Mac: each folder in
//! `/Volumes`. The engine's finder looks from each one down two levels.

use std::path::PathBuf;

/// How long the hosts that announce SMB are listened for at each search.
#[cfg(windows)]
const LISTEN: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(target_os = "macos")]
pub fn system_roots() -> Vec<PathBuf> {
    folders_in(std::path::Path::new("/Volumes"))
}

#[cfg(windows)]
pub fn system_roots() -> Vec<PathBuf> {
    let mut roots: Vec<String> = windows::drive_letters();
    let mut shares = windows::connections();
    let mut hosts: Vec<String> = shares
        .iter()
        .filter_map(|share| host_of(share))
        .map(str::to_owned)
        .collect();
    hosts.extend(windows::smb_hosts(LISTEN).into_iter().map(|h| h.name));
    for host in unique(hosts) {
        shares.extend(windows::disk_shares(&host));
    }
    roots.extend(shares);
    unique(roots).into_iter().map(PathBuf::from).collect()
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn system_roots() -> Vec<PathBuf> {
    Vec::new()
}

/// The folders in `dir`, by name, but those whose name starts with `.`.
#[cfg(any(target_os = "macos", test))]
fn folders_in(dir: &std::path::Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut folders: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    folders
}

/// The host of `\\host\share`.
#[cfg(any(windows, test))]
fn host_of(share: &str) -> Option<&str> {
    let rest = share.strip_prefix(r"\\")?;
    let host = rest.split('\\').next()?;
    (!host.is_empty()).then_some(host)
}

/// `\\host\name` for a disk share, but an administrative or hidden one,
/// whose name ends with `$` (`C$`, `ADMIN$`).
#[cfg(any(windows, test))]
fn share_path(host: &str, name: &str) -> Option<String> {
    (!name.is_empty() && !name.ends_with('$')).then(|| format!(r"\\{host}\{name}"))
}

/// Each once, in the order first given, told apart without regard to case
/// as Windows tells names and paths apart.
#[cfg(any(windows, test))]
fn unique(items: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(item.to_lowercase()))
        .collect()
}

#[cfg(windows)]
mod windows {
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, HANDLE, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        MAX_PREFERRED_LENGTH, NERR_Success, NetApiBufferFree,
    };
    use windows_sys::Win32::NetworkManagement::WNet::{
        NETRESOURCEW, RESOURCE_CONNECTED, RESOURCE_REMEMBERED, RESOURCETYPE_DISK, WNetCloseEnum,
        WNetEnumResourceW, WNetOpenEnumW,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetLogicalDrives, NetShareEnum, SHARE_INFO_1, STYPE_DISKTREE, STYPE_MASK,
    };

    use super::share_path;

    /// `C:\` and every other letter Windows has a drive at.
    pub(super) fn drive_letters() -> Vec<String> {
        // SAFETY: no argument; answers a mask of the letters in use.
        let mask = unsafe { GetLogicalDrives() };
        (0..26u8)
            .filter(|n| mask & (1 << n) != 0)
            .map(|n| format!(r"{}:\", char::from(b'A' + n)))
            .collect()
    }

    /// The disk shares Windows is connected to, and those it remembers (a
    /// mapped drive not connected now), as `\\host\share`.
    pub(super) fn connections() -> Vec<String> {
        let mut shares = Vec::new();
        for scope in [RESOURCE_CONNECTED, RESOURCE_REMEMBERED] {
            shares.extend(enumerate(scope));
        }
        shares
    }

    fn enumerate(scope: u32) -> Vec<String> {
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: a null resource enumerates the scope's top level; the
        // handle is written on success and closed below.
        let opened =
            unsafe { WNetOpenEnumW(scope, RESOURCETYPE_DISK, 0, std::ptr::null(), &mut handle) };
        if opened != NO_ERROR {
            return Vec::new();
        }
        let mut shares = Vec::new();
        // Aligned for `NETRESOURCEW`, which the system writes at its start
        // and whose strings it writes after the entries.
        let mut buffer: Vec<u64> = vec![0; 2048];
        loop {
            let mut count = u32::MAX;
            let mut size = u32::try_from(buffer.len() * 8).unwrap_or(u32::MAX);
            // SAFETY: the buffer holds `size` bytes; `count` of `u32::MAX`
            // asks for as many entries as fit.
            let answered = unsafe {
                WNetEnumResourceW(handle, &mut count, buffer.as_mut_ptr().cast(), &mut size)
            };
            if answered == ERROR_MORE_DATA {
                // One entry does not fit: `size` is what it needs.
                buffer.resize((size as usize).div_ceil(8).max(buffer.len() * 2), 0);
                continue;
            }
            if answered != NO_ERROR {
                // `ERROR_NO_MORE_ITEMS`, or a failure: what was read stays.
                break;
            }
            // SAFETY: on success the buffer starts with `count` entries.
            let entries = unsafe {
                std::slice::from_raw_parts(buffer.as_ptr().cast::<NETRESOURCEW>(), count as usize)
            };
            for entry in entries {
                // SAFETY: a null or a string the system wrote in the buffer.
                if let Some(remote) = unsafe { wide(entry.lpRemoteName) } {
                    shares.push(remote);
                }
            }
        }
        // SAFETY: the handle `WNetOpenEnumW` gave.
        unsafe { WNetCloseEnum(handle) };
        shares
    }

    /// The disk shares of `host`, but the administrative and hidden ones,
    /// as `\\host\share`; none when the host does not answer or refuses.
    pub(super) fn disk_shares(host: &str) -> Vec<String> {
        let server: Vec<u16> = format!(r"\\{host}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut buffer: *mut u8 = std::ptr::null_mut();
        let (mut read, mut total, mut resume) = (0u32, 0u32, 0u32);
        // SAFETY: level 1 writes `SHARE_INFO_1` entries into a buffer the
        // system allocates, freed below.
        let answered = unsafe {
            NetShareEnum(
                server.as_ptr(),
                1,
                &mut buffer,
                MAX_PREFERRED_LENGTH,
                &mut read,
                &mut total,
                &mut resume,
            )
        };
        let mut shares = Vec::new();
        if (answered == NERR_Success || answered == ERROR_MORE_DATA) && !buffer.is_null() {
            // SAFETY: `read` entries were written at the buffer's start.
            let infos =
                unsafe { std::slice::from_raw_parts(buffer.cast::<SHARE_INFO_1>(), read as usize) };
            for info in infos {
                if info.shi1_type & STYPE_MASK != STYPE_DISKTREE {
                    continue;
                }
                // SAFETY: a string the system wrote in its buffer.
                if let Some(name) = unsafe { wide(info.shi1_netname) }
                    && let Some(path) = share_path(host, &name)
                {
                    shares.push(path);
                }
            }
        }
        if !buffer.is_null() {
            // SAFETY: the buffer `NetShareEnum` allocated.
            unsafe { NetApiBufferFree(buffer.cast()) };
        }
        shares
    }

    /// A host that announces SMB on the local network.
    pub(super) struct SmbHost {
        /// Its name without the last dot (`nas.local`), which Windows
        /// resolves through mDNS itself.
        pub name: String,
    }

    /// The hosts that announce `_smb._tcp.local` within `listen`. None when
    /// the network cannot be listened to.
    pub(super) fn smb_hosts(listen: Duration) -> Vec<SmbHost> {
        let Ok(daemon) = mdns_sd::ServiceDaemon::new() else {
            return Vec::new();
        };
        let mut hosts = Vec::new();
        if let Ok(events) = daemon.browse("_smb._tcp.local.") {
            let until = Instant::now() + listen;
            while let Some(left) = until.checked_duration_since(Instant::now()) {
                match events.recv_timeout(left) {
                    Ok(mdns_sd::ServiceEvent::ServiceResolved(service)) => {
                        let name = service.host.trim_end_matches('.');
                        if !name.is_empty() {
                            hosts.push(SmbHost {
                                name: name.to_owned(),
                            });
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        let _ = daemon.shutdown();
        hosts
    }

    /// The UTF-16 string at `text`, up to its nul; none for a null pointer.
    ///
    /// # Safety
    /// `text` is null or points at a nul-terminated UTF-16 string.
    unsafe fn wide(text: *const u16) -> Option<String> {
        if text.is_null() {
            return None;
        }
        let mut len = 0;
        // SAFETY: the string ends with a nul, as the caller says.
        while unsafe { *text.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: `len` units were just read.
        let units = unsafe { std::slice::from_raw_parts(text, len) };
        Some(String::from_utf16_lossy(units))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folders_of_a_volume_list_are_roots() {
        let volumes = tempfile::tempdir().unwrap();
        for name in ["photos", "Backup Disk", ".timemachine"] {
            std::fs::create_dir(volumes.path().join(name)).unwrap();
        }
        std::fs::write(volumes.path().join("a file"), b"x").unwrap();
        assert_eq!(
            folders_in(volumes.path()),
            [
                volumes.path().join("Backup Disk"),
                volumes.path().join("photos")
            ]
        );
        assert!(folders_in(&volumes.path().join("not there")).is_empty());
    }

    #[test]
    fn a_share_is_named_by_its_host() {
        assert_eq!(host_of(r"\\nas\photos"), Some("nas"));
        assert_eq!(host_of(r"\\nas.local\photos\more"), Some("nas.local"));
        assert_eq!(host_of(r"\\nas"), Some("nas"));
        assert_eq!(host_of(r"\\\photos"), None);
        assert_eq!(host_of(r"D:\photos"), None);
        assert_eq!(share_path("nas", "photos"), Some(r"\\nas\photos".into()));
        assert_eq!(share_path("nas", "C$"), None);
        assert_eq!(share_path("nas", "ADMIN$"), None);
        assert_eq!(share_path("nas", ""), None);
    }

    #[test]
    fn each_root_is_kept_once_whatever_its_case() {
        let given = [
            r"\\NAS\photos",
            r"D:\",
            r"\\nas\Photos",
            r"\\nas\videos",
            r"d:\",
        ];
        assert_eq!(
            unique(given.map(String::from).to_vec()),
            [r"\\NAS\photos", r"D:\", r"\\nas\videos"]
        );
    }
}
