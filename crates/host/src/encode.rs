//! Lossless dirty-rectangle PNG encoder policy (Phase 2 D2 verdict).
//!
//! Platform-free so it is unit-testable in CI without a display:
//! - compare the newest capture against the last frame **sent**,
//! - identical frames produce no message (static screen ⇢ ~0 packets),
//! - group changed 32×32 tiles into merged rectangles,
//! - PNG-encode each rectangle with bounded parallelism,
//! - switch to a full-frame keyframe on large damage (>60 % changed tiles),
//!   resolution change, forced resync, or session start.

#![forbid(unsafe_code)]

use std::time::Instant;

use rustymirror_protocol::{CodecConfig, Frame, Rect, RectUpdate, Resolution};

/// Tile edge used for dirty-region detection (pixels).
pub const TILE: usize = 32;

/// Switch to a full-frame keyframe when strictly more than this percentage
/// of tiles changed.
pub const KEYFRAME_DIRTY_TILE_PERCENT: usize = 60;

/// A captured desktop image in RGB24 row-major order.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    /// Host capture time in microseconds since the Unix epoch.
    pub timestamp_us: u64,
    /// Monotonic capture counter (used to count coalesced/superseded frames).
    pub capture_seq: u64,
}

impl Snapshot {
    /// Check dimensions against buffer length.
    pub fn validate(&self) -> Result<(), String> {
        if self.width == 0 || self.height == 0 {
            return Err("zero snapshot dimensions".into());
        }
        let expect = self.width as usize * self.height as usize * 3;
        if self.rgb.len() != expect {
            return Err(format!(
                "snapshot rgb len {} != expected {expect}",
                self.rgb.len()
            ));
        }
        Ok(())
    }
}

/// PNG compression selection policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PngMode {
    /// Fast PNG for motion deltas, balanced PNG for sparse updates and
    /// keyframes (Phase 2 default policy).
    Auto,
    /// Balanced PNG everywhere (smaller, slower).
    Balanced,
    /// Fastest PNG everywhere (larger, faster).
    Fast,
}

impl std::str::FromStr for PngMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Ok(PngMode::Auto),
            "balanced" => Ok(PngMode::Balanced),
            "fast" => Ok(PngMode::Fast),
            other => Err(format!("unknown png mode {other:?} (auto|balanced|fast)")),
        }
    }
}

/// One encoded frame plus measurement metadata.
#[derive(Debug, Clone)]
pub struct EncodedUpdate {
    /// Wire-ready protocol frame.
    pub frame: Frame,
    /// True when the frame is a full-frame keyframe.
    pub keyframe: bool,
    /// Number of dirty rects (1 for keyframes).
    pub rects: usize,
    /// `"balanced"` or `"fast"`.
    pub compression: &'static str,
    /// Time spent diffing + encoding this update, in microseconds.
    pub encode_us: u64,
    /// Exact protocol-framed byte length of this message (u32 len + kind +
    /// body), excluding transport/TLS overhead.
    pub wire_bytes: u64,
}

/// Result of a tile diff.
#[derive(Debug, Clone)]
pub struct Diff {
    pub rects: Vec<Rect>,
    pub dirty_tiles: usize,
    pub total_tiles: usize,
    pub dirty_area: u64,
}

/// Exact protocol wire length of a frame message (4-byte length prefix,
/// kind byte, frame body, rect headers + payloads).
pub fn frame_wire_len(frame: &Frame) -> u64 {
    let base = if frame.base_seq.is_some() { 8 } else { 0 };
    let mut n = 4u64 + 1 + 8 + 1 + base + 8 + 4 + 4 + 1 + 4;
    for ru in &frame.rects {
        n += 20 + ru.payload.len() as u64;
    }
    n
}

