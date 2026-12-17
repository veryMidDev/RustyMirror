//! Phase 2 encode-for-text spike: record identical 2400x1080 captures from
//! the virtual display and run the lossless codec matrix over them.
//!
//! `encode_bench record --workload <static-editor|terminal|scroll|fullscreen>
//!    --frames N --out DIR [--output N] [--script PATH] [--max-secs S]`
//! records PNG frames from a DXGI output while `scripts/phase2-workloads.ps1`
//! draws the workload on it.
//!
//! `encode_bench bench --dir DIR --workload NAME --csv FILE`
//! encodes the recorded frames with every codec via the ffmpeg CLI, decodes
//! the result back to rgb24, diffs against the source frames, and measures
//! the dirty-rect PNG region codec. Spike code: not production.

#![allow(unsafe_code)]

use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

type R<T> = Result<T, Box<dyn std::error::Error>>;

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .and_then(|i| a.get(i + 1).cloned())
}

fn main() -> R<()> {
    match arg("--cmd").as_deref() {
        Some("record") => record(),
        None | Some("bench") => bench(),
        Some(other) => Err(format!("unknown --cmd {other}").into()),
    }
}

struct Codec {
    id: &'static str,
    args: &'static [&'static str],
    note: &'static str,
}

const CODECS: &[Codec] = &[
    Codec {
        id: "h264_444_nvenc_gbrp",
        args: &[
            "-c:v",
            "h264_nvenc",
            "-pix_fmt",
            "gbrp",
            "-preset",
            "p1",
            "-tune",
            "lossless",
            "-rc",
            "constqp",
            "-qp",
            "0",
        ],
        note: "H.264 High 4:4:4 Predictive lossless, NVENC RGB (gbrp)",
    },
    Codec {
        id: "hevc_444_nvenc_gbrp",
        args: &[
            "-c:v",
            "hevc_nvenc",
            "-pix_fmt",
            "gbrp",
            "-preset",
            "p1",
            "-tune",
            "lossless",
            "-rc",
            "constqp",
            "-qp",
            "0",
        ],
        note: "HEVC Rext 4:4:4 lossless, NVENC RGB (gbrp)",
    },
    Codec {
        id: "h264_444_x264rgb_cpu",
        args: &["-c:v", "libx264rgb", "-preset", "medium", "-qp", "0"],
        note: "H.264 High 4:4:4 Predictive lossless, x264rgb CPU",
    },
    Codec {
        id: "hevc_444_x265_gbrp_cpu",
        args: &[
            "-c:v",
            "libx265",
            "-pix_fmt",
            "gbrp",
            "-preset",
            "medium",
            "-x265-params",
            "lossless=1:log-level=error",
        ],
        note: "HEVC Rext 4:4:4 lossless, x265 CPU",
    },
    Codec {
        id: "av1_444_aom_gbrp_cpu",
        args: &[
            "-c:v",
            "libaom-av1",
            "-pix_fmt",
            "gbrp",
            "-crf",
            "0",
            "-b:v",
            "0",
            "-cpu-used",
            "8",
            "-row-mt",
            "1",
        ],
        note: "AV1 High 4:4:4 lossless, libaom CPU",
    },
    Codec {
        id: "ffv1_bgr0_cpu",
        args: &["-c:v", "ffv1", "-level", "3", "-pix_fmt", "bgr0"],
        note: "FFV1 bgr0 lossless, CPU",
    },
    Codec {
        id: "h264_420_nvenc_lossless",
        args: &[
            "-c:v",
            "h264_nvenc",
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "p1",
            "-tune",
            "lossless",
            "-rc",
            "constqp",
            "-qp",
            "0",
        ],
        note: "H.264 4:2:0 lossless, NVENC (expected legibility fail)",
    },
    Codec {
        id: "hevc_420_nvenc_lossless",
        args: &[
            "-c:v",
            "hevc_nvenc",
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "p1",
            "-tune",
            "lossless",
            "-rc",
            "constqp",
            "-qp",
            "0",
        ],
        note: "HEVC 4:2:0 lossless, NVENC (expected legibility fail)",
    },
];

