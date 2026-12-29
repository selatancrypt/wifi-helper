#![windows_subsystem = "windows"]

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use eframe::egui;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[cfg(windows)]
extern "system" {
    fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> *mut std::ffi::c_void;
    fn ShowWindow(h_wnd: *mut std::ffi::c_void, n_cmd_show: i32) -> i32;
    fn SetForegroundWindow(h_wnd: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
fn force_show_window_win32() {
    let title: Vec<u16> = "Wi-Fi Helper\0".encode_utf16().collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if !hwnd.is_null() {
            ShowWindow(hwnd, 5); // SW_SHOW
            ShowWindow(hwnd, 9); // SW_RESTORE
            SetForegroundWindow(hwnd);
        }
    }
}

const MAX_LOG_LINES: usize = 100;
const STARTUP_TASK_NAME: &str = "WiFiHelperAutoStart";
const APP_SIGNATURE: &str = "© 2026 selatancrypt • Built with Rust & pure stubbornness";
#[cfg(has_custom_logo)]
const LOGO_SIZE: u32 = 32;
#[cfg(has_custom_logo)]
const LOGO_32_RGBA: &[u8] = include_bytes!("../assets/logo_32.rgba");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WifiStatus {
    Checking,
    Healthy,
    Dead,
    Recovering,
    FailedNeedsPowerDrain,
}

impl WifiStatus {
    fn label(&self) -> &'static str {
        match self {
            WifiStatus::Checking => "Checking...",
            WifiStatus::Healthy => "Active (Healthy)",
            WifiStatus::Dead => "Missing / Dead",
            WifiStatus::Recovering => "Recovering...",
            WifiStatus::FailedNeedsPowerDrain => "Failed (Power Drain Required)",
        }
    }

    fn ui_color(&self) -> egui::Color32 {
        match self {
            WifiStatus::Healthy => egui::Color32::from_rgb(34, 139, 34),
            WifiStatus::Dead | WifiStatus::FailedNeedsPowerDrain => {
                egui::Color32::from_rgb(200, 40, 40)
            }
            WifiStatus::Recovering => egui::Color32::from_rgb(220, 150, 20),
            WifiStatus::Checking => egui::Color32::from_rgb(130, 130, 130),
        }
    }

    fn tray_rgba(&self) -> [u8; 4] {
        match self {
            WifiStatus::Healthy => [34, 139, 34, 255],
            WifiStatus::Dead | WifiStatus::FailedNeedsPowerDrain => [200, 40, 40, 255],
            WifiStatus::Recovering | WifiStatus::Checking => [220, 150, 20, 255],
        }
    }
}

struct AppState {
    status: WifiStatus,
    adapter_keyword: String,
    last_queried_keyword: String,
    auto_heal: bool,
    ping_watchdog: bool,
    run_at_startup: bool,
    is_updating_startup: bool,
    is_recovering: bool,
    is_diagnosing: bool,
    is_applying_tweaks: bool,
    drop_count: u32,
    recover_count: u32,
    logs: Vec<String>,
    last_check_msg: String,
    detected_adapters: Vec<String>,
    cached_instance_id: Option<String>,
    last_multi_warn_count: usize,
    window_visible: bool,
    force_recover_flag: Arc<AtomicBool>,
    egui_ctx: Option<egui::Context>,
}

impl AppState {
    fn new() -> Self {
        Self {
            status: WifiStatus::Checking,
            adapter_keyword: String::new(),
            last_queried_keyword: String::new(),
            auto_heal: true,
            ping_watchdog: false,
            run_at_startup: false,
            is_updating_startup: false,
            is_recovering: false,
            is_diagnosing: false,
            is_applying_tweaks: false,
            drop_count: 0,
            recover_count: 0,
            logs: vec!["[INIT] Wi-Fi Helper is ready (Auto-Detect mode).".to_string()],
            last_check_msg: "Not checked yet".to_string(),
            detected_adapters: Vec::new(),
            cached_instance_id: None,
            last_multi_warn_count: 0,
            window_visible: true,
            force_recover_flag: Arc::new(AtomicBool::new(false)),
            egui_ctx: None,
        }
    }

    fn push_log(&mut self, msg: impl Into<String>) {
        self.logs.push(msg.into());
        while self.logs.len() > MAX_LOG_LINES {
            self.logs.remove(0);
        }
        if let Some(ctx) = &self.egui_ctx {
            ctx.request_repaint();
        }
    }

    fn request_repaint(&self) {
        if let Some(ctx) = &self.egui_ctx {
            ctx.request_repaint();
        }
    }
}

fn run_cmd(program: &str, args: &[&str]) -> (bool, String) {
    let mut cmd = Command::new(program);
    cmd.args(args);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    match cmd.output() {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let combined = if stdout.is_empty() {
                stderr
            } else if stderr.is_empty() {
                stdout
            } else {
                format!("{stdout}\n{stderr}")
            };
            (output.status.success(), combined)
        }
        Err(e) => (false, format!("Failed to run {program}: {e}")),
    }
}