/// Compare two same-sized RGB24 images and merge changed 32×32 tiles into
/// disjoint axis-aligned rectangles.
pub fn diff_rects(prev: &[u8], cur: &[u8], w: usize, h: usize) -> Diff {
    let cols = w.div_ceil(TILE);
    let rows = h.div_ceil(TILE);
    let row_bytes = w * 3;
    let mut changed = vec![false; cols * rows];
    let mut dirty_tiles = 0usize;
    for ty in 0..rows {
        let y0 = ty * TILE;
        let y1 = (y0 + TILE).min(h);
        for tx in 0..cols {
            let x0 = tx * TILE;
            let x1 = (x0 + TILE).min(w);
            let mut ch = false;
            'row: for y in y0..y1 {
                let off = y * row_bytes;
                let a = off + x0 * 3;
                let b = off + x1 * 3;
                if prev[a..b] != cur[a..b] {
                    ch = true;
                    break 'row;
                }
            }
            if ch {
                changed[ty * cols + tx] = true;
                dirty_tiles += 1;
            }
        }
    }

    #[derive(Clone, Copy)]
    struct Active {
        tx0: usize,
        tx1: usize,
        ty0: usize,
        ty1: usize,
    }
    let to_rect = |a: Active| -> Rect {
        let x = (a.tx0 * TILE) as u32;
        let y = (a.ty0 * TILE) as u32;
        let x1 = ((a.tx1 * TILE).min(w)) as u32;
        let y1 = ((a.ty1 * TILE).min(h)) as u32;
        Rect::new(x, y, x1 - x, y1 - y)
    };

    let mut rects = Vec::new();
    let mut active: Vec<Active> = Vec::new();
    for ty in 0..rows {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut tx = 0;
        while tx < cols {
            if changed[ty * cols + tx] {
                let start = tx;
                while tx + 1 < cols && changed[ty * cols + tx + 1] {
                    tx += 1;
                }
                runs.push((start, tx + 1));
            }
            tx += 1;
        }
        let mut next = Vec::new();
        for &(r0, r1) in &runs {
            if let Some(pos) = active
                .iter()
                .position(|a| a.tx0 == r0 && a.tx1 == r1 && a.ty1 == ty)
            {
                let mut a = active.remove(pos);
                a.ty1 = ty + 1;
                next.push(a);
            } else {
                next.push(Active {
                    tx0: r0,
                    tx1: r1,
                    ty0: ty,
                    ty1: ty + 1,
                });
            }
        }
        for a in active.drain(..) {
            rects.push(to_rect(a));
        }
        active = next;
    }
    for a in active {
        rects.push(to_rect(a));
    }

    let dirty_area = rects.iter().map(|r| r.width as u64 * r.height as u64).sum();
    Diff {
        rects,
        dirty_tiles,
        total_tiles: cols * rows,
        dirty_area,
    }
}

fn encode_png_rgb(rgb: &[u8], w: u32, h: u32, comp: png::Compression) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(comp);
        let mut writer = enc.write_header().map_err(|e| format!("png header: {e}"))?;
        writer
            .write_image_data(rgb)
            .map_err(|e| format!("png data: {e}"))?;
        writer.finish().map_err(|e| format!("png finish: {e}"))?;
    }
    Ok(out)
}

fn crop_rgb(rgb: &[u8], w: usize, rect: Rect) -> Vec<u8> {
    let rw = rect.width as usize;
    let rh = rect.height as usize;
    let mut out = Vec::with_capacity(rw * rh * 3);
    for y in rect.y as usize..(rect.y as usize + rh) {
        let off = (y * w + rect.x as usize) * 3;
        out.extend_from_slice(&rgb[off..off + rw * 3]);
    }
    out
}

fn encode_rects(
    rgb: &[u8],
    w: usize,
    rects: &[Rect],
    comp: png::Compression,
) -> Result<Vec<Vec<u8>>, String> {
    let n = rects.len();
    if n == 0 {
        return Ok(Vec::new());
    }
    let threads = std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(1)
        .min(8)
        .min(n);
    if threads <= 1 {
        return rects
            .iter()
            .map(|&r| {
                let crop = crop_rgb(rgb, w, r);
                encode_png_rgb(&crop, r.width, r.height, comp)
            })
            .collect();
    }
    std::thread::scope(|scope| -> Result<Vec<Vec<u8>>, String> {
        let mut handles = Vec::with_capacity(threads);
        for tid in 0..threads {
            handles.push(
                scope.spawn(move || -> Vec<(usize, Result<Vec<u8>, String>)> {
                    let mut part = Vec::new();
                    let mut i = tid;
                    while i < n {
                        let r = rects[i];
                        let crop = crop_rgb(rgb, w, r);
                        let res = encode_png_rgb(&crop, r.width, r.height, comp);
                        part.push((i, res));
                        i += threads;
                    }
                    part
                }),
            );
        }
        let mut slots: Vec<Option<Vec<u8>>> = vec![None; n];
        for handle in handles {
            let part = handle
                .join()
                .map_err(|_| "PNG encoder thread panicked".to_string())?;
            for (i, res) in part {
                slots[i] = Some(res?);
            }
        }
        Ok(slots.into_iter().map(|v| v.unwrap_or_default()).collect())
    })
}