// ---------------------------------------------------------------- record ---

struct Capture {
    w: usize,
    h: usize,
    frames: Vec<Vec<u8>>,
}

fn record() -> R<()> {
    let out_idx: u32 = arg("--output").map_or(1, |v| v.parse().unwrap_or(1));
    let want: usize = arg("--frames").map_or(60, |v| v.parse().unwrap_or(60));
    let max_secs: u64 = arg("--max-secs").map_or(30, |v| v.parse().unwrap_or(30));
    let out_dir = arg("--out").unwrap_or_else(|| "target/p2/frames".into());
    let workload = arg("--workload").unwrap_or_else(|| "scroll".into());
    let script = arg("--script").unwrap_or_else(|| "scripts/phase2-workloads.ps1".into());
    fs::create_dir_all(&out_dir)?;

    let mut child = Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script,
            "-Mode",
            &workload,
            "-Seconds",
            &(max_secs + 15).to_string(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::sleep(Duration::from_millis(1800));
    let cap = capture_frames(out_idx, want, max_secs);
    let _ = child.kill();
    let _ = child.wait();
    let Capture { w, h, frames } = cap?;
    for (i, f) in frames.iter().enumerate() {
        let p = format!("{out_dir}/frame_{i:04}.png");
        let file = std::io::BufWriter::new(fs::File::create(&p)?);
        let mut enc = png::Encoder::new(file, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(f)?;
    }
    println!(
        "recorded {} frame(s) {w}x{h} from output #{out_idx} ({workload}) into {out_dir}",
        frames.len()
    );
    if frames.is_empty() {
        return Err("no frames captured".into());
    }
    if frames.len() < want {
        println!(
            "note: only {} of {want} frames within {max_secs}s",
            frames.len()
        );
    }
    Ok(())
}

fn capture_frames(out_idx: u32, want: usize, max_secs: u64) -> R<Capture> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let (mut found, mut n) = (None, 0u32);
        let mut ai = 0;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            let mut oi = 0;
            while let Ok(output) = adapter.EnumOutputs(oi) {
                let d = output.GetDesc()?;
                if n == out_idx {
                    found = Some((adapter.clone(), output, d));
                }
                n += 1;
                oi += 1;
            }
            ai += 1;
        }
        let (adapter, output, desc) = found.ok_or("no such output")?;
        let name = String::from_utf16_lossy(&desc.DeviceName);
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
        let dm = dupl.GetDesc().ModeDesc;
        let (w, h) = (dm.Width as usize, dm.Height as usize);
        println!(
            "capturing output #{out_idx} {} {w}x{h} ({})",
            name.trim_end_matches('\0'),
            dm.RefreshRate.Numerator / dm.RefreshRate.Denominator.max(1)
        );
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

        let start = Instant::now();
        let mut frames: Vec<Vec<u8>> = Vec::with_capacity(want);
        while frames.len() < want && start.elapsed() < Duration::from_secs(max_secs) {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res = None;
            match dupl.AcquireNextFrame(100, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                Err(e) => return Err(e.into()),
            }
            if info.LastPresentTime == 0 {
                dupl.ReleaseFrame()?;
                continue;
            }
            let tex: ID3D11Texture2D = res.ok_or("no resource")?.cast()?;
            ctx.CopyResource(&staging, &tex);
            dupl.ReleaseFrame()?;
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let pitch = map.RowPitch as usize;
            let mut rgb = vec![0u8; w * h * 3];
            for y in 0..h {
                let src =
                    std::slice::from_raw_parts((map.pData as *const u8).add(y * pitch), w * 4);
                let dst = &mut rgb[y * w * 3..(y + 1) * w * 3];
                for x in 0..w {
                    dst[x * 3] = src[x * 4 + 2];
                    dst[x * 3 + 1] = src[x * 4 + 1];
                    dst[x * 3 + 2] = src[x * 4];
                }
            }
            ctx.Unmap(&staging, 0);
            frames.push(rgb);
        }
        Ok(Capture { w, h, frames })
    }
}

