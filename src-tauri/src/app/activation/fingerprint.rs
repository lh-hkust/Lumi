//! The device fingerprint (T 4.6 / FR-SH-09): a stable identifier for
//! the machine, hashed.
//!
//! Two halves, kept apart on purpose:
//!
//! * [`fingerprint_of`] is **pure** — the hash of an identifier string.
//!   It is what the table tests and the "same device, same value"
//!   stability checks exercise, and what the issuer runs over the device
//!   code the user sends in (the issuer never learns the raw identifier).
//! * [`machine_id`] is the **platform read** — where the identifier comes
//!   from. It is the only platform-specific code in the activation module.
//!
//! ## Why a hash
//!
//! The fingerprint travels: the user sends the device code to the issuer
//! and it is embedded in every activation code. Hashing means neither
//! carries the machine's raw identifier — only a one-way digest of it.
//!
//! ## The identifier source per platform (ACT-06)
//!
//! The same hash runs on every platform; only the read differs.
//!
//! | Platform | Source | Verified |
//! |----------|--------|----------|
//! | Windows | the operating system's `MachineGuid` (`HKLM\SOFTWARE\Microsoft\Cryptography`), through `RegGetValueW` | on a real machine |
//! | macOS | IOKit's `IOPlatformUUID` (the `IOPlatformExpertDevice` service) | **not yet verified on a real machine** |
//! | Linux | `/etc/machine-id`, else `/var/lib/dbus/machine-id` | **not yet verified on a real machine** |
//!
//! Each is assigned when the operating system is installed and survives
//! app reinstalls, user changes, and hardware swaps; it changes when the
//! operating system is reinstalled — the "换机" case the spec's H1
//! scenario names. Privacy: each is a machine-wide random value, and only
//! its salted digest ever leaves the device.
//!
//! The macOS and Linux reads are implemented with the standard library
//! and plain system-interface declarations (no crate, no subprocess).
//! **They have not been verified on a real machine** — that verification
//! is a hard release gate for T 4.10 (FR-SH-09-H3). Everything that can
//! be exercised off-device — the hash, the device code's format, the
//! read-failure rule — is table-tested here.
//!
//! Development builds honor `LUMICATCH_DEVICE_ID` as the identifier, the
//! same debug-only lane the fixture seeds use — deterministic devices for
//! tests and screenshot runs. It does not exist in release builds.

use sha2::{Digest, Sha256};

/// A device fingerprint's length in bytes.
pub const FINGERPRINT_LEN: usize = 16;

/// A device fingerprint: the first [`FINGERPRINT_LEN`] bytes of the
/// salted digest of the machine identifier. 128 bits keeps the digest
/// preimage-resistant for a source that is itself a random 128-bit value.
pub type Fingerprint = [u8; FINGERPRINT_LEN];

/// Domain separation for the digest — fixed and public, not a secret.
const FINGERPRINT_DOMAIN: &[u8] = b"lumicatch/device-fingerprint/v1";

/// The debug-only identifier override (`LUMICATCH_DEVICE_ID`).
#[cfg(debug_assertions)]
const DEVICE_ID_ENV: &str = "LUMICATCH_DEVICE_ID";

/// Why a device fingerprint could not be derived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FingerprintError {
    /// This platform has no identifier source yet.
    UnsupportedPlatform,
    /// The identifier exists on this platform but could not be read.
    ReadFailed(String),
}

impl std::fmt::Display for FingerprintError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedPlatform => {
                f.write_str("this platform has no device identifier source")
            }
            Self::ReadFailed(detail) => {
                write!(f, "the device identifier could not be read: {detail}")
            }
        }
    }
}

impl std::error::Error for FingerprintError {}