fn escape_ps_single_quoted(input: &str) -> String {
    input.replace('\'', "''")
}

#[derive(Clone, Debug)]
struct DetectedAdapter {
    name: String,
    description: String,
    status: String,
    pnp_id: String,
}

fn query_wifi_adapters(keyword: &str) -> Vec<DetectedAdapter> {
    let trimmed = keyword.trim();
    let script = if trimmed.is_empty() {
        concat!(
            "Get-NetAdapter -Physical -ErrorAction SilentlyContinue | ",
            "Where-Object { $_.NdisPhysicalMedium -eq 'Native 802.11' -or $_.MediaType -like '*802.11*' -or $_.Name -match 'Wi-Fi|WLAN|Wireless' -or $_.InterfaceDescription -match 'Wi-Fi|WLAN|Wireless|802\\.11' } | ",
            "ForEach-Object { \"$($_.Name)|$($_.InterfaceDescription)|$($_.Status)|$($_.PnPDeviceID)\" }"
        )
        .to_string()
    } else {
        let kw = escape_ps_single_quoted(trimmed);
        format!(
            "Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object {{$_.Name -like '*{kw}*' -or $_.InterfaceDescription -like '*{kw}*'}} | ForEach-Object {{ \"$($_.Name)|$($_.InterfaceDescription)|$($_.Status)|$($_.PnPDeviceID)\" }}"
        )
    };

    let (ok, output) = run_cmd("powershell", &["-NoProfile", "-Command", &script]);
    if !ok || output.trim().is_empty() {
        return Vec::new();
    }

    output
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.splitn(4, '|').collect();
            if parts.len() == 4 {
                Some(DetectedAdapter {
                    name: parts[0].trim().to_string(),
                    description: parts[1].trim().to_string(),
                    status: parts[2].trim().to_string(),
                    pnp_id: parts[3].trim().to_string(),
                })
            } else {
                None
            }
        })
        .collect()
}

fn is_adapter_status_alive(status: &str) -> bool {
    let lower = status.to_lowercase();
    lower.contains("up") || lower.contains("disconnected")
}

fn is_instance_started_fast(instance_id: &str) -> bool {
    let (ok, output) = run_cmd("pnputil", &["/enum-devices", "/instanceid", instance_id]);
    if !ok {
        return false;
    }
    output.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.starts_with("Status:") && trimmed.to_lowercase().contains("started")
    })
}

fn is_wifi_alive(keyword: &str) -> bool {
    query_wifi_adapters(keyword)
        .iter()
        .any(|a| is_adapter_status_alive(&a.status))
}

fn get_instance_id(keyword: &str, cached: Option<&str>) -> Option<String> {
    let kw = escape_ps_single_quoted(keyword.trim());
    let script = if kw.is_empty() {
        "Get-PnpDevice -Class Net -ErrorAction SilentlyContinue | Where-Object {$_.FriendlyName -match 'Wi-Fi|WLAN|Wireless|802\\.11'} | Select-Object -ExpandProperty InstanceId".to_string()
    } else {
        format!(
            "Get-PnpDevice -Class Net -ErrorAction SilentlyContinue | Where-Object {{$_.FriendlyName -like '*{kw}*'}} | Select-Object -ExpandProperty InstanceId"
        )
    };
    let (ok, output) = run_cmd("powershell", &["-NoProfile", "-Command", &script]);
    if ok {
        if let Some(found) = output
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(ToString::to_string)
        {
            return Some(found);
        }
    }
    cached.map(ToString::to_string)
}

fn push_state_log(state: &Arc<Mutex<AppState>>, msg: impl Into<String>) {
    if let Ok(mut guard) = state.lock() {
        guard.push_log(msg);
    }
}

fn parse_powercfg_indices(output: &str) -> (Option<u32>, Option<u32>) {
    let mut ac = None;
    let mut dc = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(hex) = trimmed.strip_prefix("Current AC Power Setting Index:") {
            if let Ok(val) = u32::from_str_radix(hex.trim().trim_start_matches("0x"), 16) {
                ac = Some(val);
            }
        } else if let Some(hex) = trimmed.strip_prefix("Current DC Power Setting Index:") {
            if let Ok(val) = u32::from_str_radix(hex.trim().trim_start_matches("0x"), 16) {
                dc = Some(val);
            }
        }
    }
    (ac, dc)
}

fn format_aspm_level(val: Option<u32>) -> &'static str {
    match val {
        Some(0) => "Off",
        Some(1) => "Moderate Power Savings",
        Some(2) => "Maximum Power Savings",
        _ => "Unknown",
    }
}

