//! DXGI Output Duplication capture thread (Windows only).
//!
//! This is the only host module that needs `unsafe` Win32/COM calls. It
//! captures the newest desktop image from the selected output, converts
//! BGRA → RGB24 once, and publishes the latest snapshot through a
//! single-slot `watch` channel (so slow consumers coalesce and drop stale
//! captures rather than queueing them).
//!
//! `DXGI_ERROR_ACCESS_LOST` (mode/resolution change, driver reset, lock
//! screen, adapter restart) tears down the duplication and recreates it in
//! a retry loop; the new snapshot carries the new resolution and the
//! session layer automatically switches to a keyframe.

#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::watch;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use crate::encode::Snapshot;

/// List attached DXGI outputs as `(index, device name, width, height)` in
/// the same enumeration order [`spawn_capture_thread`] uses.
pub fn list_outputs() -> Result<Vec<(u32, String, u32, u32)>, String> {
    unsafe {
        let factory: IDXGIFactory1 =
            CreateDXGIFactory1().map_err(|e| format!("CreateDXGIFactory1: {e}"))?;
        let mut out = Vec::new();
        let mut ai = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            let mut oi = 0u32;
            while let Ok(output) = adapter.EnumOutputs(oi) {
                let desc = output.GetDesc().map_err(|e| format!("GetDesc: {e}"))?;
                let name = String::from_utf16_lossy(&desc.DeviceName)
                    .trim_end_matches('\0')
                    .to_string();
                let rc = desc.DesktopCoordinates;
                let index = out.len() as u32;
                out.push((
                    index,
                    name,
                    (rc.right - rc.left) as u32,
                    (rc.bottom - rc.top) as u32,
                ));
                oi += 1;
            }
            ai += 1;
        }
        Ok(out)
    }
}

/// Spawn the capture thread for output `output_index` (enumeration order
/// across adapters, 0-based).
pub fn spawn_capture_thread(
    output_index: u32,
    tx: watch::Sender<Option<Arc<Snapshot>>>,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("rm-capture".into())
        .spawn(move || capture_thread(output_index, tx, stop))
        .expect("spawn capture thread")
}

fn capture_thread(
    output_index: u32,
    tx: watch::Sender<Option<Arc<Snapshot>>>,
    stop: Arc<AtomicBool>,
) {
    let mut capture_seq = 0u64;
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let mut device = match CaptureDevice::open(output_index) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("[capture] open output #{output_index} failed: {e}");
                sleep_interruptible(&stop, Duration::from_millis(500));
                continue;
            }
        };
        eprintln!(
            "[capture] capturing output #{} '{}' {}x{}",
            output_index, device.name, device.width, device.height
        );
        let mut emitted = false;
        loop {
            if stop.load(Ordering::Acquire) {
                break;
            }
            match device.acquire(emitted) {
                Ok(Some(mut snapshot)) => {
                    capture_seq += 1;
                    snapshot.capture_seq = capture_seq;
                    emitted = true;
                    // Coalesce: only the newest snapshot remains visible.
                    tx.send_replace(Some(Arc::new(snapshot)));
                }
                Ok(None) => {}
                Err(e) => {
                    eprintln!("[capture] duplication lost: {e}; recreating");
                    break;
                }
            }
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        drop(device);
        sleep_interruptible(&stop, Duration::from_millis(250));
    }
    eprintln!("[capture] stopped");
}

fn sleep_interruptible(stop: &AtomicBool, total: Duration) {
    let step = Duration::from_millis(20);
    let mut slept = Duration::ZERO;
    while slept < total && !stop.load(Ordering::Acquire) {
        let chunk = step.min(total - slept);
        std::thread::sleep(chunk);
        slept += chunk;
    }
}

struct CaptureDevice {
    _adapter: IDXGIAdapter1,
    _output: IDXGIOutput,
    ctx: ID3D11DeviceContext,
    dupl: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    width: usize,
    height: usize,
    name: String,
}

impl CaptureDevice {
    fn open(output_index: u32) -> Result<Self, String> {
        Self::open_inner(output_index)
    }