/// The fingerprint of one machine identifier. Pure and deterministic:
/// the same identifier always yields the same fingerprint, and two
/// identifiers never collide in practice.
///
/// The identifier is trimmed and lower-cased first — registry value
/// casing is an artifact of the tool that wrote it, not of the machine.
pub fn fingerprint_of(machine_id: &str) -> Fingerprint {
    let normalized = machine_id.trim().to_ascii_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(FINGERPRINT_DOMAIN);
    hasher.update([0u8]);
    hasher.update(normalized.as_bytes());
    let digest = hasher.finalize();
    let mut fingerprint = [0u8; FINGERPRINT_LEN];
    fingerprint.copy_from_slice(&digest[..FINGERPRINT_LEN]);
    fingerprint
}

/// The fingerprint as a user reads and sends it: four groups of eight
/// lowercase hex digits. The separators are for the eye only —
/// [`parse_fingerprint_hex`] ignores them.
pub fn fingerprint_hex(fingerprint: &Fingerprint) -> String {
    let digits: String = fingerprint
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        "{}-{}-{}-{}",
        &digits[..8],
        &digits[8..16],
        &digits[16..24],
        &digits[24..]
    )
}

/// Reads a device code back into a fingerprint, ignoring separators and
/// case. `None` when the text is not 32 hex digits.
pub fn parse_fingerprint_hex(text: &str) -> Option<Fingerprint> {
    let digits: String = text
        .chars()
        .filter(|character| *character != '-' && !character.is_whitespace())
        .map(|character| character.to_ascii_lowercase())
        .collect();
    if digits.len() != FINGERPRINT_LEN * 2 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut fingerprint = [0u8; FINGERPRINT_LEN];
    for (index, slot) in fingerprint.iter_mut().enumerate() {
        *slot =
            u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16).expect("checked hex digits");
    }
    Some(fingerprint)
}

/// This machine's identifier: the development override (debug builds),
/// else the platform source.
pub fn machine_id() -> Result<String, FingerprintError> {
    #[cfg(debug_assertions)]
    if let Ok(override_id) = std::env::var(DEVICE_ID_ENV) {
        let trimmed = override_id.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_owned());
        }
    }
    platform_machine_id()
}

/// This machine's fingerprint.
pub fn machine_fingerprint() -> Result<Fingerprint, FingerprintError> {
    machine_id().map(|identifier| fingerprint_of(&identifier))
}

#[cfg(windows)]
fn platform_machine_id() -> Result<String, FingerprintError> {
    windows_identity::machine_guid().map_err(FingerprintError::ReadFailed)
}

#[cfg(target_os = "macos")]
fn platform_machine_id() -> Result<String, FingerprintError> {
    macos_identity::io_platform_uuid().map_err(FingerprintError::ReadFailed)
}