// ----------------------------------------------------------------- bench ---

fn bench() -> R<()> {
    let dir = arg("--dir").ok_or("--dir required")?;
    let label = arg("--workload").unwrap_or_else(|| "workload".into());
    let csv = arg("--csv").unwrap_or_else(|| "target/p2/results.csv".into());
    let (w, h, frames) = load_frames(Path::new(&dir))?;
    let n = frames.len();
    println!("== {label}: {n} frames {w}x{h} from {dir} ==");
    let enc_dir = PathBuf::from("target/p2/enc").join(&label);
    fs::create_dir_all(&enc_dir)?;
    let new_csv = !Path::new(&csv).exists();
    let mut csv_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&csv)?;
    if new_csv {
        writeln!(
            csv_file,
            "workload,codec,frames,bytes_per_frame,enc_ms_per_frame,dec_ms_per_frame,enc_steady_ms,dec_steady_ms,enc_cpu_pct,dec_cpu_pct,exact,diff_px_pct,max_abs,mean_abs_on_diff,shaped_mean_err,shaped_max,note"
        )?;
    }

    for c in CODECS {
        let out_file = enc_dir.join(format!("{}.mkv", c.id));
        match run_codec(c.id, c.args, &frames, w, h, &out_file) {
            Ok(s) => {
                println!(
                    "  {:<26} {:>8.0} B/f  enc {:>5.1} (ss {:>5.1}) ms {:>4.0}%cpu  dec {:>5.1} (ss {:>5.1}) ms {:>4.0}%cpu  exact={} diffPx={:.3}% maxAbs={} meanDiff={:.2} shapedMean={:.2} shapedMax={}  ({})",
                    c.id,
                    s.bytes as f64 / n as f64,
                    s.enc_ms_per_frame,
                    s.enc_steady_ms,
                    s.enc_cpu_pct,
                    s.dec_ms_per_frame,
                    s.dec_steady_ms,
                    s.dec_cpu_pct,
                    s.exact,
                    s.diff_px_pct,
                    s.max_abs,
                    s.mean_abs_on_diff,
                    s.shaped_mean_err,
                    s.shaped_max,
                    c.note
                );
                writeln!(
                    csv_file,
                    "{label},{},{n},{:.0},{:.2},{:.2},{:.2},{:.2},{:.0},{:.0},{},{:.4},{},{:.3},{:.3},{},\"{}\"",
                    c.id,
                    s.bytes as f64 / n as f64,
                    s.enc_ms_per_frame,
                    s.dec_ms_per_frame,
                    s.enc_steady_ms,
                    s.dec_steady_ms,
                    s.enc_cpu_pct,
                    s.dec_cpu_pct,
                    s.exact,
                    s.diff_px_pct,
                    s.max_abs,
                    s.mean_abs_on_diff,
                    s.shaped_mean_err,
                    s.shaped_max,
                    c.note
                )?;
            }
            Err(e) => {
                let msg = format!("{e}").replace('"', "'");
                println!("  {:<26} FAIL: {msg}", c.id);
                writeln!(
                    csv_file,
                    "{label},{},{n},,,,,,,,,,,,,,,\"FAIL: {msg}\"",
                    c.id
                )?;
            }
        }
    }

    let dump_rects = arg("--dump-rects").map(PathBuf::from);
    for (rid, comp) in [
        ("region_png", png::Compression::Balanced),
        ("region_png_fast", png::Compression::Fastest),
    ] {
        let dump = match (rid, dump_rects.as_deref()) {
            ("region_png", Some(d)) => Some(d.to_path_buf()),
            ("region_png_fast", Some(d)) => Some(d.with_file_name(format!(
                "{}_fast",
                d.file_name().unwrap_or_default().to_string_lossy()
            ))),
            _ => None,
        };
        let rs = run_region(&frames, w, h, comp, dump.as_deref())?;
        println!(
            "  {:<26} {:>8.0} B/f  enc {:>6.1} ms  (keyframe {} B, rects/frame {:.2}; full-frame PNG {:.0} B/f, {:.1} ms/f)",
            rid,
            rs.bytes as f64 / n as f64,
            rs.ms_per_frame,
            rs.keyframe_bytes,
            rs.rects as f64 / n as f64,
            rs.full_bytes as f64 / n as f64,
            rs.full_ms_per_frame
        );
        writeln!(
            csv_file,
            "{label},{rid},{n},{:.0},{:.2},0,{:.2},0,true,0,0,0,0,0,0,0,\"dirty-rect PNG; keyframe {} B; {:.2} rects/frame; full-frame PNG {:.0} B/f {:.1} ms/f\"",
            rs.bytes as f64 / n as f64,
            rs.ms_per_frame,
            rs.ms_per_frame,
            rs.keyframe_bytes,
            rs.rects as f64 / n as f64,
            rs.full_bytes as f64 / n as f64,
            rs.full_ms_per_frame
        )?;
    }
    Ok(())
}

