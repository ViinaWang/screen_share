# GPUI feasibility spike (Phase 0b) — result: PASS

Date: 2026-10-06 · Machine: Windows 11 (Insider), Intel Arc B390 iGPU, Rust 1.95 MSVC.

| Check | Result |
|---|---|
| Dependency | `gpui-kit = "=0.7.1"` (pins `gpui-pre 0.3.8` + `gpui-component 0.7.1`), single dependency |
| Clean debug build of the spike (incl. all GPUI deps) | ≈ 4 min; incremental rebuild ≈ 6 s |
| Rendering on Windows | DirectX renderer works on the Arc iGPU; DirectWrite text incl. CJK window titles renders correctly |
| Components | `Button` (primary), flex layout, theme colours used without issues |
| Async integration | A tokio runtime on a background thread pushes updates through `tokio::sync::mpsc`; a GPUI `cx.spawn` task awaits the receiver and calls `entity.update(..)` + `cx.notify()` → UI updates at 2 Hz verified through our own screen-share pipeline (the window was captured with WGC while occluded and viewed in the browser) |
| Integration with `ss-core` | `list_windows()` / `list_monitors()` used directly from the GPUI view |

Gate decision: **keep GPUI (gpui-kit pinned to an exact version)**. Mitigations for API churn:
the GUI is a thin layer over `ss_core::Sharer` + `SharerEvent`; upgrading gpui-kit only touches `crates/ss-app`.
The egui fallback was not needed.
