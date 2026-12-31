//! Perceptual 64-bit dHash Similar Photo Finder (reuses `image` crate, zero extra deps).
//! Strictly opt-in on user folders (default: `Pictures`), hard-blocking games/apps/OS paths.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use crate::{engine, native_cleanup};

#[derive(Debug, Clone)]
pub struct SimilarPhotoItem {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub is_keep: bool,
}

#[derive(Debug, Clone)]
pub struct SimilarPhotoGroup {
    pub items: Vec<SimilarPhotoItem>,
    pub wasted_bytes: u64,
}

pub fn hamming_dist(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Computes a 64-bit horizontal gradient difference hash (dHash) from a 9x8 grayscale resize.
/// Composites alpha-channel PNG/WebP images onto a white canvas first so transparent icons don't flatten to black.
pub fn compute_dhash64_from_image(img: &image::DynamicImage) -> (u64, u32, u32) {
    let w = img.width();
    let h = img.height();
    let luma = if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        let mut rgb = image::RgbImage::new(w, h);
        for (px, out) in rgba.pixels().zip(rgb.pixels_mut()) {
            let a = px[3] as u32;
            let inv = 255 - a;
            let r = ((px[0] as u32 * a + 255 * inv) / 255) as u8;
            let g = ((px[1] as u32 * a + 255 * inv) / 255) as u8;
            let b = ((px[2] as u32 * a + 255 * inv) / 255) as u8;
            *out = image::Rgb([r, g, b]);
        }
        image::DynamicImage::ImageRgb8(rgb)
            .resize_exact(9, 8, image::imageops::FilterType::Triangle)
            .to_luma8()
    } else {
        img.grayscale()
            .resize_exact(9, 8, image::imageops::FilterType::Triangle)
            .to_luma8()
    };
    let mut hash = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            let l = luma.get_pixel(x, y)[0];
            let r = luma.get_pixel(x + 1, y)[0];
            if l > r {
                hash |= 1u64 << (y * 8 + x);
            }
        }
    }
    (hash, w, h)
}

fn dhash_cache_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("TidyDrive");
    let _ = fs::create_dir_all(&dir);
    Some(dir.join("native_dhash_cache.tsv"))
}

fn load_dhash_cache(fp: &Path) -> HashMap<String, (u64, u64, u64, u32, u32)> {
    let mut map = HashMap::new();
    let Ok(txt) = fs::read_to_string(fp) else { return map; };
    for line in txt.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() >= 6 {
            if let (Ok(sz), Ok(mt), Ok(h), Ok(w), Ok(ht)) = (
                p[1].parse(),
                p[2].parse(),
                p[3].parse(),
                p[4].parse(),
                p[5].parse(),
            ) {
                map.insert(p[0].to_string(), (sz, mt, h, w, ht));
            }
        }
    }
    map
}

fn save_dhash_cache(fp: &Path, map: &HashMap<String, (u64, u64, u64, u32, u32)>) {
    let mut out = String::with_capacity(map.len().min(20_000) * 100);
    for (k, (sz, mt, h, w, ht)) in map.iter().take(20_000) {
        out.push_str(&format!("{k}\t{sz}\t{mt}\t{h}\t{w}\t{ht}\n"));
    }
    let _ = crate::atomic_io::with_file_lock(fp, 3000, || crate::atomic_io::write_text_atomic(fp, &out));
}

pub fn compute_dhash64(path: &Path) -> Option<(u64, u32, u32)> {
    let img = image::open(path).ok()?;
    Some(compute_dhash64_from_image(&img))
}

fn is_photo_ext(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_lowercase().as_str(), "jpg" | "jpeg" | "png" | "webp" | "bmp"))
}