fn load_frames(dir: &Path) -> R<(usize, usize, Vec<Vec<u8>>)> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("png"))
        .collect();
    paths.sort();
    let (mut w, mut h) = (0usize, 0usize);
    let mut frames = Vec::new();
    for p in paths {
        let f = fs::File::open(&p)?;
        let mut dec = png::Decoder::new(BufReader::new(f));
        dec.set_transformations(png::Transformations::IDENTITY);
        let mut reader = dec.read_info()?;
        let mut buf = vec![0u8; reader.output_buffer_size().ok_or("png size")?];
        let info = reader.next_frame(&mut buf)?;
        if info.color_type != png::ColorType::Rgb || info.bit_depth != png::BitDepth::Eight {
            return Err(format!("unexpected png format in {}", p.display()).into());
        }
        if w == 0 {
            w = info.width as usize;
            h = info.height as usize;
        }
        buf.truncate(w * h * 3);
        frames.push(buf);
    }
    if frames.is_empty() {
        return Err("no frames".into());
    }
    Ok((w, h, frames))
}

struct RunStats {
    bytes: u64,
    enc_ms_per_frame: f64,
    dec_ms_per_frame: f64,
    enc_steady_ms: f64,
    dec_steady_ms: f64,
    enc_cpu_pct: f64,
    dec_cpu_pct: f64,
    exact: bool,
    diff_px_pct: f64,
    max_abs: i32,
    mean_abs_on_diff: f64,
    shaped_mean_err: f64,
    shaped_max: i32,
}

fn ffmpeg_err(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .replace(['\r', '\n'], " ")
        .chars()
        .take(240)
        .collect()
}

