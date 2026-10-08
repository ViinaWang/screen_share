//! D3D11 device shared by capture (WGC), colour conversion (video processor) and the
//! hardware encoder (Media Foundation). One device = zero-copy between all stages.

use anyhow::{Context, Result, bail};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
use windows::core::Interface;

#[derive(Clone)]
pub struct D3D {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub winrt_device: IDirect3DDevice,
    pub adapter_luid: LUID,
    pub adapter_name: String,
    pub vendor_id: u32,
}

// The device is created with multithread protection enabled, so the COM pointers may be used
// from the capture/encoder threads.
unsafe impl Send for D3D {}
unsafe impl Sync for D3D {}

const VENDOR_INTEL: u32 = 0x8086;
const VENDOR_NVIDIA: u32 = 0x10DE;
const VENDOR_AMD: u32 = 0x1002;

/// Picks the first real GPU in DXGI enumeration order (adapter 0 drives the primary output),
/// skipping software/virtual adapters (e.g. "Microsoft Basic Render Driver", virtual displays).
fn pick_adapter(factory: &IDXGIFactory1) -> Result<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)> {
    let mut fallback = None;
    let mut i = 0;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(i) } {
            Ok(a) => a,
            Err(_) => break,
        };
        i += 1;
        let desc = unsafe { adapter.GetDesc1()? };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        if matches!(desc.VendorId, VENDOR_INTEL | VENDOR_NVIDIA | VENDOR_AMD) {
            return Ok((adapter, desc));
        }
        if fallback.is_none() {
            fallback = Some((adapter, desc));
        }
    }
    fallback.context("no hardware DXGI adapter found")
}

impl D3D {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let (adapter, desc) = pick_adapter(&factory)?;
            let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_string();

            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .context("D3D11CreateDevice")?;
            let (Some(device), Some(context)) = (device, context) else { bail!("D3D11CreateDevice returned null") };

            let mt: ID3D11Multithread = device.cast()?;
            let _ = mt.SetMultithreadProtected(true);

            let dxgi: IDXGIDevice = device.cast()?;
            let insp = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?;
            let winrt_device: IDirect3DDevice = insp.cast()?;

            tracing::info!(adapter = %name, vendor = format!("{:#06x}", desc.VendorId), "D3D11 device created");
            Ok(Self {
                device,
                context,
                winrt_device,
                adapter_luid: desc.AdapterLuid,
                adapter_name: name,
                vendor_id: desc.VendorId,
            })
        }
    }

    pub fn create_texture(
        &self,
        width: u32,
        height: u32,
        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
        bind: D3D11_BIND_FLAG,
        usage: D3D11_USAGE,
        cpu: D3D11_CPU_ACCESS_FLAG,
    ) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage,
            BindFlags: bind.0 as u32,
            CPUAccessFlags: cpu.0 as u32,
            MiscFlags: 0,
        };
        let mut tex = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut tex))? };
        tex.context("CreateTexture2D returned null")
    }
}