fn spawn_power_diagnostics(state: Arc<Mutex<AppState>>, keyword: String) {
    thread::spawn(move || {
        push_state_log(&state, "[DIAG] Running power & hardware diagnostics...");

        // 1. Check adapter Power Management & Driver Version/Date
        let kw = escape_ps_single_quoted(keyword.trim());
        let drv_script = if kw.is_empty() {
            "Get-NetAdapter -Physical -ErrorAction SilentlyContinue | Where-Object { $_.NdisPhysicalMedium -eq 'Native 802.11' -or $_.MediaType -like '*802.11*' -or $_.Name -match 'Wi-Fi|WLAN|Wireless' } | ForEach-Object { \"$($_.Name): Driver=$($_.DriverVersion) Date=$($_.DriverDate)\" }".to_string()
        } else {
            format!("Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object {{$_.Name -like '*{kw}*' -or $_.InterfaceDescription -like '*{kw}*'}} | ForEach-Object {{ \"$($_.Name): Driver=$($_.DriverVersion) Date=$($_.DriverDate)\" }}")
        };
        let (ok_drv, drv_out) = run_cmd("powershell", &["-NoProfile", "-Command", &drv_script]);
        if ok_drv && !drv_out.trim().is_empty() {
            for line in drv_out.lines().map(str::trim).filter(|l| !l.is_empty()) {
                push_state_log(&state, format!("[DIAG] Driver -> {line}"));
            }
        }

        if !kw.is_empty() {
            let pm_script = format!(
                "Get-NetAdapterPowerManagement -ErrorAction SilentlyContinue | Where-Object {{$_.Name -like '*{kw}*' -or $_.InterfaceDescription -like '*{kw}*'}} | ForEach-Object {{ \"$($_.Name): AllowTurnOff=$($_.AllowComputerToTurnOffDevice)\" }}"
            );
            let (ok, pm_out) = run_cmd("powershell", &["-NoProfile", "-Command", &pm_script]);
            if ok && !pm_out.trim().is_empty() {
                for line in pm_out.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    push_state_log(&state, format!("[DIAG] Adapter PM -> {line}"));
                }
            } else {
                push_state_log(
                    &state,
                    "[DIAG] Adapter PM -> Unable to read (adapter may be missing).",
                );
            }
        }

        // 2. Check PCI Express Link State Power Management (ASPM)
        let (ok_aspm, aspm_out) = run_cmd(
            "powercfg",
            &["/query", "SCHEME_CURRENT", "SUB_PCIEXPRESS", "ASPM"],
        );
        if ok_aspm {
            let (ac, dc) = parse_powercfg_indices(&aspm_out);
            push_state_log(
                &state,
                format!(
                    "[DIAG] PCIe Link State PM -> AC: {}, DC: {}",
                    format_aspm_level(ac),
                    format_aspm_level(dc)
                ),
            );
        }

        // 3. Check Battery / AC power state
        let bat_script = "Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue | ForEach-Object { \"Charge=$($_.EstimatedChargeRemaining)% Status=$($_.BatteryStatus)\" }";
        let (ok_bat, bat_out) = run_cmd("powershell", &["-NoProfile", "-Command", bat_script]);
        if ok_bat && !bat_out.trim().is_empty() {
            for line in bat_out.lines().map(str::trim).filter(|l| !l.is_empty()) {
                push_state_log(&state, format!("[DIAG] Battery -> {line}"));
            }
        }

        // 4. Query System Event Log (last 24h) for WHEA-Logger, Kernel-Power, WLAN-AutoConfig
        let evt_script = concat!(
            "$start = (Get-Date).AddHours(-24); ",
            "$events = @(); ",
            "$events += Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Microsoft-Windows-WHEA-Logger'; Id=17,18,19; StartTime=$start} -MaxEvents 5 -ErrorAction SilentlyContinue; ",
            "$events += Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Microsoft-Windows-Kernel-Power'; Id=41,105,506,507; StartTime=$start} -MaxEvents 5 -ErrorAction SilentlyContinue; ",
            "$events += Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Microsoft-Windows-WLAN-AutoConfig'; Id=4001,10002,10003; StartTime=$start} -MaxEvents 5 -ErrorAction SilentlyContinue; ",
            "$events | Sort-Object TimeCreated -Descending | Select-Object -First 8 | ForEach-Object { ",
            "$msg = ($_.Message -replace '\\s+', ' ').Trim(); ",
            "if ($msg.Length -gt 110) { $msg = $msg.Substring(0, 110) + '...' }; ",
            "\"$($_.TimeCreated.ToString('MM-dd HH:mm:ss')) | $($_.ProviderName) (ID $($_.Id)): $msg\" ",
            "}"
        );
        let now_str = run_cmd("powershell", &["-NoProfile", "-Command", "Get-Date -Format 'MM-dd HH:mm:ss'"]);
        let current_time = if now_str.0 && !now_str.1.is_empty() {
            now_str.1
        } else {
            "now".to_string()
        };

        let (ok_evt, evt_out) = run_cmd("powershell", &["-NoProfile", "-Command", evt_script]);
        if ok_evt && !evt_out.trim().is_empty() {
            push_state_log(
                &state,
                format!("[DIAG] Historical events in last 24h (current time: {current_time}):"),
            );
            for line in evt_out.lines().map(str::trim).filter(|l| !l.is_empty()) {
                push_state_log(&state, format!("[EVENT] {line}"));
            }
            push_state_log(
                &state,
                "[DIAG] Note: Events with timestamps older than your Anti-Drop Tweaks are from before the fix.",
            );
        } else {
            push_state_log(
                &state,
                "[DIAG] No WHEA / Kernel-Power / WLAN-AutoConfig anomalies found in last 24h.",
            );
        }

        push_state_log(&state, "[DIAG] Diagnostics complete.");
        if let Ok(mut guard) = state.lock() {
            guard.is_diagnosing = false;
        }
    });
}