fn run_codec(
    id: &str,
    codec_args: &[&str],
    frames: &[Vec<u8>],
    w: usize,
    h: usize,
    out_file: &Path,
) -> R<RunStats> {
    let frame_bytes = w * h * 3;
    let n = frames.len();
    let out_s = out_file.to_string_lossy().to_string();
    let err_path = out_file.with_extension("enc.err");
    let err_file = fs::File::create(&err_path)?;

    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "info",
        "-benchmark",
        "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-s",
        &format!("{w}x{h}"),
        "-r",
        "60",
        "-i",
        "pipe:0",
    ])
    .args(codec_args)
    .args(["-an", &out_s])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::from(err_file));

    let t0 = Instant::now();
    let mut child = cmd.spawn()?;
    {
        let stdin = child.stdin.as_mut().ok_or("no stdin")?;
        for f in frames {
            if let Err(e) = stdin.write_all(f) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{id}: stdin write: {e}; {}", ffmpeg_err(&err_path)).into());
            }
        }
    }
    drop(child.stdin.take());
    let status = child.wait()?;
    let enc_el = t0.elapsed();
    if !status.success() {
        return Err(format!("ffmpeg exit {status}: {}", ffmpeg_err(&err_path)).into());
    }
    let bytes = fs::metadata(out_file)?.len();
    let enc_cpu_pct = parse_bench_cpu(&fs::read_to_string(&err_path).unwrap_or_default());

    // Decode back to rgb24 and diff against the source frames.
    let dec_err_path = out_file.with_extension("dec.err");
    let dec_err_file = fs::File::create(&dec_err_path)?;
    let mut dec = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "info",
            "-benchmark",
            "-i",
            &out_s,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::from(dec_err_file))
        .spawn()?;
    let t1 = Instant::now();
    let mut stdout = dec.stdout.take().ok_or("no stdout")?;
    let mut buf = vec![0u8; frame_bytes];
    let (mut compared, mut total_px) = (0usize, 0u64);
    let (mut diff_px, mut sum_abs) = (0u64, 0u64);
    let (mut max_abs, mut shaped_px, mut shaped_sum, mut shaped_max) = (0i32, 0u64, 0u64, 0i32);
    for src in frames {
        let mut got = 0usize;
        while got < frame_bytes {
            let k = stdout.read(&mut buf[got..])?;
            if k == 0 {
                break;
            }
            got += k;
        }
        if got < frame_bytes {
            break;
        }
        compared += 1;
        total_px += (w * h) as u64;
        for (a, b) in src
            .as_chunks::<3>()
            .0
            .iter()
            .zip(buf.as_chunks::<3>().0.iter())
        {
            let dr = (a[0] as i32 - b[0] as i32).abs();
            let dg = (a[1] as i32 - b[1] as i32).abs();
            let db = (a[2] as i32 - b[2] as i32).abs();
            let d = dr.max(dg).max(db);
            if d > 0 {
                diff_px += 1;
                sum_abs += (dr + dg + db) as u64;
                max_abs = max_abs.max(d);
            }
            let (mx, mn) = (
                a[0].max(a[1]).max(a[2]) as i32,
                a[0].min(a[1]).min(a[2]) as i32,
            );
            if mx - mn > 24 {
                shaped_px += 1;
                shaped_sum += (dr + dg + db) as u64;
                shaped_max = shaped_max.max(d);
            }
        }
    }
    let status = dec.wait()?;
    let dec_el = t1.elapsed();
    if !status.success() {
        return Err(format!("decode exit {status}: {}", ffmpeg_err(&dec_err_path)).into());
    }
    let dec_cpu_pct = parse_bench_cpu(&fs::read_to_string(&dec_err_path).unwrap_or_default());
    let exact = compared == n && diff_px == 0;

    // One-frame init cost: same codec args on a single frame, to separate
    // ffmpeg process + codec init from steady-state per-frame cost.
    let init_file = out_file.with_file_name(format!("{id}_init.mkv"));
    let (init_enc_ms, init_dec_ms) = measure_init(codec_args, &frames[0], w, h, &init_file)?;
    let total_enc_ms = enc_el.as_secs_f64() * 1000.0;
    let total_dec_ms = dec_el.as_secs_f64() * 1000.0;
    let (enc_steady_ms, dec_steady_ms) = if n > 1 {
        (
            ((total_enc_ms - init_enc_ms) / (n - 1) as f64).max(0.0),
            ((total_dec_ms - init_dec_ms) / (n - 1) as f64).max(0.0),
        )
    } else {
        (total_enc_ms, total_dec_ms)
    };

    Ok(RunStats {
        bytes,
        enc_ms_per_frame: total_enc_ms / n as f64,
        dec_ms_per_frame: total_dec_ms / n as f64,
        enc_steady_ms,
        dec_steady_ms,
        enc_cpu_pct,
        dec_cpu_pct,
        exact,
        diff_px_pct: 100.0 * diff_px as f64 / total_px.max(1) as f64,
        max_abs,
        mean_abs_on_diff: if diff_px > 0 {
            sum_abs as f64 / (diff_px * 3) as f64
        } else {
            0.0
        },
        shaped_mean_err: if shaped_px > 0 {
            shaped_sum as f64 / (shaped_px * 3) as f64
        } else {
            0.0
        },
        shaped_max,
    })
}