#[cfg(target_os = "linux")]
fn platform_machine_id() -> Result<String, FingerprintError> {
    linux_identity::machine_id().map_err(FingerprintError::ReadFailed)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn platform_machine_id() -> Result<String, FingerprintError> {
    Err(FingerprintError::UnsupportedPlatform)
}

/// The Windows identifier source: `MachineGuid` through `RegGetValueW`.
///
/// Plain FFI, the same zero-dependency shape the scheduler's idle judge
/// uses for `GetLastInputInfo` — no registry crate and no subprocess.
#[cfg(windows)]
mod windows_identity {
    /// A registry key handle, as the Win32 API passes it.
    type Hkey = *mut std::ffi::c_void;

    const HKEY_LOCAL_MACHINE: Hkey = 0x8000_0002usize as Hkey;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_MORE_DATA: i32 = 234;
    /// Accept only `REG_SZ` values.
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    /// Read the 64-bit registry view, so a 32-bit process is not
    /// redirected to `WOW6432Node` and reads a different answer.
    const RRF_SUBKEY_WOW6464KEY: u32 = 0x0001_0000;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: Hkey,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut std::ffi::c_void,
            pcb_data: *mut u32,
        ) -> i32;
    }

    /// A wide (UTF-16, NUL-terminated) copy of an ASCII literal, built at
    /// compile time. `N` must be the literal's length plus one.
    const fn wide<const N: usize>(text: &str) -> [u16; N] {
        let bytes = text.as_bytes();
        assert!(
            bytes.len() + 1 == N,
            "the buffer is the literal plus its NUL"
        );
        let mut wide = [0u16; N];
        let mut index = 0;
        while index < bytes.len() {
            let byte = bytes[index];
            assert!(byte < 0x80, "the registry path literal is ASCII");
            // The ASCII check above makes the widening exact.
            wide[index] = byte as u16;
            index += 1;
        }
        wide
    }

    /// `HKLM\SOFTWARE\Microsoft\Cryptography` — the key holding `MachineGuid`.
    const SUBKEY: [u16; 32] = wide("SOFTWARE\\Microsoft\\Cryptography");
    const VALUE: [u16; 12] = wide("MachineGuid");

    /// `MachineGuid`, trimmed; the status text when the read fails.
    pub fn machine_guid() -> Result<String, String> {
        let value = read_string(&SUBKEY, &VALUE)?;
        if value.is_empty() {
            return Err("MachineGuid is empty".to_owned());
        }
        Ok(value)
    }

    fn read_string(sub_key: &[u16], value: &[u16]) -> Result<String, String> {
        // A GUID is 36 characters; the buffer only needs to cover it and
        // a mis-shaped value grows the buffer once (ERROR_MORE_DATA).
        let mut buffer = vec![0u16; 128];
        loop {
            let mut byte_len =
                u32::try_from(buffer.len() * 2).map_err(|error| error.to_string())?;
            // SAFETY: both strings are NUL-terminated (`wide` appends the
            // NUL), the buffer covers `byte_len` bytes for the call's
            // duration, and `pcb_data` is a valid out-pointer. The type
            // pointer is null because the flags already restrict to REG_SZ.
            let status = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    sub_key.as_ptr(),
                    value.as_ptr(),
                    RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                    std::ptr::null_mut(),
                    buffer.as_mut_ptr().cast(),
                    &mut byte_len,
                )
            };
            if status == ERROR_SUCCESS {
                // RRF_RT_REG_SZ guarantees the NUL when the buffer fits.
                let end = buffer
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(buffer.len());
                return Ok(String::from_utf16_lossy(&buffer[..end]).trim().to_owned());
            }
            if status != ERROR_MORE_DATA {
                return Err(format!("RegGetValueW failed with status {status}"));
            }
            let units = (byte_len as usize).div_ceil(2);
            if units <= buffer.len() {
                return Err("RegGetValueW reported an inconsistent buffer size".to_owned());
            }
            buffer = vec![0u16; units];
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_wide_literals_carry_their_terminator() {
            assert_eq!(super::SUBKEY.len(), 32);
            assert_eq!(super::SUBKEY[31], 0);
            assert_eq!(super::VALUE[11], 0);
            assert_eq!(super::SUBKEY[0], u16::from(b'S'));
        }

        #[test]
        fn machine_guid_reads_a_guid_shaped_value() {
            // The real registry read on the test machine: non-empty and
            // the canonical GUID shape (the source's contract).
            let guid = super::machine_guid().expect("MachineGuid is readable on Windows");
            assert_eq!(guid.len(), 36, "a GUID is 8-4-4-4-12 hex digits: {guid}");
        }
    }
}

/// The Linux rule, pure and host-independent so it is table-tested on
/// every machine: the first file's content is the identifier when that
/// file could be read; an unreadable first file falls back to the second.
/// A trimmed content that is empty or all zeros is a read failure
/// (ACT-06) — the all-zero id is systemd's "uninitialized" marker.
#[cfg(any(target_os = "linux", test))]
pub(super) fn linux_machine_id_from(
    first: Option<&str>,
    second: Option<&str>,
) -> Result<String, String> {
    const SOURCES: [&str; 2] = ["/etc/machine-id", "/var/lib/dbus/machine-id"];
    let (content, source) = match (first, second) {
        (Some(content), _) => (content, SOURCES[0]),
        (None, Some(content)) => (content, SOURCES[1]),
        (None, None) => {
            return Err(format!(
                "neither {} nor {} could be read",
                SOURCES[0], SOURCES[1]
            ))
        }
    };
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(format!("{source} is empty"));
    }
    if trimmed.chars().all(|character| character == '0') {
        return Err(format!("{source} holds the all-zero machine id"));
    }
    Ok(trimmed.to_owned())
}