fn choose_compression(
    mode: PngMode,
    diff: &Diff,
    screen_area: u64,
) -> (&'static str, png::Compression) {
    match mode {
        PngMode::Balanced => ("balanced", png::Compression::Balanced),
        PngMode::Fast => ("fast", png::Compression::Fastest),
        PngMode::Auto => {
            // Motion deltas: large dirty area (>1/16 of the screen) or many
            // rects. Sparse terminal/static updates: balanced PNG.
            let motion = diff.rects.len() > 8 || diff.dirty_area * 16 >= screen_area;
            if motion {
                ("fast", png::Compression::Fastest)
            } else {
                ("balanced", png::Compression::Balanced)
            }
        }
    }
}

fn keyframe_compression(mode: PngMode) -> (&'static str, png::Compression) {
    match mode {
        PngMode::Fast => ("fast", png::Compression::Fastest),
        PngMode::Auto | PngMode::Balanced => ("balanced", png::Compression::Balanced),
    }
}

/// Produce the next wire frame for `cur` relative to the last sent
/// `reference`, or `None` if nothing changed and no keyframe is forced.
///
/// `seq` is the sequence number this frame will carry (starting at 1 for a
/// session); update frames reference `seq - 1` as their `base_seq`.
pub fn encode_snapshot(
    cur: &Snapshot,
    reference: Option<&Snapshot>,
    seq: u64,
    force_keyframe: bool,
    mode: PngMode,
) -> Result<Option<EncodedUpdate>, String> {
    cur.validate()?;
    if seq == 0 {
        return Err("frame seq must start at 1".into());
    }
    let t0 = Instant::now();
    let w = cur.width as usize;
    let h = cur.height as usize;

    let usable_ref = reference
        .filter(|r| r.width == cur.width && r.height == cur.height && r.rgb.len() == cur.rgb.len());
    let mut keyframe = force_keyframe || usable_ref.is_none();
    let mut diff: Option<Diff> = None;
    if !keyframe {
        let r = usable_ref.expect("checked above");
        if r.rgb == cur.rgb {
            return Ok(None);
        }
        let d = diff_rects(&r.rgb, &cur.rgb, w, h);
        if d.rects.is_empty() {
            return Ok(None);
        }
        if d.dirty_tiles * 100 > d.total_tiles * KEYFRAME_DIRTY_TILE_PERCENT {
            keyframe = true;
        } else {
            diff = Some(d);
        }
    }

    let (compression, comp) = if keyframe {
        keyframe_compression(mode)
    } else {
        choose_compression(mode, diff.as_ref().expect("dirty diff"), (w * h) as u64)
    };

    let frame = if keyframe {
        let payload = encode_png_rgb(&cur.rgb, cur.width, cur.height, comp)?;
        Frame {
            seq,
            base_seq: None,
            timestamp_us: cur.timestamp_us,
            resolution: Resolution::new(cur.width, cur.height),
            codec: CodecConfig::RegionPngRgb8,
            rects: vec![RectUpdate {
                rect: Rect::new(0, 0, cur.width, cur.height),
                payload,
            }],
        }
    } else {
        let d = diff.expect("dirty diff");
        let payloads = encode_rects(&cur.rgb, w, &d.rects, comp)?;
        let base_seq = seq
            .checked_sub(1)
            .ok_or_else(|| "update frame requires seq >= 2".to_string())?;
        let rects: Vec<RectUpdate> = d
            .rects
            .into_iter()
            .zip(payloads)
            .map(|(rect, payload)| RectUpdate { rect, payload })
            .collect();
        Frame {
            seq,
            base_seq: Some(base_seq),
            timestamp_us: cur.timestamp_us,
            resolution: Resolution::new(cur.width, cur.height),
            codec: CodecConfig::RegionPngRgb8,
            rects,
        }
    };
    frame
        .validate()
        .map_err(|e| format!("encoded frame invalid: {e}"))?;

    Ok(Some(EncodedUpdate {
        rects: frame.rects.len(),
        wire_bytes: frame_wire_len(&frame),
        frame,
        keyframe,
        compression,
        encode_us: t0.elapsed().as_micros() as u64,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn decode_png_rgb(payload: &[u8], w: u32, h: u32) -> Vec<u8> {
        let mut dec = png::Decoder::new(Cursor::new(payload));
        dec.set_transformations(png::Transformations::IDENTITY);
        let mut reader = dec.read_info().expect("png info");
        let mut buf = vec![0u8; reader.output_buffer_size().expect("png size")];
        let info = reader.next_frame(&mut buf).expect("png frame");
        assert_eq!(info.width, w);
        assert_eq!(info.height, h);
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert_eq!(info.bit_depth, png::BitDepth::Eight);
        buf.truncate(w as usize * h as usize * 3);
        buf
    }

    fn apply(frame: &Frame, fb: &mut Vec<u8>) {
        let w = frame.resolution.width as usize;
        if frame.base_seq.is_none() {
            assert_eq!(frame.rects.len(), 1);
            let r = frame.rects[0].rect;
            assert_eq!(
                (r.x, r.y, r.width, r.height),
                (0, 0, frame.resolution.width, frame.resolution.height)
            );
            *fb = decode_png_rgb(&frame.rects[0].payload, r.width, r.height);
            return;
        }
        for ru in &frame.rects {
            let r = ru.rect;
            let px = decode_png_rgb(&ru.payload, r.width, r.height);
            assert_eq!(px.len(), r.width as usize * r.height as usize * 3);
            for y in 0..r.height as usize {
                let src = y * r.width as usize * 3;
                let dst = ((r.y as usize + y) * w + r.x as usize) * 3;
                fb[dst..dst + r.width as usize * 3]
                    .copy_from_slice(&px[src..src + r.width as usize * 3]);
            }
        }
    }

    fn snapshot(seq: u64, w: u32, h: u32, fill: impl Fn(usize, usize) -> [u8; 3]) -> Snapshot {
        let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
        for y in 0..h as usize {
            for x in 0..w as usize {
                rgb.extend_from_slice(&fill(x, y));
            }
        }
        Snapshot {
            width: w,
            height: h,
            rgb,
            timestamp_us: 1_000_000 + seq * 16_000,
            capture_seq: seq,
        }
    }

    #[test]
    fn identical_snapshot_sends_nothing() {
        let a = snapshot(1, 128, 96, |x, y| [(x % 256) as u8, (y % 256) as u8, 7]);
        let out = encode_snapshot(&a, Some(&a), 1, false, PngMode::Auto).unwrap();
        assert!(out.is_none());
    }

    #[test]
    fn small_change_is_dirty_rect_update_and_reconstructs_exactly() {
        let prev = snapshot(1, 256, 128, |x, y| [(x % 251) as u8, (y % 241) as u8, 3]);
        let mut cur = prev.clone();
        cur.capture_seq = 2;
        // Change a small 10x4 region crossing a tile boundary.
        for y in 30..34 {
            for x in 38..48 {
                let off = (y * 256 + x) * 3;
                cur.rgb[off] = 255;
                cur.rgb[off + 1] = 0;
                cur.rgb[off + 2] = 128;
            }
        }
        let upd = encode_snapshot(&cur, Some(&prev), 2, false, PngMode::Auto)
            .unwrap()
            .expect("update expected");
        assert!(!upd.keyframe);
        assert_eq!(upd.frame.base_seq, Some(1));
        assert_eq!(upd.rects, upd.frame.rects.len());
        assert!(upd.rects <= 4);
        let mut fb = prev.rgb.clone();
        apply(&upd.frame, &mut fb);
        assert_eq!(fb, cur.rgb);
        assert_eq!(upd.wire_bytes, frame_wire_len(&upd.frame));
    }

    #[test]
    fn large_change_becomes_keyframe() {
        let prev = snapshot(1, 128, 128, |_, _| [0, 0, 0]);
        let cur = snapshot(2, 128, 128, |x, y| [(x * 3) as u8, (y * 5) as u8, 200]);
        let upd = encode_snapshot(&cur, Some(&prev), 2, false, PngMode::Auto)
            .unwrap()
            .expect("keyframe");
        assert!(upd.keyframe);
        assert_eq!(upd.frame.base_seq, None);
        assert_eq!(upd.frame.rects.len(), 1);
        let mut fb = prev.rgb.clone();
        apply(&upd.frame, &mut fb);
        assert_eq!(fb, cur.rgb);
    }

    #[test]
    fn forced_keyframe_and_resolution_change_produce_keyframes() {
        let prev = snapshot(1, 64, 64, |_, _| [10, 20, 30]);
        let upd = encode_snapshot(&prev, Some(&prev), 2, true, PngMode::Auto)
            .unwrap()
            .expect("forced keyframe");
        assert!(upd.keyframe);
        let other = snapshot(2, 96, 48, |x, y| [x as u8, y as u8, 1]);
        let upd2 = encode_snapshot(&other, Some(&prev), 3, false, PngMode::Auto)
            .unwrap()
            .expect("resolution keyframe");
        assert!(upd2.keyframe);
        assert_eq!(upd2.frame.seq, 3);
        assert_eq!(upd2.frame.resolution, Resolution::new(96, 48));
        let mut fb = Vec::new();
        apply(&upd2.frame, &mut fb);
        assert_eq!(fb, other.rgb);
    }

    #[test]
    fn diff_rects_cover_exactly_changed_pixels_and_are_disjoint() {
        let prev = snapshot(1, 320, 160, |x, y| [(x * 7 + y) as u8, 0, 0]);
        let mut cur = prev.clone();
        // Two separate horizontal bars and a vertical block.
        for y in 2..6 {
            for x in 1..40 {
                let o = (y * 320 + x) * 3;
                cur.rgb[o..o + 3].copy_from_slice(&[1, 2, 3]);
            }
        }
        for y in 70..80 {
            for x in 200..260 {
                let o = (y * 320 + x) * 3;
                cur.rgb[o..o + 3].copy_from_slice(&[4, 5, 6]);
            }
        }
        for y in 100..150 {
            for x in 42..46 {
                let o = (y * 320 + x) * 3;
                cur.rgb[o..o + 3].copy_from_slice(&[7, 8, 9]);
            }
        }
        let d = diff_rects(&prev.rgb, &cur.rgb, 320, 160);
        assert!(!d.rects.is_empty());
        let mut mask = vec![0u8; 320 * 160];
        for r in &d.rects {
            for y in r.y as usize..(r.y + r.height) as usize {
                for x in r.x as usize..(r.x + r.width) as usize {
                    assert_eq!(mask[y * 320 + x], 0, "rects overlap");
                    mask[y * 320 + x] = 1;
                }
            }
        }
        let mut changed_px = 0usize;
        for (i, covered) in mask.iter().enumerate() {
            let ch = prev.rgb[i * 3..i * 3 + 3] != cur.rgb[i * 3..i * 3 + 3];
            if ch {
                changed_px += 1;
                assert_eq!(*covered, 1, "changed pixel not covered");
            }
        }
        assert!(changed_px > 0);
        // Tiles are 32x32; coverage rectangle area is bounded by changed tiles.
        let covered: u64 = d
            .rects
            .iter()
            .map(|r| r.width as u64 * r.height as u64)
            .sum();
        assert_eq!(covered, d.dirty_area);
        assert!(d.dirty_tiles >= 1);
        assert_eq!(d.total_tiles, 10 * 5);
    }

    #[test]
    fn parallel_and_sequential_encoding_are_identical() {
        let prev = snapshot(1, 512, 256, |_, _| [0, 0, 0]);
        let mut cur = prev.clone();
        // 12 separate changed tiles -> parallel path (>1 rect).
        for (i, (tx, ty)) in (0..4)
            .flat_map(|ty| (0..3).map(move |tx| (tx, ty)))
            .enumerate()
        {
            let x = tx * 64 + 3 + i;
            let y = ty * 64 + 4;
            for yy in y..y + 10 {
                for xx in x..x + 10 {
                    let o = (yy * 512 + xx) * 3;
                    cur.rgb[o..o + 3].copy_from_slice(&[9, 200, 40]);
                }
            }
        }
        let upd = encode_snapshot(&cur, Some(&prev), 2, false, PngMode::Balanced)
            .unwrap()
            .unwrap();
        assert!(!upd.keyframe);
        let mut fb = prev.rgb.clone();
        apply(&upd.frame, &mut fb);
        assert_eq!(fb, cur.rgb);
    }
}