fn spawn_apply_anti_drop_tweaks(state: Arc<Mutex<AppState>>, keyword: String) {
    thread::spawn(move || {
        push_state_log(&state, "[TWEAK] Applying anti-drop power settings...");

        // 1. Disable "Allow the computer to turn off this device to save power"
        let adapters = query_wifi_adapters(&keyword);
        if adapters.is_empty() {
            push_state_log(
                &state,
                "[TWEAK] No active Wi-Fi adapter found to update Power Management.",
            );
        } else {
            for adapter in &adapters {
                let name = escape_ps_single_quoted(&adapter.name);
                let script = format!(
                    "Disable-NetAdapterPowerManagement -Name '{name}' -ErrorAction Stop"
                );
                let (ok, out) = run_cmd("powershell", &["-NoProfile", "-Command", &script]);
                if ok {
                    push_state_log(
                        &state,
                        format!("[TWEAK] Disabled USB/PCIe sleep power-off on '{}'.", adapter.name),
                    );
                } else {
                    push_state_log(
                        &state,
                        format!("[TWEAK] Could not update '{}' PM: {}", adapter.name, out),
                    );
                }
            }
        }

        // 2. Set PCI Express Link State Power Management (ASPM) -> Off (0) on AC & DC
        let (ok_ac, _) = run_cmd(
            "powercfg",
            &["/setacvalueindex", "SCHEME_CURRENT", "SUB_PCIEXPRESS", "ASPM", "0"],
        );
        let (ok_dc, _) = run_cmd(
            "powercfg",
            &["/setdcvalueindex", "SCHEME_CURRENT", "SUB_PCIEXPRESS", "ASPM", "0"],
        );
        if ok_ac && ok_dc {
            push_state_log(&state, "[TWEAK] PCIe Link State Power Management set to Off (AC & DC).");
        } else {
            push_state_log(&state, "[TWEAK] Failed to update PCIe ASPM setting.");
        }

        // 3. Set Wireless Adapter Power Saving Mode -> Maximum Performance (0) on AC & DC
        // Subgroup: 19cbb8fa-5279-450e-9fac-8a3d5fedd0c1, Setting: 12bbebe6-58d6-4636-95bb-3217ef867c1a
        let (ok_wac, _) = run_cmd(
            "powercfg",
            &[
                "/setacvalueindex",
                "SCHEME_CURRENT",
                "19cbb8fa-5279-450e-9fac-8a3d5fedd0c1",
                "12bbebe6-58d6-4636-95bb-3217ef867c1a",
                "0",
            ],
        );
        let (ok_wdc, _) = run_cmd(
            "powercfg",
            &[
                "/setdcvalueindex",
                "SCHEME_CURRENT",
                "19cbb8fa-5279-450e-9fac-8a3d5fedd0c1",
                "12bbebe6-58d6-4636-95bb-3217ef867c1a",
                "0",
            ],
        );
        if ok_wac && ok_wdc {
            push_state_log(
                &state,
                "[TWEAK] Wireless Adapter Power Saving Mode set to Maximum Performance (AC & DC).",
            );
        }

        let _ = run_cmd("powercfg", &["/setactive", "SCHEME_CURRENT"]);
        push_state_log(&state, "[TWEAK] Active power scheme refreshed. Done.");

        if let Ok(mut guard) = state.lock() {
            guard.is_applying_tweaks = false;
        }
    });
}