    fn open_inner(output_index: u32) -> Result<Self, String> {
        unsafe {
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().map_err(|e| format!("CreateDXGIFactory1: {e}"))?;
            let mut found: Option<(IDXGIAdapter1, IDXGIOutput, String)> = None;
            let mut n = 0u32;
            let mut ai = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(ai) {
                let mut oi = 0u32;
                while let Ok(output) = adapter.EnumOutputs(oi) {
                    let desc = output
                        .GetDesc()
                        .map_err(|e| format!("GetDesc output #{n}: {e}"))?;
                    let name = String::from_utf16_lossy(&desc.DeviceName)
                        .trim_end_matches('\0')
                        .to_string();
                    if n == output_index {
                        found = Some((adapter.clone(), output, name));
                    }
                    n += 1;
                    oi += 1;
                }
                ai += 1;
            }
            let (adapter, output, name) =
                found.ok_or_else(|| format!("no output #{output_index} (found {n} outputs)"))?;
            let output1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| format!("query IDXGIOutput1: {e}"))?;
            let mut dev: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
            .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
            let dev = dev.ok_or("D3D11CreateDevice returned no device")?;
            let ctx = ctx.ok_or("D3D11CreateDevice returned no context")?;
            let dupl = output1.DuplicateOutput(&dev).map_err(|e| {
                format!("DuplicateOutput (ACCESS_LOST/NOT_CURRENTLY_AVAILABLE?): {e}")
            })?;
            let mode = dupl.GetDesc().ModeDesc;
            let width = mode.Width as usize;
            let height = mode.Height as usize;
            if width == 0 || height == 0 {
                return Err("duplication mode has zero dimensions".into());
            }
            let sd = D3D11_TEXTURE2D_DESC {
                Width: width as u32,
                Height: height as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(&sd, None, Some(&mut staging))
                .map_err(|e| format!("CreateTexture2D staging: {e}"))?;
            let staging = staging.ok_or("CreateTexture2D returned no texture")?;
            Ok(Self {
                _adapter: adapter,
                _output: output,
                ctx,
                dupl,
                staging,
                width,
                height,
                name,
            })
        }
    }

    /// Acquire one frame. `Ok(None)` is a timeout or a mouse-only update.
    /// Any other error signals the caller to recreate the duplication.
    fn acquire(&mut self, emitted_any: bool) -> Result<Option<Snapshot>, String> {
        self.acquire_inner(emitted_any)
    }

    fn acquire_inner(&mut self, emitted_any: bool) -> Result<Option<Snapshot>, String> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res = None;
            match self.dupl.AcquireNextFrame(100, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                Err(e) => return Err(format!("AcquireNextFrame: {e:?}")),
            }
            // Mouse-only updates carry no new desktop image (except the very
            // first frame, which gives us the initial static screen).
            if info.LastPresentTime == 0 && emitted_any {
                let _ = self.dupl.ReleaseFrame();
                return Ok(None);
            }
            let Some(resource) = res else {
                let _ = self.dupl.ReleaseFrame();
                return Err("AcquireNextFrame returned no resource".into());
            };
            let tex: ID3D11Texture2D = match resource.cast() {
                Ok(t) => t,
                Err(e) => {
                    let _ = self.dupl.ReleaseFrame();
                    return Err(format!("cast desktop texture: {e}"));
                }
            };
            self.ctx.CopyResource(&self.staging, &tex);
            self.dupl
                .ReleaseFrame()
                .map_err(|e| format!("ReleaseFrame: {e}"))?;
            self.read_staging().map(Some)
        }
    }

    fn read_staging(&mut self) -> Result<Snapshot, String> {
        unsafe {
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
                .map_err(|e| format!("Map staging: {e}"))?;
            let pitch = map.RowPitch as usize;
            let mut rgb = vec![0u8; self.width * self.height * 3];
            {
                let base = map.pData as *const u8;
                for y in 0..self.height {
                    let src = std::slice::from_raw_parts(base.add(y * pitch), self.width * 4);
                    let dst = &mut rgb[y * self.width * 3..(y + 1) * self.width * 3];
                    let src = src.as_chunks::<4>().0;
                    let dst = dst.as_chunks_mut::<3>().0;
                    for (s, d) in src.iter().zip(dst.iter_mut()) {
                        d[0] = s[2];
                        d[1] = s[1];
                        d[2] = s[0];
                    }
                }
            }
            self.ctx.Unmap(&self.staging, 0);
            let timestamp_us = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros() as u64;
            Ok(Snapshot {
                width: self.width as u32,
                height: self.height as u32,
                rgb,
                timestamp_us,
                capture_seq: 0,
            })
        }
    }
}
