<div align="center">
<img src="https://github.com/user-attachments/assets/8ae27c11-5a6f-47cc-aeb7-8a7f45de3ca5" alt="Wi-Fi Helper Logo" width="96" />
  <h1>Wi-Fi Helper</h1>
  <p><strong>Lightweight Windows Wi-Fi Monitor, Anti-Drop Tweaker & Auto-Recovery Tool</strong></p>

  <p>
    <img src="https://img.shields.io/badge/Platform-Windows%2010%2F11-0078D6?style=flat-square&logo=windows" alt="Platform Windows" />
    <img src="https://img.shields.io/badge/Built%20with-Rust-DEA584?style=flat-square&logo=rust" alt="Built with Rust" />
    <img src="https://img.shields.io/badge/UI-egui%20%2F%20eframe-2b2b2b?style=flat-square" alt="UI egui" />
    <img src="https://img.shields.io/badge/License-MIT-green?style=flat-square" alt="License MIT" />
  </p>
</div>

---

**Wi-Fi Helper** is a lightweight native Windows desktop utility written in Rust to prevent and automatically recover from sudden Wi-Fi adapter drops or disappearances—a common issue across Windows 10/11 laptops (ASUS, Lenovo, HP, Acer, MSI, Dell, and others) equipped with **MediaTek (MT7902 / MT7921 / MT7922)**, **Realtek (RTL8852BE / RTL8822CE)**, **Intel (AC-9560 / AX200 / AX201 / AX210 / AX211)**, **Qualcomm**, **Broadcom**, or USB Wi-Fi adapters due to aggressive PCIe ASPM, Modern Standby, or driver/power glitches.

## ✨ Features

- **🔍 Auto-Detect & Multi-Adapter Awareness**
  - Automatically detects physical Wi-Fi adapters out of the box (optional keyword filter if you want to target a specific adapter).
  - Caches the adapter's `InstanceId` while active so recovery still works even if the card vanishes from Device Manager.
  - Displays a clear warning in the UI and log if multiple Wi-Fi adapters are detected.
- **🛡️ One-Click Anti-Drop Tweaks**
  - Disables *"Allow the computer to turn off this device to save power"* on the Wi-Fi adapter.
  - Sets **PCI Express Link State Power Management (ASPM)** to **Off** on both AC and Battery (mitigates `WHEA-Logger ID 17` PCIe Root Port errors).
  - Sets **Wireless Adapter Power Saving Mode** to **Maximum Performance** on both AC and Battery.
- **🔄 4-Level Escalating Auto-Heal & Low-CPU Monitoring**
  - Uses native `pnputil /enum-devices` for lightweight background health checks every **8 seconds** (~0% idle CPU, zero console flashes via `CREATE_NO_WINDOW`):
    1. **Level 1 — Soft Service Reset**: Restarts `WlanSvc`.
    2. **Level 2 — Driver Restart**: Runs `pnputil /restart-device <InstanceId>`.
    3. **Level 3 — Hardware Bus Rescan**: Runs `pnputil /scan-devices`.
    4. **Level 4 — Power Drain Guidance**: Notifies the user when OS-level recovery fails due to hardware power cutoff / static charge, then waits 45s before retrying.
- **🩺 Built-in Power & Event Diagnostics**
  - Inspects adapter Power Management, PCIe ASPM state, Battery/AC status, and the last 24 hours of Windows System Event Logs (`WHEA-Logger`, `Kernel-Power`, `WLAN-AutoConfig`) without external tools.
- **🌙 Dark Theme & System Tray Integration**
  - Flat dark UI (`egui::Visuals::dark()`) with live status indicator and monospace scrolling log (capped at 100 lines).
  - Minimizing (`_`) or closing (`X`) hides the window to the System Tray and removes it from the taskbar.
  - Tray icon displays the app logo with a live status badge (Green = Healthy, Yellow = Checking/Recovering, Red = Dead/Failed) and a right-click menu (**Show**, **Force Recovery**, **Exit**).

---

## 📋 Requirements

- **OS**: Windows 10 / Windows 11 (x64)
- **Privileges**: Administrator (automatically requested via embedded UAC manifest for `net stop/start WlanSvc`, `pnputil`, and `powercfg`).
- **Build Toolchain** *(if building from source)*: Rust (stable MSVC toolchain) + Visual Studio Build Tools.

---

## 🛠️ Building from Source

```powershell
git clone https://github.com/selatancrypt/wifi-helper.git
cd wifi-helper
cargo build --release
```

The optimized binary (~3 MB, LTO + stripped) will be generated at:

```text
target\release\wifi-helper.exe
```

---

## 📁 Project Structure

```text
wifi_helper/
├── src/
│   └── main.rs              # Application UI, tray controller, monitor & recovery logic
├── app.manifest             # Windows UAC requireAdministrator manifest
├── build.rs                 # Embeds app.manifest (and optional assets/logo.ico) on Windows
├── Cargo.toml               # Minimal dependencies & size-optimized release profile
├── LICENSE                  # MIT License
└── README.md                # Project documentation
```

---

## 📄 License

This project is licensed under the **MIT License** — see the [LICENSE](LICENSE) file for details.