pub fn scan_similar_photos(
    root: &Path,
    max_dist: u32,
    max_files: usize,
    cancel: Option<&AtomicBool>,
) -> (Vec<SimilarPhotoGroup>, f64) {
    let t0 = std::time::Instant::now();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut photos: Vec<(u64, String, String, u64, u32, u32)> = Vec::new();
    let mut visited = 0usize;

    let mut cache = dhash_cache_path().map(|fp| load_dhash_cache(&fp)).unwrap_or_default();
    let mut cache_dirty = false;

    while let Some((dir, depth)) = stack.pop() {
        if photos.len() >= max_files || visited >= 10_000 || depth > 6 {
            break;
        }
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break;
        }
        visited += 1;
        let Ok(rd) = fs::read_dir(&dir) else { continue; };
        for ent in rd.flatten() {
            if photos.len() >= max_files || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                break;
            }
            let cp = ent.path();
            if native_cleanup::is_reparse_point_attr(&cp) || native_cleanup::is_game_or_program_asset_blocked(&cp) {
                continue;
            }
            if cp.is_dir() {
                let low = engine::fold_path_ascii(&cp.to_string_lossy());
                if !low.contains("\\.git\\") && !low.contains("\\node_modules\\") && !low.contains("\\appdata\\") {
                    stack.push((cp, depth + 1));
                }
            } else if cp.is_file() && is_photo_ext(&cp) && !native_cleanup::is_cloud_placeholder(&cp) && native_cleanup::is_safe_to_recycle(&cp) {
                let Ok(meta) = ent.metadata() else { continue; };
                let sz = meta.len();
                if sz < 4 * 1024 || sz > 40 * 1024 * 1024 {
                    continue;
                }
                let mt = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos() as u64).unwrap_or(0);
                let key = cp.to_string_lossy().to_lowercase();
                let res = if let Some(&(csz, cmt, ch, cw, cht)) = cache.get(&key) {
                    if csz == sz && cmt == mt && mt != 0 { Some((ch, cw, cht)) } else { None }
                } else {
                    None
                };
                let computed = match res {
                    Some(hit) => Some(hit),
                    None => compute_dhash64(&cp).map(|(h, w, ht)| {
                        cache.insert(key, (sz, mt, h, w, ht));
                        cache_dirty = true;
                        (h, w, ht)
                    }),
                };
                if let Some((hash, w, h)) = computed {
                    let name = ent.file_name().to_string_lossy().into_owned();
                    photos.push((hash, cp.to_string_lossy().into_owned(), name, sz, w, h));
                }
            }
        }
    }

    if cache_dirty {
        if let Some(fp) = dhash_cache_path() {
            save_dhash_cache(&fp, &cache);
        }
    }

    // Multi-Index Hashing (8 × 8-bit bands): pigeonhole principle guarantees exact zero-miss recall for max_dist <= 7.
    let mut used = vec![false; photos.len()];
    let mut groups = Vec::new();
    if max_dist <= 7 && photos.len() >= 16 {
        let mut bands: [HashMap<u8, Vec<usize>>; 8] = std::array::from_fn(|_| HashMap::new());
        for (idx, p) in photos.iter().enumerate() {
            for b in 0..8usize {
                let key = ((p.0 >> (b * 8)) & 0xFF) as u8;
                bands[b].entry(key).or_default().push(idx);
            }
        }
        let mut cand_seen = vec![u32::MAX; photos.len()];
        for i in 0..photos.len() {
            if used[i] { continue; }
            used[i] = true;
            let mut members = vec![i];
            let hi = photos[i].0;
            for b in 0..8usize {
                let key = ((hi >> (b * 8)) & 0xFF) as u8;
                if let Some(bucket) = bands[b].get(&key) {
                    for &j in bucket {
                        if j <= i || used[j] || cand_seen[j] == i as u32 {
                            continue;
                        }
                        cand_seen[j] = i as u32;
                        if hamming_dist(hi, photos[j].0) <= max_dist {
                            used[j] = true;
                            members.push(j);
                        }
                    }
                }
            }
            if members.len() >= 2 {
                groups.push(build_photo_group(&photos, members));
            }
        }
    } else {
        for i in 0..photos.len() {
            if used[i] { continue; }
            let mut members = vec![i];
            used[i] = true;
            for j in (i + 1)..photos.len() {
                if used[j] { continue; }
                if hamming_dist(photos[i].0, photos[j].0) <= max_dist {
                    used[j] = true;
                    members.push(j);
                }
            }
            if members.len() >= 2 {
                groups.push(build_photo_group(&photos, members));
            }
        }
    }
    groups.sort_by(|a, b| b.wasted_bytes.cmp(&a.wasted_bytes));
    (groups, t0.elapsed().as_secs_f64() * 1000.0)
}

fn build_photo_group(photos: &[(u64, String, String, u64, u32, u32)], members: Vec<usize>) -> SimilarPhotoGroup {
    // Keep copy with highest pixel area -> largest bytes -> shortest path.
    let keep_pos = members
        .iter()
        .enumerate()
        .max_by_key(|(_, &idx)| {
            let p = &photos[idx];
            ((p.4 as u64) * (p.5 as u64), p.3, std::cmp::Reverse(p.1.len()))
        })
        .map(|(pos, _)| pos)
        .unwrap_or(0);
    let mut items = Vec::with_capacity(members.len());
    let mut wasted = 0u64;
    for (pos, idx) in members.into_iter().enumerate() {
        let p = &photos[idx];
        let is_keep = pos == keep_pos;
        if !is_keep {
            wasted = wasted.saturating_add(p.3);
        }
        items.push(SimilarPhotoItem {
            path: p.1.clone(),
            name: p.2.clone(),
            size_bytes: p.3,
            width: p.4,
            height: p.5,
            is_keep,
        });
    }
    SimilarPhotoGroup { items, wasted_bytes: wasted }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dhash_matches_resized_variant_and_picks_higher_res_keeper() {
        let base = std::env::temp_dir().join(format!("tidydrive_dhash_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut img = image::RgbImage::new(240, 180);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgb([((x * 255) / 240) as u8, ((y * 255) / 180) as u8, ((x + y) % 255) as u8]);
        }
        let big = base.join("orig_240.png");
        let small = base.join("copy_120.png");
        img.save(&big).unwrap();
        image::DynamicImage::ImageRgb8(img)
            .resize(120, 90, image::imageops::FilterType::Triangle)
            .save(&small)
            .unwrap();

        let (h1, _, _) = compute_dhash64(&big).expect("big hash");
        let (h2, _, _) = compute_dhash64(&small).expect("small hash");
        assert!(hamming_dist(h1, h2) <= 6, "dist={}", hamming_dist(h1, h2));

        // Alpha-channel PNG composited onto white must produce identical dHash to opaque white-backed RGB.
        let mut rgba = image::RgbaImage::new(64, 64);
        let mut rgb_w = image::RgbImage::new(64, 64);
        for (x, y, px) in rgba.enumerate_pixels_mut() {
            if x < 32 {
                *px = image::Rgba([0, 0, 0, 255]);
                rgb_w.put_pixel(x, y, image::Rgb([0, 0, 0]));
            } else {
                *px = image::Rgba([0, 0, 0, 0]);
                rgb_w.put_pixel(x, y, image::Rgb([255, 255, 255]));
            }
        }
        let (ha, _, _) = compute_dhash64_from_image(&image::DynamicImage::ImageRgba8(rgba));
        let (hw, _, _) = compute_dhash64_from_image(&image::DynamicImage::ImageRgb8(rgb_w));
        assert_eq!(ha, hw, "transparent pixels must composite onto white");

        let _ = fs::remove_dir_all(&base);
    }
}