fn run_recovery(state: &Arc<Mutex<AppState>>) -> bool {
    let (keyword, cached_id) = {
        let Ok(mut guard) = state.lock() else {
            return false;
        };
        guard.is_recovering = true;
        guard.status = WifiStatus::Recovering;
        (guard.adapter_keyword.clone(), guard.cached_instance_id.clone())
    };

    // Level 1: Soft Reset Service
    push_state_log(state, "[L1] Restarting WlanSvc service...");
    let _ = run_cmd("net", &["stop", "WlanSvc"]);
    thread::sleep(Duration::from_secs(2));
    let _ = run_cmd("net", &["start", "WlanSvc"]);
    thread::sleep(Duration::from_secs(4));

    if is_wifi_alive(&keyword) {
        if let Ok(mut guard) = state.lock() {
            guard.push_log("[OK] Recovered at Level 1 (WlanSvc).");
            guard.status = WifiStatus::Healthy;
            guard.is_recovering = false;
            guard.recover_count += 1;
            guard.last_check_msg = "Recovered at Level 1 (WlanSvc)".to_string();
        }
        return true;
    }

    // Level 2: Driver Restart
    if let Some(instance_id) = get_instance_id(&keyword, cached_id.as_deref()) {
        push_state_log(state, format!("[L2] Restarting adapter: {instance_id}"));
        let _ = run_cmd("pnputil", &["/restart-device", &instance_id]);
        thread::sleep(Duration::from_secs(5));

        if is_wifi_alive(&keyword) {
            if let Ok(mut guard) = state.lock() {
                guard.push_log("[OK] Recovered at Level 2 (pnputil restart).");
                guard.status = WifiStatus::Healthy;
                guard.is_recovering = false;
                guard.recover_count += 1;
                guard.last_check_msg = "Recovered at Level 2 (pnputil restart)".to_string();
            }
            return true;
        }
    } else {
        push_state_log(
            state,
            "[L2] InstanceId not found, proceeding to Level 3...",
        );
    }

    // Level 3: Bus Rescan
    push_state_log(
        state,
        "[L3] Rescanning hardware bus (pnputil /scan-devices)...",
    );
    let _ = run_cmd("pnputil", &["/scan-devices"]);
    thread::sleep(Duration::from_secs(5));

    if is_wifi_alive(&keyword) {
        if let Ok(mut guard) = state.lock() {
            guard.push_log("[OK] Recovered at Level 3 (hardware rescan).");
            guard.status = WifiStatus::Healthy;
            guard.is_recovering = false;
            guard.recover_count += 1;
            guard.last_check_msg = "Recovered at Level 3 (hardware rescan)".to_string();
        }
        return true;
    }

    // Level 4: Total Failure
    if let Ok(mut guard) = state.lock() {
        guard.status = WifiStatus::FailedNeedsPowerDrain;
        guard.is_recovering = false;
        guard.last_check_msg = "OS recovery failed, Power Drain required".to_string();
        guard.push_log("[FAIL] OS recovery failed. Hardware may have cut power (static charge). Perform a Power Drain: Shut down, unplug charger, hold power button for 30 seconds.");
    }
    false
}

fn sleep_interruptible(seconds: u64, flag: &Arc<AtomicBool>) -> bool {
    let steps = seconds * 5;
    for _ in 0..steps {
        if flag.load(Ordering::Relaxed) {
            return true;
        }
        thread::sleep(Duration::from_millis(200));
    }
    false
}

fn spawn_check_startup_task(state: Arc<Mutex<AppState>>) {
    thread::spawn(move || {
        let (ok, _) = run_cmd("schtasks", &["/Query", "/TN", STARTUP_TASK_NAME]);
        if let Ok(mut guard) = state.lock() {
            guard.run_at_startup = ok;
            guard.request_repaint();
        }
    });
}

fn spawn_toggle_startup_task(state: Arc<Mutex<AppState>>, enable: bool) {
    thread::spawn(move || {
        if enable {
            let exe_path = match std::env::current_exe() {
                Ok(p) => p.to_string_lossy().to_string(),
                Err(e) => {
                    if let Ok(mut guard) = state.lock() {
                        guard.run_at_startup = false;
                        guard.is_updating_startup = false;
                        guard.push_log(format!("[STARTUP] Failed to locate executable: {e}"));
                    }
                    return;
                }
            };
            let quoted = format!("\"{exe_path}\"");
            let (ok, out) = run_cmd(
                "schtasks",
                &[
                    "/Create",
                    "/TN",
                    STARTUP_TASK_NAME,
                    "/TR",
                    &quoted,
                    "/SC",
                    "ONLOGON",
                    "/RL",
                    "HIGHEST",
                    "/F",
                ],
            );
            if let Ok(mut guard) = state.lock() {
                guard.is_updating_startup = false;
                if ok {
                    guard.run_at_startup = true;
                    guard.push_log("[STARTUP] Enabled auto-start on Windows logon (Task Scheduler).");
                } else {
                    guard.run_at_startup = false;
                    guard.push_log(format!("[STARTUP] Failed to enable startup: {out}"));
                }
            }
        } else {
            let (ok, out) = run_cmd("schtasks", &["/Delete", "/TN", STARTUP_TASK_NAME, "/F"]);
            if let Ok(mut guard) = state.lock() {
                guard.is_updating_startup = false;
                if ok {
                    guard.run_at_startup = false;
                    guard.push_log("[STARTUP] Disabled auto-start on Windows logon.");
                } else {
                    guard.run_at_startup = true;
                    guard.push_log(format!("[STARTUP] Failed to disable startup: {out}"));
                }
            }
        }
    });
}

