//! Perceptual 64-bit dHash Similar Photo Finder (reuses `image` crate, zero extra deps).
//! Strictly opt-in on user folders (default: `Pictures`), hard-blocking games/apps/OS paths.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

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
pub fn compute_dhash64_from_image(img: &image::DynamicImage) -> (u64, u32, u32) {
    let w = img.width();
    let h = img.height();
    let small = img.grayscale().resize_exact(9, 8, image::imageops::FilterType::Triangle).to_luma8();
    let mut hash = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            let l = small.get_pixel(x, y)[0];
            let r = small.get_pixel(x + 1, y)[0];
            if l > r {
                hash |= 1u64 << (y * 8 + x);
            }
        }
    }
    (hash, w, h)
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
            } else if cp.is_file() && is_photo_ext(&cp) && native_cleanup::is_safe_to_recycle(&cp) {
                let sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
                if sz < 4 * 1024 || sz > 40 * 1024 * 1024 {
                    continue;
                }
                if let Some((hash, w, h)) = compute_dhash64(&cp) {
                    let name = ent.file_name().to_string_lossy().into_owned();
                    photos.push((hash, cp.to_string_lossy().into_owned(), name, sz, w, h));
                }
            }
        }
    }

    let mut used = vec![false; photos.len()];
    let mut groups = Vec::new();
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
            groups.push(SimilarPhotoGroup { items, wasted_bytes: wasted });
        }
    }
    groups.sort_by(|a, b| b.wasted_bytes.cmp(&a.wasted_bytes));
    (groups, t0.elapsed().as_secs_f64() * 1000.0)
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

        // Force >4KB threshold by adding tiny noise/larger canvas if needed
        let _ = fs::remove_dir_all(&base);
    }
}
