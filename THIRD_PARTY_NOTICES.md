# Third-party notices

Edgewalker's own code is © 2026 Alvin Liu, released under the MIT License (see `LICENSE`). **No source code from other projects was copied**; the one listed under Design references was read for design research only.

Runtime dependencies (Rust crates, linked statically), licenses as declared in Cargo metadata:

| Crate(s) | License |
| --- | --- |
| windows, windows-core and related `windows-*` crates 0.62 | MIT OR Apache-2.0 |
| embed-resource 3 (build only) | MIT |
| serde 1.0, serde_json 1.0 | MIT OR Apache-2.0 |
| webview2-com, webview2-com-sys 0.39, webview2-com-macros 0.8 | MIT |
| Microsoft WebView2 loader (`WebView2LoaderStatic.lib`, shipped in webview2-com-sys, linked statically) | BSD-3-Clause (Microsoft.Web.WebView2 SDK license) |
| proc-macro2, quote, syn (build only) | MIT OR Apache-2.0 |
| zmij | MIT |
| memchr | Unlicense OR MIT |
| unicode-ident | (MIT OR Apache-2.0) AND Unicode-3.0 |

System frameworks used (not redistributed): Windows WinRT Bluetooth APIs, Win32 user32/shell32/winmm.

## Design references (no code copied)

- **abhishek-raj/windows-ble-hid** (MIT, commit f99641379ea1): its WinRT HID-over-GATT peripheral was read to learn which characteristics, descriptors and protection levels macOS expects. Edgewalker's `edgewalker-win/src/hogp.rs` and `edgewalker-core/src/hid.rs` are written independently in Rust; the report descriptor follows the USB HID 1.11 spec and HID Usage Tables (adds an absolute-pointer report not present in the reference).