fn spawn_monitor_thread(state: Arc<Mutex<AppState>>) {
    let force_flag = {
        let guard = state.lock().expect("AppState mutex poisoned");
        Arc::clone(&guard.force_recover_flag)
    };

    let mut ping_tick: u32 = 0;
    let mut consecutive_ping_fails: u32 = 0;

    thread::spawn(move || loop {
        let forced = force_flag.swap(false, Ordering::SeqCst);
        let (keyword, auto_heal, ping_watchdog, cached_id, keyword_changed) = {
            let mut guard = state.lock().expect("AppState mutex poisoned");
            let changed = guard.adapter_keyword != guard.last_queried_keyword;
            if changed {
                guard.last_queried_keyword = guard.adapter_keyword.clone();
                guard.cached_instance_id = None;
            }
            (
                guard.adapter_keyword.clone(),
                guard.auto_heal,
                guard.ping_watchdog,
                guard.cached_instance_id.clone(),
                changed,
            )
        };

        let mut cooldown_after_fail = false;

        if forced {
            consecutive_ping_fails = 0;
            push_state_log(&state, "[MANUAL] Starting forced recovery...");
            if !run_recovery(&state) {
                cooldown_after_fail = true;
            }
        } else {
            // Fast path: check cached PnP InstanceId via native pnputil (~15ms, ~0% CPU)
            // instead of spawning powershell.exe every 8 seconds.
            let fast_ok = if !keyword_changed {
                cached_id
                    .as_deref()
                    .map(is_instance_started_fast)
                    .unwrap_or(false)
            } else {
                false
            };

            let alive = if fast_ok {
                true
            } else {
                let adapters = query_wifi_adapters(&keyword);
                let is_alive = adapters.iter().any(|a| is_adapter_status_alive(&a.status));

                if let Ok(mut guard) = state.lock() {
                    guard.detected_adapters = adapters
                        .iter()
                        .map(|a| format!("{} ({}) [{}]", a.name, a.description, a.status))
                        .collect();

                    if let Some(first_pnp) = adapters.iter().find(|a| !a.pnp_id.is_empty()) {
                        guard.cached_instance_id = Some(first_pnp.pnp_id.clone());
                    }

                    if adapters.len() > 1 && guard.last_multi_warn_count != adapters.len() {
                        let summary = adapters
                            .iter()
                            .enumerate()
                            .map(|(i, a)| format!("{}) {} ({})", i + 1, a.name, a.description))
                            .collect::<Vec<_>>()
                            .join("; ");
                        guard.push_log(format!(
                            "[WARN] Multiple Wi-Fi adapters detected ({}): {}. Enter a keyword to target one.",
                            adapters.len(),
                            summary
                        ));
                        guard.last_multi_warn_count = adapters.len();
                    } else if adapters.len() <= 1 {
                        guard.last_multi_warn_count = adapters.len();
                    }
                    guard.request_repaint();
                }

                is_alive
            };

            if alive {
                if let Ok(mut guard) = state.lock() {
                    if guard.status != WifiStatus::Healthy {
                        guard.push_log("[INFO] Wi-Fi adapter detected as active.");
                        guard.status = WifiStatus::Healthy;
                        guard.last_check_msg = "Adapter active".to_string();
                        guard.request_repaint();
                    }
                }

                // Optional Zombie Wi-Fi ("Connected, no internet") watchdog every ~32s
                if ping_watchdog {
                    ping_tick += 1;
                    if ping_tick % 4 == 0 {
                        let (ping_ok, _) = run_cmd("ping", &["-n", "1", "-w", "1500", "1.1.1.1"]);
                        if ping_ok {
                            consecutive_ping_fails = 0;
                        } else {
                            consecutive_ping_fails += 1;
                            if consecutive_ping_fails >= 3 {
                                consecutive_ping_fails = 0;
                                push_state_log(
                                    &state,
                                    "[WARN] Zombie Wi-Fi detected (3 failed pings to 1.1.1.1) — recovering...",
                                );
                                if auto_heal && !run_recovery(&state) {
                                    cooldown_after_fail = true;
                                }
                            }
                        }
                    }
                } else {
                    consecutive_ping_fails = 0;
                }
            } else {
                consecutive_ping_fails = 0;
                if let Ok(mut guard) = state.lock() {
                    if guard.status != WifiStatus::Dead
                        && guard.status != WifiStatus::FailedNeedsPowerDrain
                    {
                        guard.drop_count += 1;
                        guard.push_log("[WARN] Wi-Fi adapter is missing or disabled!");
                    }
                    guard.status = WifiStatus::Dead;
                    guard.last_check_msg = "Adapter missing/disabled".to_string();
                    guard.request_repaint();
                }
                if auto_heal && !run_recovery(&state) {
                    cooldown_after_fail = true;
                }
            }
        }

        let wait_secs = if cooldown_after_fail { 45 } else { 8 };
        let _ = sleep_interruptible(wait_secs, &force_flag);
    });
}