/// The macOS identifier source: IOKit's `IOPlatformUUID`.
///
/// **Not yet verified on a real machine** (T 4.10's release gate,
/// FR-SH-09-H3). The system interfaces are declared directly — no crate.
#[cfg(target_os = "macos")]
mod macos_identity {
    use std::ffi::{c_char, c_int, c_long, c_void, CStr};

    /// `mach_port_t`.
    type MachPort = u32;
    /// `io_service_t` (a Mach port too).
    type IoObject = u32;
    /// `CFTypeRef` / `CFStringRef` — opaque Core Foundation pointers.
    type CfTypeRef = *const c_void;
    /// `CFIndex` — `signed long` on Apple platforms.
    type CfIndex = c_long;
    /// `kern_return_t`.
    type KernReturn = c_int;

    /// `MACH_PORT_NULL`: the IOKit main port on macOS 12 and later
    /// (`kIOMainPortDefault`).
    const K_IO_MAIN_PORT_DEFAULT: MachPort = 0;
    /// `kCFStringEncodingUTF8`.
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            allocator: CfTypeRef,
            c_str: *const c_char,
            encoding: u32,
        ) -> CfTypeRef;
        /// `CFStringGetLength` — the length in UTF-16 units.
        fn CFStringGetLength(string: CfTypeRef) -> CfIndex;
        /// `CFStringGetCString` — `Boolean` is `unsigned char`.
        fn CFStringGetCString(
            string: CfTypeRef,
            buffer: *mut c_char,
            buffer_size: CfIndex,
            encoding: u32,
        ) -> u8;
        fn CFRelease(cf: CfTypeRef);
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CfTypeRef;
        fn IOServiceGetMatchingService(port: MachPort, matching: CfTypeRef) -> IoObject;
        fn IORegistryEntryCreateCFProperty(
            entry: IoObject,
            key: CfTypeRef,
            allocator: CfTypeRef,
            options: u32,
        ) -> CfTypeRef;
        fn IOObjectRelease(object: IoObject) -> KernReturn;
    }

    /// `IOPlatformUUID`, trimmed; the reason when the read fails.
    pub fn io_platform_uuid() -> Result<String, String> {
        let service_name = c"IOPlatformExpertDevice";
        let key_name = c"IOPlatformUUID";

        // SAFETY: a C string literal is a valid NUL-terminated pointer;
        // the return value is checked below.
        let matching = unsafe { IOServiceMatching(service_name.as_ptr()) };
        if matching.is_null() {
            return Err("IOServiceMatching returned no matching dictionary".to_owned());
        }
        // IOServiceGetMatchingService consumes `matching` (releases it),
        // whether or not a service is found; a zero port means none was.
        // SAFETY: `matching` is the live dictionary the call above made.
        let service = unsafe { IOServiceGetMatchingService(K_IO_MAIN_PORT_DEFAULT, matching) };
        if service == 0 {
            return Err("no IOPlatformExpertDevice service is registered".to_owned());
        }

        // SAFETY: a null allocator and a C string literal are valid; the
        // returned string is released below.
        let key = unsafe {
            CFStringCreateWithCString(
                std::ptr::null(),
                key_name.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            )
        };
        if key.is_null() {
            // SAFETY: `service` is the live object obtained above.
            unsafe { IOObjectRelease(service) };
            return Err("the IOPlatformUUID key string could not be created".to_owned());
        }
        // SAFETY: `service` and `key` are live; a null allocator is the
        // default one; the options argument is reserved and zero.
        let value = unsafe { IORegistryEntryCreateCFProperty(service, key, std::ptr::null(), 0) };
        // SAFETY: each object is released exactly once, after its last use.
        unsafe {
            CFRelease(key);
            IOObjectRelease(service);
        }
        if value.is_null() {
            return Err("IOPlatformExpertDevice carries no IOPlatformUUID".to_owned());
        }

        // SAFETY: `value` is the live property; the buffer covers the
        // UTF-8 form (at most four bytes per UTF-16 unit) plus its NUL.
        let copied = unsafe {
            let length = usize::try_from(CFStringGetLength(value)).unwrap_or(0);
            let capacity = length * 4 + 1;
            let mut buffer = vec![0 as c_char; capacity];
            let copied = CFStringGetCString(
                value,
                buffer.as_mut_ptr(),
                capacity as CfIndex,
                K_CF_STRING_ENCODING_UTF8,
            );
            (copied, buffer)
        };
        // SAFETY: `value` is released once, after the copy above.
        unsafe { CFRelease(value) };
        if copied.0 == 0 {
            return Err("IOPlatformUUID is not representable as UTF-8".to_owned());
        }
        // SAFETY: `CFStringGetCString` wrote a NUL-terminated string.
        let uuid = unsafe { CStr::from_ptr(copied.1.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_owned();
        if uuid.is_empty() {
            return Err("IOPlatformUUID is empty".to_owned());
        }
        Ok(uuid)
    }
}

/// The Linux identifier source: the machine id systemd writes at first
/// boot, with the D-Bus fallback.
///
/// **Not yet verified on a real machine** (T 4.10's release gate,
/// FR-SH-09-H3).
#[cfg(target_os = "linux")]
mod linux_identity {
    use super::linux_machine_id_from;

    /// The machine id's usual location, then the D-Bus fallback.
    const MACHINE_ID_FILES: [&str; 2] = ["/etc/machine-id", "/var/lib/dbus/machine-id"];

    /// The machine id, trimmed; the reason when the read fails. The
    /// files are a few bytes and are read once per launch, here on the
    /// caller's thread (the app wiring reads the identifier at startup).
    pub fn machine_id() -> Result<String, String> {
        let first = std::fs::read_to_string(MACHINE_ID_FILES[0]).ok();
        let second = std::fs::read_to_string(MACHINE_ID_FILES[1]).ok();
        linux_machine_id_from(first.as_deref(), second.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUID: &str = "4c4c4544-0042-3010-8058-b4c04f593532";

    #[test]
    fn the_linux_rule_reads_the_first_file_and_falls_back_only_when_it_is_unreadable() {
        assert_eq!(
            linux_machine_id_from(Some(" b08a1c1de2f64b7f9a3e5d1c0b9a8f7e\n"), None).as_deref(),
            Ok("b08a1c1de2f64b7f9a3e5d1c0b9a8f7e")
        );
        assert_eq!(
            linux_machine_id_from(None, Some("b08a1c1d-e2f6-4b7f-9a3e-5d1c0b9a8f7e\n")).as_deref(),
            Ok("b08a1c1d-e2f6-4b7f-9a3e-5d1c0b9a8f7e")
        );
        // An empty or all-zero first file is a failure, not a reason to
        // fall back: the file exists and says the id is uninitialized.
        for empty in ["", "  \n", "00000000000000000000000000000000\n", "0"] {
            let error = linux_machine_id_from(Some(empty), Some("b08a1c1d")).unwrap_err();
            assert!(!error.is_empty(), "{empty:?}");
        }
        let error = linux_machine_id_from(None, None).unwrap_err();
        assert!(error.contains("/etc/machine-id") && error.contains("/var/lib/dbus/machine-id"));
    }

    #[test]
    fn each_platform_sample_hashes_stably_and_distinctly() {
        // FR-SH-09-A15: the identifiers the three platforms yield are
        // hashed the same way.
        let samples = [
            ("windows", "4c4c4544-0042-3010-8058-b4c04f593532"),
            ("macos", "16F9A6C1-9D4E-5B3A-8C27-1E0D5F9A4B6C"),
            ("linux", "b08a1c1de2f64b7f9a3e5d1c0b9a8f7e"),
        ];
        for (platform, sample) in samples {
            let first = fingerprint_of(sample);
            for _ in 0..4 {
                assert_eq!(fingerprint_of(sample), first, "{platform}");
            }
            assert_eq!(parse_fingerprint_hex(&fingerprint_hex(&first)), Some(first));
        }
        for (index, (_, sample)) in samples.iter().enumerate() {
            for (_, other) in &samples[index + 1..] {
                assert_ne!(fingerprint_of(sample), fingerprint_of(other));
            }
        }
    }

    #[test]
    fn the_same_identifier_always_hashes_to_the_same_fingerprint() {
        let first = fingerprint_of(GUID);
        for _ in 0..8 {
            assert_eq!(fingerprint_of(GUID), first);
        }
    }

    #[test]
    fn the_hash_normalizes_casing_and_surrounding_space() {
        // The registry value's casing is not part of the machine's
        // identity: a code issued for one spelling verifies for the other.
        assert_eq!(
            fingerprint_of(GUID),
            fingerprint_of(&format!("  {}\n", GUID))
        );
        assert_eq!(
            fingerprint_of(GUID),
            fingerprint_of(&GUID.to_ascii_uppercase())
        );
    }

    #[test]
    fn different_identifiers_hash_differently() {
        let base = fingerprint_of(GUID);
        let mut other = GUID.to_owned();
        other.replace_range(0..1, "5");
        assert_ne!(fingerprint_of(&other), base);
        assert_ne!(fingerprint_of(""), base);
    }

    #[test]
    fn the_digest_is_the_documented_domain_separated_sha256_prefix() {
        // The pinned vector: SHA-256("lumicatch/device-fingerprint/v1"
        // ‖ 0x00 ‖ the lower-cased identifier), first 16 bytes. A change
        // here changes every issued device code, so it must be deliberate.
        let mut hasher = Sha256::new();
        hasher.update(b"lumicatch/device-fingerprint/v1");
        hasher.update([0u8]);
        hasher.update(GUID.as_bytes());
        let digest = hasher.finalize();
        assert_eq!(fingerprint_of(GUID)[..], digest[..FINGERPRINT_LEN]);
    }

    #[test]
    fn the_device_code_round_trips_through_its_text_form() {
        let fingerprint = fingerprint_of(GUID);
        let text = fingerprint_hex(&fingerprint);
        assert_eq!(
            text.len(),
            35,
            "four groups of eight digits, three separators"
        );
        assert_eq!(parse_fingerprint_hex(&text), Some(fingerprint));
        assert_eq!(
            parse_fingerprint_hex(&text.to_ascii_uppercase()),
            Some(fingerprint)
        );
        assert_eq!(
            parse_fingerprint_hex(&text.replace('-', "")),
            Some(fingerprint)
        );
        assert_eq!(
            parse_fingerprint_hex(&format!(" {text} ")),
            Some(fingerprint)
        );

        for hostile in ["", "abc", "zzzzzzzz-zzzzzzzz-zzzzzzzz-zzzzzzzz", "11-22"] {
            assert_eq!(parse_fingerprint_hex(hostile), None, "{hostile:?}");
        }
        let mut short = text;
        short.pop();
        assert_eq!(parse_fingerprint_hex(&short), None);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_development_override_supplies_the_identifier() {
        // The debug-only env lane. The variable is process-wide, so the
        // test sets it, reads it, and restores the previous value; tests
        // that depend on the *absence* of the override must not run
        // concurrently with this one (they use injected devices instead).
        let key = DEVICE_ID_ENV;
        let previous = std::env::var(key).ok();
        std::env::set_var(key, "  override-device-7 ");
        let read = machine_id();
        match previous {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
        assert_eq!(read.as_deref(), Ok("override-device-7"));
    }
}