/// Parse ffmpeg's `-benchmark` line: `bench: utime=..s stime=..s rtime=..s`.
/// Returns process CPU time as % of one core (100 = one core busy).
fn parse_bench_cpu(text: &str) -> f64 {
    let Some(line) = text.lines().rev().find(|l| l.contains("bench: utime=")) else {
        return 0.0;
    };
    let val = |key: &str| -> Option<f64> {
        let start = line.find(key)? + key.len();
        let rest = &line[start..];
        let end = rest.find('s')?;
        rest[..end].parse().ok()
    };
    match (val("utime="), val("stime="), val("rtime=")) {
        (Some(u), Some(s), Some(r)) if r > 0.0 => (u + s) / r * 100.0,
        _ => 0.0,
    }
}

fn measure_init(
    codec_args: &[&str],
    frame: &[u8],
    w: usize,
    h: usize,
    out_file: &Path,
) -> R<(f64, f64)> {
    let out_s = out_file.to_string_lossy().to_string();
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-s",
        &format!("{w}x{h}"),
        "-r",
        "60",
        "-i",
        "pipe:0",
    ])
    .args(codec_args)
    .args(["-an", &out_s])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    let t0 = Instant::now();
    let mut child = cmd.spawn()?;
    {
        let stdin = child.stdin.as_mut().ok_or("no stdin")?;
        stdin.write_all(frame)?;
    }
    drop(child.stdin.take());
    let status = child.wait()?;
    let enc_ms = t0.elapsed().as_secs_f64() * 1000.0;
    if !status.success() {
        return Err("init encode failed".into());
    }
    let t1 = Instant::now();
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            &out_s,
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    let dec_ms = t1.elapsed().as_secs_f64() * 1000.0;
    if !status.success() {
        return Err("init decode failed".into());
    }
    Ok((enc_ms, dec_ms))
}

// ---------------------------------------------------------- region codec ---

struct RegionStats {
    bytes: u64,
    ms_per_frame: f64,
    keyframe_bytes: u64,
    rects: u64,
    full_bytes: u64,
    full_ms_per_frame: f64,
}

fn encode_png_rgb(rgb: &[u8], w: u32, h: u32, comp: png::Compression) -> R<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(comp);
        let mut writer = enc.write_header()?;
        writer.write_image_data(rgb)?;
        writer.finish()?;
    }
    Ok(out)
}

#[derive(Clone, Copy)]
struct TileRect {
    tx0: usize,
    tx1: usize,
    ty0: usize,
    ty1: usize,
}

