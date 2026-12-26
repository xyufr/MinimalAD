//! Whether Microsoft Defender is active. Reads only.

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use minimalad_win32::registry::{Hive, Key};
use minimalad_win32::shell::{COINIT_MULTITHREADED, ComApartment};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::Wmi::{
    IWbemLocator, WBEM_FLAG_CONNECT_USE_MAX_WAIT, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WbemLocator,
};
use windows::core::{BSTR, PCWSTR, Result, w};

use crate::models::DefenderMode;

type Status = (DefenderMode, Option<bool>);

const REGISTRY_INTERVAL: Duration = Duration::from_secs(60);

/// The registry is cheap but does not know every mode. Defender itself is asked through WMI once when a panel opens
/// and again when the registry changed, never on a timer.
#[derive(Default)]
pub struct DefenderStatus {
    status: Status,
    registry: Option<Status>,
    registry_read: Option<Instant>,
    asked: Option<Instant>,
    query: Option<JoinHandle<Option<Status>>>,
}

impl DefenderStatus {
    pub fn read(&mut self, panel_open: bool) -> Status {
        if self.registry_read.is_none_or(|at| at.elapsed() >= REGISTRY_INTERVAL) {
            self.registry_read = Some(Instant::now());
            let now = from_registry();
            if self.registry != Some(now) {
                self.registry = Some(now);
                self.status = now;
                self.asked = None;
            }
        }
        if let Some(query) = self.query.take_if(|q| q.is_finished())
            && let Ok(Some(status)) = query.join()
            && status.0 != DefenderMode::Unknown
        {
            self.status = status;
        }
        if panel_open && self.asked.is_none() && self.query.is_none() {
            self.asked = Some(Instant::now());
            // Defender may take seconds to answer, which must not delay the samples.
            self.query = std::thread::Builder::new()
                .name("defender-status".into())
                .stack_size(256 * 1024)
                .spawn(|| from_wmi().ok())
                .ok();
        }
        self.status
    }

    /// Lets the next open panel ask again, unless the last answer is less than a minute old.
    pub fn panel_closed(&mut self) {
        self.asked = self.asked.filter(|at| at.elapsed() < REGISTRY_INTERVAL);
    }
}

fn from_registry() -> Status {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows Defender";
    let is_set = |key: &Key, name| key.dword(name).is_some_and(|v| v != 0);
    let mode = match Key::open(Hive::LocalMachine, KEY) {
        None => DefenderMode::Unknown,
        Some(k) if is_set(&k, "DisableAntiVirus") || is_set(&k, "DisableAntiSpyware") => DefenderMode::Disabled,
        Some(k) if is_set(&k, "PassiveMode") => DefenderMode::Passive,
        Some(_) => DefenderMode::Active,
    };
    let real_time = match Key::open(Hive::LocalMachine, &format!(r"{KEY}\Real-Time Protection")) {
        Some(key) => Some(!is_set(&key, "DisableRealtimeMonitoring")),
        None => (mode == DefenderMode::Active).then_some(true),
    };
    (mode, real_time)
}

fn from_wmi() -> Result<Status> {
    let _com = ComApartment::new(COINIT_MULTITHREADED);
    let empty = BSTR::new();
    // SAFETY: COM is initialized on this thread and all interfaces are released before it ends.
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let services = locator.ConnectServer(
            &r"ROOT\Microsoft\Windows\Defender".into(),
            &empty,
            &empty,
            &empty,
            WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
            &empty,
            None,
        )?;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        let query = "SELECT AMRunningMode, AntivirusEnabled, RealTimeProtectionEnabled FROM MSFT_MpComputerStatus";
        let flags = WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY;
        let rows = services.ExecQuery(&"WQL".into(), &query.into(), flags, None)?;
        let (mut row, mut count) = ([None], 0);
        rows.Next(20_000, &mut row, &mut count).ok()?;
        let [Some(row)] = row else { return Err(windows::core::Error::empty()) };
        let get = |name: PCWSTR| {
            let mut value = VARIANT::default();
            row.Get(name, 0, &mut value, None, None).map(|()| value)
        };
        let mode = String::from_utf16_lossy(&BSTR::try_from(&get(w!("AMRunningMode"))?).unwrap_or_default());
        let enabled = bool::try_from(&get(w!("AntivirusEnabled"))?).unwrap_or(false);
        Ok((mode_from(&mode, enabled), bool::try_from(&get(w!("RealTimeProtectionEnabled"))?).ok()))
    }
}

fn mode_from(name: &str, enabled: bool) -> DefenderMode {
    match name.to_ascii_lowercase().as_str() {
        "normal" | "active" => DefenderMode::Active,
        // "Passive Mode" or "SxS Passive Mode"
        name if name.contains("passive") => DefenderMode::Passive,
        "not running" | "disabled" | "edr block mode" => DefenderMode::Disabled,
        _ if enabled => DefenderMode::Active,
        _ => DefenderMode::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_the_modes_of_defender() {
        assert_eq!(mode_from("Normal", true), DefenderMode::Active);
        assert_eq!(mode_from("Passive Mode", true), DefenderMode::Passive);
        assert_eq!(mode_from("EDR Block Mode", false), DefenderMode::Disabled);
        assert_eq!(mode_from("", false), DefenderMode::Unknown);
        assert_eq!(mode_from("SxS Passive Mode", true), DefenderMode::Passive);
        assert_eq!(mode_from("Something new", true), DefenderMode::Active);
    }
}