#[cfg(has_custom_logo)]
fn build_tray_icon(status_rgba: [u8; 4]) -> Icon {
    let mut data = LOGO_32_RGBA.to_vec();
    let size = LOGO_SIZE as usize;
    // Draw a 9x9 status badge with a 1px dark border in the bottom-right corner
    for y in 22..31 {
        for x in 22..31 {
            let is_border = x == 22 || x == 30 || y == 22 || y == 30;
            let color = if is_border {
                [20, 20, 20, 255]
            } else {
                status_rgba
            };
            let idx = (y * size + x) * 4;
            data[idx..idx + 4].copy_from_slice(&color);
        }
    }
    Icon::from_rgba(data, LOGO_SIZE, LOGO_SIZE).expect("Failed to create RGBA tray icon")
}

#[cfg(not(has_custom_logo))]
fn build_tray_icon(status_rgba: [u8; 4]) -> Icon {
    let width = 16u32;
    let height = 16u32;
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..(width * height) {
        data.extend_from_slice(&status_rgba);
    }
    Icon::from_rgba(data, width, height).expect("Failed to create RGBA tray icon")
}

struct TrayController {
    tray_icon: TrayIcon,
    show_id: MenuId,
    recover_id: MenuId,
    exit_id: MenuId,
    last_status: WifiStatus,
}

impl TrayController {
    fn new(initial_status: WifiStatus) -> Self {
        let menu = Menu::new();
        let show_item = MenuItem::new("Show", true, None);
        let recover_item = MenuItem::new("Force Recovery", true, None);
        let exit_item = MenuItem::new("Exit", true, None);

        let show_id = show_item.id().clone();
        let recover_id = recover_item.id().clone();
        let exit_id = exit_item.id().clone();

        let _ = menu.append(&show_item);
        let _ = menu.append(&recover_item);
        let _ = menu.append(&exit_item);

        let icon = build_tray_icon(initial_status.tray_rgba());
        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Wi-Fi Helper")
            .with_icon(icon)
            .build()
            .expect("Failed to create system tray icon");

        Self {
            tray_icon,
            show_id,
            recover_id,
            exit_id,
            last_status: initial_status,
        }
    }

    fn update_icon_if_needed(&mut self, status: WifiStatus) {
        if status != self.last_status {
            let _ = self
                .tray_icon
                .set_icon(Some(build_tray_icon(status.tray_rgba())));
            self.last_status = status;
        }
    }
}

struct WifiHelperApp {
    state: Arc<Mutex<AppState>>,
    tray: TrayController,
}

impl WifiHelperApp {
    fn new(cc: &eframe::CreationContext<'_>, state: Arc<Mutex<AppState>>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        if let Ok(mut guard) = state.lock() {
            guard.egui_ctx = Some(cc.egui_ctx.clone());
        }
        let initial_status = state
            .lock()
            .map(|s| s.status)
            .unwrap_or(WifiStatus::Checking);
        let tray = TrayController::new(initial_status);

        // Handle tray menu events via callback so Show/Force Recovery/Exit
        // still fire immediately even when the main window is hidden.
        let ctx_clone = cc.egui_ctx.clone();
        let state_clone = Arc::clone(&state);
        let show_id = tray.show_id.clone();
        let recover_id = tray.recover_id.clone();
        let exit_id = tray.exit_id.clone();

        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if event.id == show_id {
                #[cfg(windows)]
                force_show_window_win32();
                ctx_clone.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx_clone.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx_clone.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx_clone.request_repaint();
                if let Ok(mut guard) = state_clone.lock() {
                    guard.window_visible = true;
                }
            } else if event.id == recover_id {
                if let Ok(guard) = state_clone.lock() {
                    if !guard.is_recovering {
                        guard.force_recover_flag.store(true, Ordering::SeqCst);
                    }
                }
            } else if event.id == exit_id {
                std::process::exit(0);
            }
        }));

        Self { state, tray }
    }
}

