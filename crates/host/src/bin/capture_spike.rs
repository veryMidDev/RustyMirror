//! Phase 1 capture spike: DXGI Output Duplication FPS + dirty-rect accuracy.
//!
//! `cargo run -p rustymirror-host --bin capture_spike -- [--output N] [--seconds S] [--out DIR]`
//!
//! Per acquired frame it copies the desktop image to a CPU staging texture,
//! diffs it against the previous frame, and compares the changed pixels with
//! the union of the reported dirty rects + move-rect destinations. Dumps the
//! first frame and a few later ones as PNG. Spike code: not production.

#![allow(unsafe_code)]

use std::time::{Duration, Instant};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

type R<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy)]
struct Rect {
    l: usize,
    t: usize,
    r: usize,
    b: usize,
}

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .and_then(|i| a.get(i + 1).cloned())
}

fn main() -> R<()> {
    let out_idx: u32 = arg("--output").map_or(0, |v| v.parse().unwrap_or(0));
    let secs: u64 = arg("--seconds").map_or(10, |v| v.parse().unwrap_or(10));
    let dir = arg("--out").unwrap_or_else(|| "target/capture".into());
    std::fs::create_dir_all(&dir)?;

    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        // Walk adapters to find the out_idx-th attached output overall.
        let (mut found, mut n) = (None, 0u32);
        let mut ai = 0;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            let mut oi = 0;
            while let Ok(output) = adapter.EnumOutputs(oi) {
                let d = output.GetDesc()?;
                let name = String::from_utf16_lossy(&d.DeviceName);
                let rc = d.DesktopCoordinates;
                println!(
                    "output #{n}: {} {}x{} attached={}",
                    name.trim_end_matches('\0'),
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                    d.AttachedToDesktop.as_bool()
                );
                if n == out_idx {
                    found = Some((adapter.clone(), output));
                }
                n += 1;
                oi += 1;
            }
            ai += 1;
        }
        if std::env::args().any(|x| x == "--list") {
            return Ok(());
        }
        let (adapter, output) = found.ok_or("no such output")?;
        let output1: IDXGIOutput1 = output.cast()?;

        let (mut dev, mut ctx) = (None, None);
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
        )?;
        let (dev, ctx) = (dev.ok_or("no device")?, ctx.ok_or("no ctx")?);
        let dupl = output1.DuplicateOutput(&dev)?;
        let desc = dupl.GetDesc();
        let (w, h) = (desc.ModeDesc.Width as usize, desc.ModeDesc.Height as usize);
        println!("capturing output #{out_idx}: {w}x{h} for {secs}s");

        let sd = D3D11_TEXTURE2D_DESC {
            Width: w as u32,
            Height: h as u32,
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
        let mut staging = None;
        dev.CreateTexture2D(&sd, None, Some(&mut staging))?;
        let staging: ID3D11Texture2D = staging.ok_or("no staging")?;

        let mut prev: Vec<u8> = Vec::new();
        let mut cur = vec![0u8; w * h * 4];
        let (mut frames, mut timeouts, mut dumped) = (0u64, 0u64, 0u32);
        let (mut changed_tot, mut missed_tot, mut covered_tot, mut rects_tot) =
            (0u64, 0u64, 0u64, 0u64);
        let (mut diff_frames, mut missed_frames) = (0u64, 0u64);
        let start = Instant::now();
        let mut meta: Vec<u8> = Vec::new();

        while start.elapsed() < Duration::from_secs(secs) {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res = None;
            match dupl.AcquireNextFrame(100, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    timeouts += 1;
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
            // Mouse-only updates carry no new desktop image.
            if info.LastPresentTime == 0 {
                dupl.ReleaseFrame()?;
                continue;
            }
            let tex: ID3D11Texture2D = res.ok_or("no resource")?.cast()?;

            // Reported regions (dest rects only; moves count as dirty at dest).
            let mut rects: Vec<Rect> = Vec::new();
            if info.TotalMetadataBufferSize > 0 {
                meta.resize(info.TotalMetadataBufferSize as usize, 0);
                let mut used = 0u32;
                dupl.GetFrameMoveRects(
                    meta.len() as u32,
                    meta.as_mut_ptr() as *mut DXGI_OUTDUPL_MOVE_RECT,
                    &mut used,
                )?;
                let nm = used as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>();
                let mv =
                    std::slice::from_raw_parts(meta.as_ptr() as *const DXGI_OUTDUPL_MOVE_RECT, nm);
                for m in mv {
                    rects.push(clip(m.DestinationRect, w, h));
                }
                let mut dm = vec![0u8; info.TotalMetadataBufferSize as usize];
                let mut used = 0u32;
                dupl.GetFrameDirtyRects(
                    dm.len() as u32,
                    dm.as_mut_ptr() as *mut windows::Win32::Foundation::RECT,
                    &mut used,
                )?;
                let nd = used as usize / size_of::<windows::Win32::Foundation::RECT>();
                let dr = std::slice::from_raw_parts(
                    dm.as_ptr() as *const windows::Win32::Foundation::RECT,
                    nd,
                );
                for r in dr {
                    rects.push(clip(*r, w, h));
                }
            }

            ctx.CopyResource(&staging, &tex);
            dupl.ReleaseFrame()?;
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let pitch = map.RowPitch as usize;
            for y in 0..h {
                let src =
                    std::slice::from_raw_parts((map.pData as *const u8).add(y * pitch), w * 4);
                cur[y * w * 4..(y + 1) * w * 4].copy_from_slice(src);
            }
            ctx.Unmap(&staging, 0);
            frames += 1;

            if !prev.is_empty() {
                // Coverage mask from reported rects.
                let mut mask = vec![false; w * h];
                for r in &rects {
                    for y in r.t..r.b {
                        mask[y * w + r.l..y * w + r.r].fill(true);
                    }
                }
                let (mut changed, mut missed) = (0u64, 0u64);
                for i in 0..w * h {
                    if cur[i * 4..i * 4 + 4] != prev[i * 4..i * 4 + 4] {
                        changed += 1;
                        if !mask[i] {
                            missed += 1;
                        }
                    }
                }
                let covered = mask.iter().filter(|&&m| m).count() as u64;
                changed_tot += changed;
                missed_tot += missed;
                covered_tot += covered;
                rects_tot += rects.len() as u64;
                if changed > 0 {
                    diff_frames += 1;
                }
                if missed > 0 {
                    missed_frames += 1;
                }
            }
            if frames == 1 || (frames % 60 == 0 && dumped < 5) {
                write_png(&format!("{dir}/frame_{frames:05}.png"), &cur, w, h)?;
                dumped += 1;
            }
            std::mem::swap(&mut prev, &mut cur);
            if cur.len() != w * h * 4 {
                cur = vec![0u8; w * h * 4];
            }
        }

        let el = start.elapsed().as_secs_f64();
        println!("--- results ---");
        println!(
            "frames acquired: {frames} in {el:.2}s = {:.1} fps (timeouts {timeouts})",
            frames as f64 / el
        );
        println!("frames with pixel change vs prev: {diff_frames}");
        println!("changed pixels total: {changed_tot}");
        println!(
            "changed but NOT in reported rects (missed): {missed_tot} in {missed_frames} frames"
        );
        println!(
            "reported-rect pixels total: {covered_tot} ({} rects)",
            rects_tot
        );
        if covered_tot > 0 {
            println!(
                "rect precision (changed ∩ rects ≈ changed-missed)/rects: {:.1}%",
                100.0 * (changed_tot - missed_tot) as f64 / covered_tot as f64
            );
        }
    }
    Ok(())
}

fn clip(r: windows::Win32::Foundation::RECT, w: usize, h: usize) -> Rect {
    let c = |v: i32, m: usize| (v.max(0) as usize).min(m);
    Rect {
        l: c(r.left, w),
        t: c(r.top, h),
        r: c(r.right, w),
        b: c(r.bottom, h),
    }
}

fn write_png(path: &str, bgra: &[u8], w: usize, h: usize) -> R<()> {
    let mut rgb = Vec::with_capacity(w * h * 3);
    for px in bgra.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(f, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgb)?;
    Ok(())
}