fn diff_rects(prev: &[u8], cur: &[u8], w: usize, h: usize) -> Vec<(usize, usize, usize, usize)> {
    const T: usize = 32;
    let cols = w.div_ceil(T);
    let rows = h.div_ceil(T);
    let row_bytes = w * 3;
    let mut rects: Vec<TileRect> = Vec::new();
    let mut active: Vec<TileRect> = Vec::new();
    for ty in 0..rows {
        let y0 = ty * T;
        let y1 = (y0 + T).min(h);
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut tx = 0;
        while tx < cols {
            let x0 = tx * T;
            let x1 = (x0 + T).min(w);
            let mut changed = false;
            'tile: for y in y0..y1 {
                let row = y * row_bytes;
                if prev[row + x0 * 3..row + x1 * 3] != cur[row + x0 * 3..row + x1 * 3] {
                    changed = true;
                    break 'tile;
                }
            }
            if changed {
                let start = tx;
                while tx + 1 < cols {
                    let nx0 = (tx + 1) * T;
                    let nx1 = (nx0 + T).min(w);
                    let mut nch = false;
                    'tile2: for y in y0..y1 {
                        let row = y * row_bytes;
                        if prev[row + nx0 * 3..row + nx1 * 3] != cur[row + nx0 * 3..row + nx1 * 3] {
                            nch = true;
                            break 'tile2;
                        }
                    }
                    if !nch {
                        break;
                    }
                    tx += 1;
                }
                runs.push((start, tx + 1));
            }
            tx += 1;
        }
        let mut next: Vec<TileRect> = Vec::new();
        for (rx0, rx1) in runs {
            if let Some(pos) = active
                .iter()
                .position(|r| r.tx0 == rx0 && r.tx1 == rx1 && r.ty1 == ty)
            {
                let mut r = active.remove(pos);
                r.ty1 = ty + 1;
                next.push(r);
            } else {
                next.push(TileRect {
                    tx0: rx0,
                    tx1: rx1,
                    ty0: ty,
                    ty1: ty + 1,
                });
            }
        }
        rects.append(&mut active);
        active = next;
    }
    rects.append(&mut active);
    rects
        .into_iter()
        .map(|r| {
            let x0 = r.tx0 * T;
            let y0 = r.ty0 * T;
            let x1 = (r.tx1 * T).min(w);
            let y1 = (r.ty1 * T).min(h);
            (x0, y0, x1 - x0, y1 - y0)
        })
        .collect()
}

fn run_region(
    frames: &[Vec<u8>],
    w: usize,
    h: usize,
    comp: png::Compression,
    dump_rects: Option<&Path>,
) -> R<RegionStats> {
    let n = frames.len();
    let mut total_bytes = 0u64;
    let mut keyframe_bytes = 0u64;
    let mut rects_total = 0u64;
    let mut enc_time = Duration::ZERO;
    let mut full_bytes = 0u64;
    let mut full_time = Duration::ZERO;
    let mut prev = vec![0u8; w * h * 3];
    for (i, f) in frames.iter().enumerate() {
        let t0 = Instant::now();
        let full = encode_png_rgb(f, w as u32, h as u32, comp)?;
        full_time += t0.elapsed();
        full_bytes += full.len() as u64;
        if i == 0 {
            let t0 = Instant::now();
            let kf = encode_png_rgb(f, w as u32, h as u32, comp)?;
            enc_time += t0.elapsed();
            keyframe_bytes = kf.len() as u64;
            total_bytes += keyframe_bytes;
            prev.copy_from_slice(f);
            continue;
        }
        let t0 = Instant::now();
        let rects = diff_rects(&prev, f, w, h);
        let mut recon = prev.clone();
        if let Some(dir) = dump_rects
            && i == 1
        {
            fs::create_dir_all(dir)?;
            fs::write(dir.join("count.txt"), format!("{}\n", rects.len()))?;
        }
        for (ri, &(x, y, rw, rh)) in rects.iter().enumerate() {
            let mut crop = Vec::with_capacity(rw * rh * 3);
            for yy in y..y + rh {
                let off = (yy * w + x) * 3;
                crop.extend_from_slice(&f[off..off + rw * 3]);
            }
            let png = encode_png_rgb(&crop, rw as u32, rh as u32, comp)?;
            if let Some(dir) = dump_rects
                && i == 1
            {
                fs::write(dir.join(format!("r{ri:03}.png")), &png)?;
            }
            total_bytes += png.len() as u64;
            for yy in y..y + rh {
                let off = (yy * w + x) * 3;
                recon[off..off + rw * 3].copy_from_slice(&f[off..off + rw * 3]);
            }
        }
        enc_time += t0.elapsed();
        if recon != *f {
            return Err("region reconstruction mismatch".into());
        }
        rects_total += rects.len() as u64;
        prev.copy_from_slice(&recon);
    }
    Ok(RegionStats {
        bytes: total_bytes,
        ms_per_frame: enc_time.as_secs_f64() * 1000.0 / n as f64,
        keyframe_bytes,
        rects: rects_total,
        full_bytes,
        full_ms_per_frame: full_time.as_secs_f64() * 1000.0 / n as f64,
    })
}