impl eframe::App for WifiHelperApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            if let Ok(mut guard) = self.state.lock() {
                guard.window_visible = false;
            }
        } else if ctx.input(|i| i.viewport().minimized == Some(true)) {
            // Hide to system tray (removes taskbar button) when minimized
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            if let Ok(mut guard) = self.state.lock() {
                guard.window_visible = false;
            }
        }

        let current_status = {
            let guard = self.state.lock().expect("AppState mutex poisoned");
            guard.status
        };
        self.tray.update_icon_if_needed(current_status);

        egui::TopBottomPanel::bottom("footer").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.small("v0.1.0");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.small(APP_SIGNATURE);
                });
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let mut guard = self.state.lock().expect("AppState mutex poisoned");

            ui.heading("Wi-Fi Helper");
            ui.label("Automatic Wi-Fi adapter monitor & recovery tool");
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.label("Status:");
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(12.0, 12.0),
                    egui::Sense::hover(),
                );
                ui.painter()
                    .rect_filled(rect, 2.0, guard.status.ui_color());
                ui.strong(guard.status.label());
            });

            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.label("Adapter Filter (Optional):");
                ui.add(
                    egui::TextEdit::singleline(&mut guard.adapter_keyword)
                        .hint_text("Auto-Detect (leave empty)"),
                )
                .on_hover_text(
                    "Leave empty for Auto-Detect, or enter a keyword (e.g. Wi-Fi 2, MediaTek, MT7921, Realtek, 8852BE)",
                );
            });

            if guard.detected_adapters.len() > 1 {
                ui.colored_label(
                    egui::Color32::from_rgb(255, 190, 70),
                    format!(
                        "Multiple adapters detected ({}): {} — enter a keyword above to target one.",
                        guard.detected_adapters.len(),
                        guard.detected_adapters.join(" | ")
                    ),
                );
            } else if let Some(single) = guard.detected_adapters.first() {
                ui.small(format!("Detected: {single}"));
            } else if guard.cached_instance_id.is_some() {
                ui.small("Detected: None (cached InstanceId ready for recovery)");
            } else {
                ui.small("Detected: Scanning...");
            }

            ui.add_space(4.0);

            ui.horizontal(|ui| {
                ui.checkbox(&mut guard.auto_heal, "Auto-Heal");
                ui.checkbox(&mut guard.ping_watchdog, "Ping Watchdog")
                    .on_hover_text("Detects 'Connected, no internet' by pinging 1.1.1.1 every ~32s");
                let mut startup_checked = guard.run_at_startup;
                let resp = ui.add_enabled(
                    !guard.is_updating_startup,
                    egui::Checkbox::new(&mut startup_checked, "Run at Startup"),
                );
                if resp.changed() {
                    guard.run_at_startup = startup_checked;
                    guard.is_updating_startup = true;
                    spawn_toggle_startup_task(Arc::clone(&self.state), startup_checked);
                }
            });

            ui.add_space(6.0);

            ui.horizontal(|ui| {
                let recover_btn = ui.add_enabled(
                    !guard.is_recovering,
                    egui::Button::new("Force Recovery"),
                );
                if recover_btn.clicked() {
                    guard.force_recover_flag.store(true, Ordering::SeqCst);
                }

                let diag_btn = ui.add_enabled(
                    !guard.is_diagnosing,
                    egui::Button::new("Power Diagnostics"),
                );
                if diag_btn.clicked() {
                    guard.is_diagnosing = true;
                    let kw = guard.adapter_keyword.clone();
                    spawn_power_diagnostics(Arc::clone(&self.state), kw);
                }

                let tweak_btn = ui.add_enabled(
                    !guard.is_applying_tweaks,
                    egui::Button::new("Anti-Drop Tweaks"),
                );
                if tweak_btn.clicked() {
                    guard.is_applying_tweaks = true;
                    let kw = guard.adapter_keyword.clone();
                    spawn_apply_anti_drop_tweaks(Arc::clone(&self.state), kw);
                }

                if ui.button("Copy Report").clicked() {
                    let report = format!(
                        "Wi-Fi Helper v0.1.0 Report\nStatus: {}\nDrops: {} | Recovered: {}\nAdapters: {}\nCached InstanceId: {}\n\n--- Logs ---\n{}",
                        guard.status.label(),
                        guard.drop_count,
                        guard.recover_count,
                        if guard.detected_adapters.is_empty() {
                            "None".to_string()
                        } else {
                            guard.detected_adapters.join(" | ")
                        },
                        guard.cached_instance_id.as_deref().unwrap_or("None"),
                        guard.logs.join("\n")
                    );
                    ctx.copy_text(report);
                    guard.push_log("[INFO] Diagnostic report copied to clipboard.");
                }

                if ui.button("Clear Log").clicked() {
                    guard.logs.clear();
                    guard.push_log("[INFO] Logs cleared.");
                }
            });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            ui.label(format!(
                "Note: {}  |  Drops: {}  |  Recovered: {}",
                guard.last_check_msg, guard.drop_count, guard.recover_count
            ));
            ui.add_space(4.0);

            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for line in &guard.logs {
                        ui.monospace(line);
                    }
                });
        });

        if guard_visible(&self.state) {
            ctx.request_repaint_after(Duration::from_secs(2));
        }
    }
}

fn guard_visible(state: &Arc<Mutex<AppState>>) -> bool {
    state.lock().map(|g| g.window_visible).unwrap_or(false)
}

fn main() -> eframe::Result<()> {
    let state = Arc::new(Mutex::new(AppState::new()));
    spawn_check_startup_task(Arc::clone(&state));
    spawn_monitor_thread(Arc::clone(&state));

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([480.0, 360.0])
        .with_min_inner_size([400.0, 300.0]);

    #[cfg(has_custom_logo)]
    {
        let app_icon = Arc::new(egui::IconData {
            rgba: LOGO_32_RGBA.to_vec(),
            width: LOGO_SIZE,
            height: LOGO_SIZE,
        });
        viewport = viewport.with_icon(app_icon);
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Wi-Fi Helper",
        native_options,
        Box::new(move |cc| Ok(Box::new(WifiHelperApp::new(cc, state)))),
    )
}
