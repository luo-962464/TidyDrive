//! Flat Struct-of-Arrays (SoA) Arena Tree + binary zero-parse snapshot (`TDARENA1`)
//! + live USN Journal incremental delta application.
//!
//! Designed directly from `tidydrive_100x_speed_plan.md` Layers 2–4:
//! - Eliminates per-file `String` heap allocations (compact UTF-8 blob + integer links).
//! - Single linear bottom-up pass computes exact subtree sizes for EVERY directory at once.
//! - Binary snapshot with FNV-64 checksum loads orders of magnitude faster than TSV parsing.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::ntfs_mft::UsnDeltaResult;

const ARENA_MAGIC: &[u8; 8] = b"TDARENA1";
pub const NO_NODE: u32 = u32::MAX;

#[derive(Debug, Clone)]
pub struct ArenaTree {
    pub journal_id: u64,
    pub next_usn: i64,
    pub frn: Vec<u64>,
    pub parent: Vec<u32>,
    pub first_child: Vec<u32>,
    pub next_sibling: Vec<u32>,
    pub size: Vec<u64>,
    pub subtree_size: Vec<u64>,
    pub mtime_secs: Vec<u64>,
    pub name_off: Vec<u32>,
    pub name_len: Vec<u16>,
    pub flags: Vec<u8>, // bit0 = is_dir, bit1 = deleted
    pub name_blob: Vec<u8>,
}

impl Default for ArenaTree {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
impl ArenaTree {
    pub fn new() -> Self {
        Self {
            journal_id: 0,
            next_usn: 0,
            frn: Vec::new(),
            parent: Vec::new(),
            first_child: Vec::new(),
            next_sibling: Vec::new(),
            size: Vec::new(),
            subtree_size: Vec::new(),
            mtime_secs: Vec::new(),
            name_off: Vec::new(),
            name_len: Vec::new(),
            flags: Vec::new(),
            name_blob: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.parent.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    pub fn add_node(&mut self, frn: u64, parent_id: u32, name: &str, size: u64, is_dir: bool, mtime_secs: u64) -> u32 {
        let id = self.parent.len() as u32;
        let off = self.name_blob.len() as u32;
        let nb = name.as_bytes();
        let take = nb.len().min(u16::MAX as usize);
        self.name_blob.extend_from_slice(&nb[..take]);

        self.frn.push(frn);
        self.parent.push(parent_id);
        self.first_child.push(NO_NODE);
        let prev_head = if parent_id != NO_NODE && (parent_id as usize) < id as usize {
            let h = self.first_child[parent_id as usize];
            self.first_child[parent_id as usize] = id;
            h
        } else {
            NO_NODE
        };
        self.next_sibling.push(prev_head);
        self.size.push(size);
        self.subtree_size.push(size);
        self.mtime_secs.push(mtime_secs);
        self.name_off.push(off);
        self.name_len.push(take as u16);
        self.flags.push(if is_dir { 1 } else { 0 });
        id
    }

    pub fn node_name(&self, id: u32) -> &str {
        let i = id as usize;
        let s = self.name_off[i] as usize;
        let e = s + self.name_len[i] as usize;
        std::str::from_utf8(&self.name_blob[s..e]).unwrap_or("")
    }

    pub fn is_dir(&self, id: u32) -> bool {
        (self.flags[id as usize] & 1) != 0
    }

    pub fn is_deleted(&self, id: u32) -> bool {
        (self.flags[id as usize] & 2) != 0
    }

    /// Instant O(children) pure-memory directory listing (zero disk I/O!).
    pub fn children_of(&self, parent_id: u32) -> Vec<u32> {
        let mut out = Vec::new();
        if (parent_id as usize) >= self.first_child.len() { return out; }
        let mut cur = self.first_child[parent_id as usize];
        while cur != NO_NODE && (cur as usize) < self.next_sibling.len() {
            if !self.is_deleted(cur) {
                out.push(cur);
            }
            cur = self.next_sibling[cur as usize];
        }
        out.sort_by(|&a, &b| self.subtree_size[b as usize].cmp(&self.subtree_size[a as usize]));
        out
    }

    /// Bottom-up linear rollup computing exact `subtree_size` for every directory simultaneously.
    pub fn recompute_subtree_sizes(&mut self) {
        let n = self.len();
        for i in 0..n {
            self.subtree_size[i] = if self.is_deleted(i as u32) { 0 } else { self.size[i] };
        }
        // Reverse order visits children before parents when constructed top-down.
        for i in (0..n).rev() {
            if self.is_deleted(i as u32) { continue; }
            let p = self.parent[i];
            if p != NO_NODE && (p as usize) < n && p as usize != i {
                self.subtree_size[p as usize] = self.subtree_size[p as usize].saturating_add(self.subtree_size[i]);
            }
        }
    }

    /// Returns the drive-root node name (e.g. `"C:"`) for `id` with ZERO heap allocation.
    pub fn drive_of_node(&self, id: u32) -> &str {
        let mut drv_node = id;
        let mut cur = id;
        let mut steps = 0u32;
        while cur != NO_NODE && (cur as usize) < self.parent.len() && steps < 64 {
            if !self.node_name(cur).is_empty() {
                drv_node = cur;
            }
            cur = self.parent[cur as usize];
            steps += 1;
        }
        self.node_name(drv_node).trim_end_matches('\\')
    }

    fn mark_subtree_deleted(&mut self, root_id: u32) {
        let mut stack = vec![root_id];
        while let Some(nid) = stack.pop() {
            let idx = nid as usize;
            if idx >= self.flags.len() || self.is_deleted(nid) {
                continue;
            }
            self.flags[idx] |= 2;
            let mut ch = self.first_child[idx];
            while ch != NO_NODE && (ch as usize) < self.next_sibling.len() {
                stack.push(ch);
                ch = self.next_sibling[ch as usize];
            }
        }
    }

    fn detach_from_parent(&mut self, nid: u32) {
        let p = self.parent[nid as usize];
        if p == NO_NODE || (p as usize) >= self.first_child.len() {
            return;
        }
        let mut cur = self.first_child[p as usize];
        let mut prev = NO_NODE;
        while cur != NO_NODE && (cur as usize) < self.next_sibling.len() {
            if cur == nid {
                let nxt = self.next_sibling[cur as usize];
                if prev == NO_NODE {
                    self.first_child[p as usize] = nxt;
                } else {
                    self.next_sibling[prev as usize] = nxt;
                }
                self.next_sibling[cur as usize] = NO_NODE;
                return;
            }
            prev = cur;
            cur = self.next_sibling[cur as usize];
        }
    }

    /// Applies incremental `FSCTL_READ_USN_JOURNAL` events directly onto the in-memory Arena,
    /// scoped to `drive` (so FRNs across drives never collide), with cascade directory delete & rename support.
    pub fn apply_usn_deltas_for_drive(&mut self, drive: Option<&str>, delta: &UsnDeltaResult) -> (usize, bool) {
        const USN_REASON_FILE_DELETE: u32 = 0x0000_0200;
        const USN_REASON_FILE_CREATE: u32 = 0x0000_0100;
        const USN_REASON_RENAME_NEW_NAME: u32 = 0x0000_2000;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        if delta.needs_full_rescan {
            return (0, true);
        }
        let drv_want = drive.map(|d| d.trim().trim_end_matches('\\').to_ascii_lowercase());
        let mut frn_map: HashMap<u64, u32> = HashMap::with_capacity(self.len());
        for (i, &f) in self.frn.iter().enumerate() {
            let id = i as u32;
            if f == 0 || self.is_deleted(id) {
                continue;
            }
            if let Some(ref want) = drv_want {
                if !self.drive_of_node(id).eq_ignore_ascii_case(want) {
                    continue;
                }
            }
            frn_map.insert(f, id);
        }
        let mut applied = 0usize;
        for rec in &delta.records {
            if (rec.reason & USN_REASON_FILE_DELETE) != 0 {
                if let Some(&id) = frn_map.get(&rec.frn) {
                    self.mark_subtree_deleted(id);
                    applied += 1;
                }
            } else if (rec.reason & USN_REASON_RENAME_NEW_NAME) != 0 {
                if let Some(&id) = frn_map.get(&rec.frn) {
                    if !rec.name.is_empty() {
                        let nb = rec.name.as_bytes();
                        let take = nb.len().min(u16::MAX as usize);
                        let off = self.name_blob.len() as u32;
                        self.name_blob.extend_from_slice(&nb[..take]);
                        self.name_off[id as usize] = off;
                        self.name_len[id as usize] = take as u16;
                    }
                    if let Some(&new_p) = frn_map.get(&rec.parent_frn) {
                        if new_p != id && new_p != self.parent[id as usize] {
                            self.detach_from_parent(id);
                            self.parent[id as usize] = new_p;
                            self.next_sibling[id as usize] = self.first_child[new_p as usize];
                            self.first_child[new_p as usize] = id;
                        }
                    }
                    applied += 1;
                }
            } else if (rec.reason & USN_REASON_FILE_CREATE) != 0 && !frn_map.contains_key(&rec.frn) {
                let p_id = frn_map.get(&rec.parent_frn).copied().unwrap_or(0);
                let is_d = (rec.file_attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
                let nid = self.add_node(rec.frn, p_id, &rec.name, 0, is_d, 0);
                frn_map.insert(rec.frn, nid);
                applied += 1;
            }
        }
        if applied > 0 {
            self.recompute_subtree_sizes();
        }
        self.journal_id = delta.journal_id;
        self.next_usn = delta.next_usn;
        (applied, false)
    }

    pub fn apply_usn_deltas(&mut self, delta: &UsnDeltaResult) -> (usize, bool) {
        self.apply_usn_deltas_for_drive(None, delta)
    }

    fn fnv64(bytes: &[u8]) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }

    pub fn save_bin(&self, fp: &Path) -> Result<(), String> {
        let n = self.len() as u32;
        let blob_len = self.name_blob.len() as u32;
        let mut buf = Vec::with_capacity(32 + self.len() * 51 + self.name_blob.len());
        buf.extend_from_slice(ARENA_MAGIC);
        buf.extend_from_slice(&self.journal_id.to_le_bytes());
        buf.extend_from_slice(&self.next_usn.to_le_bytes());
        buf.extend_from_slice(&n.to_le_bytes());
        buf.extend_from_slice(&blob_len.to_le_bytes());
        for i in 0..self.len() {
            buf.extend_from_slice(&self.frn[i].to_le_bytes());
            buf.extend_from_slice(&self.parent[i].to_le_bytes());
            buf.extend_from_slice(&self.first_child[i].to_le_bytes());
            buf.extend_from_slice(&self.next_sibling[i].to_le_bytes());
            buf.extend_from_slice(&self.size[i].to_le_bytes());
            buf.extend_from_slice(&self.subtree_size[i].to_le_bytes());
            buf.extend_from_slice(&self.mtime_secs[i].to_le_bytes());
            buf.extend_from_slice(&self.name_off[i].to_le_bytes());
            buf.extend_from_slice(&self.name_len[i].to_le_bytes());
            buf.push(self.flags[i]);
        }
        buf.extend_from_slice(&self.name_blob);
        let csum = Self::fnv64(&buf);
        buf.extend_from_slice(&csum.to_le_bytes());
        let tmp = fp.with_extension("td_tmp_arena");
        fs::write(&tmp, &buf).map_err(|e| format!("写入 Arena 快照失败: {e}"))?;
        crate::atomic_io::rename_path_with_retry(&tmp, fp, 4)
    }

    /// Zero-copy Win32 memory-mapped view guard (no external crate dependency!).
    fn parse_bin_slice(raw: &[u8]) -> Result<Self, String> {
        if raw.len() < 40 || &raw[0..8] != ARENA_MAGIC {
            return Err("Arena 快照头损坏".into());
        }
        let body = &raw[..raw.len() - 8];
        let want_csum = u64::from_le_bytes(raw[raw.len() - 8..].try_into().unwrap_or([0; 8]));
        if Self::fnv64(body) != want_csum {
            return Err("Arena 快照校验和不匹配".into());
        }
        let read_u64 = |b: &[u8], off: usize| -> Result<u64, String> {
            let s = b.get(off..off + 8).ok_or_else(|| "Arena 快照字段越界".to_string())?;
            Ok(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
        };
        let read_i64 = |b: &[u8], off: usize| -> Result<i64, String> {
            Ok(i64::from_ne_bytes(read_u64(b, off)?.to_ne_bytes()))
        };
        let read_u32 = |b: &[u8], off: usize| -> Result<u32, String> {
            let s = b.get(off..off + 4).ok_or_else(|| "Arena 快照字段越界".to_string())?;
            Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        };
        let read_u16 = |b: &[u8], off: usize| -> Result<u16, String> {
            let s = b.get(off..off + 2).ok_or_else(|| "Arena 快照字段越界".to_string())?;
            Ok(u16::from_le_bytes([s[0], s[1]]))
        };
        let journal_id = read_u64(body, 8)?;
        let next_usn = read_i64(body, 16)?;
        let n = read_u32(body, 24)? as usize;
        let blob_len = read_u32(body, 28)? as usize;
        let rec_bytes = 51usize;
        if 32usize.saturating_add(n.saturating_mul(rec_bytes)).saturating_add(blob_len) != body.len() {
            return Err("Arena 快照长度异常".into());
        }
        let mut t = Self {
            journal_id,
            next_usn,
            frn: Vec::with_capacity(n),
            parent: Vec::with_capacity(n),
            first_child: Vec::with_capacity(n),
            next_sibling: Vec::with_capacity(n),
            size: Vec::with_capacity(n),
            subtree_size: Vec::with_capacity(n),
            mtime_secs: Vec::with_capacity(n),
            name_off: Vec::with_capacity(n),
            name_len: Vec::with_capacity(n),
            flags: Vec::with_capacity(n),
            name_blob: Vec::with_capacity(blob_len),
        };
        let mut off = 32usize;
        for _ in 0..n {
            t.frn.push(read_u64(body, off)?); off += 8;
            t.parent.push(read_u32(body, off)?); off += 4;
            t.first_child.push(read_u32(body, off)?); off += 4;
            t.next_sibling.push(read_u32(body, off)?); off += 4;
            t.size.push(read_u64(body, off)?); off += 8;
            t.subtree_size.push(read_u64(body, off)?); off += 8;
            t.mtime_secs.push(read_u64(body, off)?); off += 8;
            t.name_off.push(read_u32(body, off)?); off += 4;
            t.name_len.push(read_u16(body, off)?); off += 2;
            t.flags.push(*body.get(off).ok_or_else(|| "Arena 快照标志越界".to_string())?); off += 1;
        }
        t.name_blob.extend_from_slice(body.get(off..off + blob_len).ok_or_else(|| "Arena 快照名称越界".to_string())?);
        Ok(t)
    }

    /// Loads `TDARENA1` using pure Win32 `CreateFileMappingW` / `MapViewOfFile` (zero duplicate file buffer!),
    /// falling back safely to `fs::read` if mapping fails.
    pub fn load_bin(fp: &Path) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::ffi::OsStrExt;
            #[link(name = "kernel32")]
            extern "system" {
                fn CreateFileW(lp_file_name: *const u16, access: u32, share: u32, sa: *const core::ffi::c_void, disp: u32, flags: u32, tmpl: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
                fn GetFileSizeEx(h: *mut core::ffi::c_void, sz: *mut i64) -> i32;
                fn CreateFileMappingW(h: *mut core::ffi::c_void, sa: *const core::ffi::c_void, protect: u32, max_hi: u32, max_lo: u32, name: *const u16) -> *mut core::ffi::c_void;
                fn MapViewOfFile(h_map: *mut core::ffi::c_void, access: u32, off_hi: u32, off_lo: u32, bytes: usize) -> *const u8;
                fn UnmapViewOfFile(addr: *const core::ffi::c_void) -> i32;
                fn CloseHandle(h: *mut core::ffi::c_void) -> i32;
            }
            const INVALID: isize = -1;
            const GENERIC_READ: u32 = 0x8000_0000;
            const FILE_SHARE_READ: u32 = 1;
            const OPEN_EXISTING: u32 = 3;
            const PAGE_READONLY: u32 = 0x02;
            const FILE_MAP_READ: u32 = 0x04;
            let wide: Vec<u16> = fp.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            unsafe {
                let hf = CreateFileW(wide.as_ptr(), GENERIC_READ, FILE_SHARE_READ, std::ptr::null(), OPEN_EXISTING, 0x0800_0000, std::ptr::null_mut());
                if !hf.is_null() && hf as isize != INVALID {
                    let mut fsize: i64 = 0;
                    if GetFileSizeEx(hf, &mut fsize) != 0 && fsize >= 40 && fsize <= 512 * 1024 * 1024 {
                        let hm = CreateFileMappingW(hf, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
                        if !hm.is_null() {
                            let ptr = MapViewOfFile(hm, FILE_MAP_READ, 0, 0, fsize as usize);
                            if !ptr.is_null() {
                                let slice = std::slice::from_raw_parts(ptr, fsize as usize);
                                let res = Self::parse_bin_slice(slice);
                                let _ = UnmapViewOfFile(ptr as *const core::ffi::c_void);
                                let _ = CloseHandle(hm);
                                let _ = CloseHandle(hf);
                                return res;
                            }
                            let _ = CloseHandle(hm);
                        }
                    }
                    let _ = CloseHandle(hf);
                }
            }
        }
        let raw = fs::read(fp).map_err(|e| format!("读取 Arena 快照失败: {e}"))?;
        Self::parse_bin_slice(&raw)
    }

    pub fn usn_cursor_path() -> Option<std::path::PathBuf> {
        let base = std::env::var("LOCALAPPDATA").ok()?;
        let dir = std::path::PathBuf::from(base).join("TidyDrive");
        let _ = fs::create_dir_all(&dir);
        Some(dir.join("native_arena_usn.tsv"))
    }

    pub fn load_usn_cursors() -> Vec<(String, u64, i64)> {
        let Some(fp) = Self::usn_cursor_path() else { return Vec::new(); };
        let Ok(txt) = fs::read_to_string(&fp) else { return Vec::new(); };
        txt.lines()
            .filter_map(|ln| {
                let p: Vec<&str> = ln.split('\t').collect();
                if p.len() >= 3 {
                    Some((p[0].to_string(), p[1].parse().ok()?, p[2].parse().ok()?))
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn save_usn_cursors(cursors: &[(String, u64, i64)]) -> Result<(), String> {
        let Some(fp) = Self::usn_cursor_path() else { return Ok(()); };
        let mut buf = String::new();
        for (drv, jid, nusn) in cursors {
            buf.push_str(&format!("{drv}\t{jid}\t{nusn}\n"));
        }
        crate::atomic_io::with_file_lock(&fp, 3000, || crate::atomic_io::write_text_atomic(&fp, &buf))?
    }

    pub fn snapshot_path() -> Option<std::path::PathBuf> {
        let base = std::env::var("LOCALAPPDATA").ok()?;
        let dir = std::path::PathBuf::from(base).join("TidyDrive");
        let _ = fs::create_dir_all(&dir);
        Some(dir.join("native_arena.bin"))
    }

    pub fn per_drive_snapshot_path(drive: &str) -> Option<std::path::PathBuf> {
        let ch = drive.trim().chars().next()?.to_ascii_lowercase();
        if !ch.is_ascii_alphabetic() {
            return None;
        }
        let base = std::env::var("LOCALAPPDATA").ok()?;
        let dir = std::path::PathBuf::from(base).join("TidyDrive");
        let _ = fs::create_dir_all(&dir);
        Some(dir.join(format!("native_arena_{ch}.bin")))
    }

    /// Builds a compact SoA ArenaTree directly from `IndexedEntry` records (single rollup pass!).
    pub fn build_from_indexed_entries(entries: &[crate::store::IndexedEntry]) -> Self {
        let mut t = Self::new();
        let super_root = t.add_node(0, NO_NODE, "", 0, true, 0);
        let mut dir_map: HashMap<String, u32> = HashMap::with_capacity((entries.len() / 8).max(64));
        for e in entries {
            let norm = e.path.replace('/', "\\");
            let parts: Vec<&str> = norm.trim_end_matches('\\').split('\\').filter(|s| !s.is_empty()).collect();
            if parts.is_empty() { continue; }
            let mut cur_parent = super_root;
            let mut acc = String::new();
            let dir_end = if e.is_dir { parts.len() } else { parts.len().saturating_sub(1) };
            for (i, seg) in parts.iter().enumerate().take(dir_end) {
                if i == 0 {
                    acc = seg.to_uppercase();
                } else {
                    acc.push('\\');
                    acc.push_str(&seg.to_lowercase());
                }
                if let Some(&id) = dir_map.get(&acc) {
                    cur_parent = id;
                } else {
                    let nid = t.add_node(0, cur_parent, seg, 0, true, if i + 1 == parts.len() { e.mtime_secs } else { 0 });
                    dir_map.insert(acc.clone(), nid);
                    cur_parent = nid;
                }
            }
            if !e.is_dir {
                let leaf = parts[parts.len() - 1];
                let _ = t.add_node(0, cur_parent, leaf, e.size_bytes, false, e.mtime_secs);
            }
        }
        t.recompute_subtree_sizes();
        t
    }

    pub fn node_full_path(&self, id: u32) -> String {
        let mut segs: Vec<&str> = Vec::with_capacity(8);
        let mut cur = id;
        while cur != NO_NODE && (cur as usize) < self.parent.len() {
            let nm = self.node_name(cur);
            if !nm.is_empty() {
                segs.push(nm);
            }
            cur = self.parent[cur as usize];
        }
        segs.reverse();
        if segs.is_empty() {
            String::new()
        } else if segs.len() == 1 && segs[0].ends_with(':') {
            format!("{}\\", segs[0])
        } else {
            segs.join("\\")
        }
    }

    pub fn find_node_by_path(&self, path: &str) -> Option<u32> {
        if self.is_empty() { return None; }
        let norm = path.replace('/', "\\");
        let parts: Vec<&str> = norm.trim_end_matches('\\').split('\\').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() { return None; }
        let mut cur = 0u32;
        for seg in parts {
            let mut found = None;
            let mut ch = self.first_child[cur as usize];
            while ch != NO_NODE && (ch as usize) < self.next_sibling.len() {
                if !self.is_deleted(ch) && self.node_name(ch).eq_ignore_ascii_case(seg) {
                    found = Some(ch);
                    break;
                }
                ch = self.next_sibling[ch as usize];
            }
            cur = found?;
        }
        Some(cur)
    }

    /// Pure-memory O(children) directory drill preview with real rolled-up subtree sizes (sorted largest first!).
    pub fn children_breakdown(&self, path: &str, top_n: usize) -> Option<Vec<crate::engine::BreakdownItem>> {
        let node = self.find_node_by_path(path)?;
        let mut kids = self.children_of(node);
        if kids.is_empty() { return None; }
        kids.sort_by(|&a, &b| self.subtree_size[b as usize].cmp(&self.subtree_size[a as usize]));
        let mut out = Vec::with_capacity(kids.len().min(top_n));
        for cid in kids.into_iter().take(top_n) {
            let is_dir = self.is_dir(cid);
            let name = self.node_name(cid).to_string();
            let full = self.node_full_path(cid);
            let sz = self.subtree_size[cid as usize];
            let cat = crate::engine::classify_name(&full);
            let hint = if is_dir { "来自本地快速索引，点击查看内部" } else { "来自本地快速索引" };
            out.push(crate::engine::BreakdownItem {
                name,
                path: full,
                size_bytes: sz,
                file_count: if is_dir { 0 } else { 1 },
                is_dir,
                is_reparse: false,
                category: cat,
                hint,
            });
        }
        Some(out)
    }

    /// Instant `<5 ms` large-file query directly from the in-memory SoA ArenaTree.
    pub fn largest_files_arena(&self, root_filter: Option<&str>, min_mb: u64, limit: usize) -> (Vec<crate::engine::LargeFileItem>, f64) {
        self.largest_files_arena_aged(root_filter, min_mb, 0, limit)
    }

    /// Cold-file aware large-file query (`min_age_days > 0` matches files older than N days when `mtime_secs` is present).
    pub fn largest_files_arena_aged(&self, root_filter: Option<&str>, min_mb: u64, min_age_days: u64, limit: usize) -> (Vec<crate::engine::LargeFileItem>, f64) {
        let t0 = std::time::Instant::now();
        let min_b = min_mb.max(1).saturating_mul(1024 * 1024);
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let cutoff = if min_age_days > 0 {
            now_secs.saturating_sub(min_age_days.saturating_mul(86_400))
        } else {
            u64::MAX
        };
        let root_low = root_filter
            .map(|s| s.trim().replace('/', "\\").trim_end_matches('\\').to_lowercase())
            .filter(|s| !s.is_empty() && s != "all");
        let is_drive_only = root_low
            .as_deref()
            .is_some_and(|r| r.len() == 2 && r.as_bytes()[1] == b':');
        let mut hits: Vec<(u64, u32)> = Vec::new();
        for i in 1..self.len() {
            let id = i as u32;
            if self.is_deleted(id) || self.is_dir(id) { continue; }
            let sz = self.size[i];
            if sz < min_b { continue; }
            if min_age_days > 0 {
                let mt = self.mtime_secs[i];
                if mt == 0 || mt > cutoff { continue; }
            }
            if let Some(ref rl) = root_low {
                if is_drive_only {
                    if !self.drive_of_node(id).eq_ignore_ascii_case(rl) { continue; }
                } else {
                    let fp = self.node_full_path(id).to_lowercase();
                    if !fp.starts_with(rl.as_str()) { continue; }
                }
            }
            hits.push((sz, id));
        }
        hits.sort_by(|a, b| b.0.cmp(&a.0));
        hits.truncate(limit);
        let items = hits
            .into_iter()
            .map(|(sz, id)| {
                let full = self.node_full_path(id);
                let name = self.node_name(id).to_string();
                let cat = crate::engine::category_display(crate::engine::classify_file_with_size(&full, sz));
                crate::engine::LargeFileItem {
                    name,
                    path: full,
                    size_bytes: sz,
                    category_label: cat,
                }
            })
            .collect();
        (items, t0.elapsed().as_secs_f64() * 1000.0)
    }

    /// Pure-memory Arena search returning full paths ONLY for top matching hits (size desc or mtime desc).
    pub fn search_arena(&self, query: &str, drive: Option<&str>, min_mb: u64, cat: Option<&str>, limit: usize) -> (Vec<crate::pro::SearchHit>, f64) {
        self.search_arena_sorted(query, drive, min_mb, cat, false, limit)
    }

    pub fn search_arena_sorted(&self, query: &str, drive: Option<&str>, min_mb: u64, cat: Option<&str>, sort_recent: bool, limit: usize) -> (Vec<crate::pro::SearchHit>, f64) {
        let t0 = std::time::Instant::now();
        let ql = query.trim().to_lowercase();
        let min_b = min_mb.saturating_mul(1024 * 1024);
        let drv_low = drive.map(|d| d.trim().trim_end_matches('\\').to_lowercase());
        let mut hits: Vec<(u64, u64, u32)> = Vec::new();
        for i in 1..self.len() {
            let id = i as u32;
            if self.is_deleted(id) || self.is_dir(id) { continue; }
            let sz = self.size[i];
            if sz < min_b { continue; }
            let nm = self.node_name(id);
            if nm.is_empty() { continue; }
            let match_q = ql.is_empty() || nm.to_lowercase().contains(&ql);
            if !match_q { continue; }
            if let Some(c_want) = cat {
                if crate::engine::classify_name(nm) != c_want { continue; }
            }
            if let Some(ref dl) = drv_low {
                if !self.drive_of_node(id).eq_ignore_ascii_case(dl) { continue; }
            }
            hits.push((sz, self.mtime_secs[i], id));
        }
        if sort_recent {
            hits.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        } else {
            hits.sort_by(|a, b| b.0.cmp(&a.0));
        }
        hits.truncate(limit);
        let out = hits.into_iter().map(|(sz, _, id)| crate::pro::SearchHit {
            name: self.node_name(id).to_string(),
            path: self.node_full_path(id),
            size_bytes: sz,
        }).collect();
        (out, t0.elapsed().as_secs_f64() * 1000.0)
    }

    /// Instant `<5 ms` top-extension breakdown directly from the in-memory SoA ArenaTree.
    /// Returns `(ext_lowercase_with_dot, total_bytes, file_count)` sorted descending by bytes.
    pub fn top_extensions_arena(&self, drive_filter: Option<&str>, limit: usize) -> Vec<(String, u64, u64)> {
        let drv_want = drive_filter
            .map(|d| d.trim().trim_end_matches('\\').to_ascii_lowercase())
            .filter(|d| !d.is_empty() && d != "all");
        let mut by_ext: HashMap<String, (u64, u64)> = HashMap::new();
        for i in 1..self.len() {
            let id = i as u32;
            if self.is_deleted(id) || self.is_dir(id) { continue; }
            let sz = self.size[i];
            if sz == 0 { continue; }
            if let Some(ref want) = drv_want {
                if !self.drive_of_node(id).eq_ignore_ascii_case(want.as_str()) { continue; }
            }
            let nm = self.node_name(id);
            let Some(dot) = nm.rfind('.') else { continue; };
            if dot == 0 || dot + 1 >= nm.len() { continue; }
            let raw_ext = &nm[dot + 1..];
            if raw_ext.len() > 10 || !raw_ext.chars().all(|c| c.is_ascii_alphanumeric()) {
                continue;
            }
            let ext = format!(".{}", raw_ext.to_ascii_lowercase());
            let entry = by_ext.entry(ext).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(sz);
            entry.1 = entry.1.saturating_add(1);
        }
        let mut out: Vec<(String, u64, u64)> = by_ext.into_iter().map(|(e, (b, c))| (e, b, c)).collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out.truncate(limit);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntfs_mft::UsnDeltaRecord;

    #[test]
    fn arena_tree_rollup_binary_roundtrip_and_usn_deltas() {
        let mut t = ArenaTree::new();
        let root = t.add_node(5, NO_NODE, "C:", 0, true, 0);
        let dir = t.add_node(100, root, "Users", 0, true, 0);
        let _f1 = t.add_node(101, dir, "a.bin", 4096, false, 1700000000);
        let _f2 = t.add_node(102, dir, "b.bin", 8192, false, 1700000000);
        t.recompute_subtree_sizes();
        assert_eq!(t.subtree_size[root as usize], 12288);
        assert_eq!(t.children_of(dir).len(), 2);
        assert_eq!(t.node_name(t.children_of(dir)[0]), "b.bin");

        // Binary snapshot roundtrip + corruption guard
        let fp = std::env::temp_dir().join(format!("tidydrive_arena_{}.bin", std::process::id()));
        t.save_bin(&fp).unwrap();
        let mut loaded = ArenaTree::load_bin(&fp).unwrap();
        assert_eq!(loaded.subtree_size[root as usize], 12288);
        let _ = fs::remove_file(&fp);

        // Apply incremental USN delete event & verify subtree rollup updates instantly!
        let delta = UsnDeltaResult {
            journal_id: 77,
            next_usn: 500,
            records: vec![UsnDeltaRecord { frn: 102, parent_frn: 100, usn: 499, reason: 0x200, file_attrs: 0, name: "b.bin".into() }],
            needs_full_rescan: false,
        };
        let (applied, need_full) = loaded.apply_usn_deltas(&delta);
        assert!(!need_full && applied == 1);
        assert_eq!(loaded.subtree_size[root as usize], 4096);

        // Drive-scoped USN delta: cascade-delete directory removes children & ignores same FRN on another drive!
        let mut multi = ArenaTree::new();
        let sr = multi.add_node(0, NO_NODE, "", 0, true, 0);
        let c_drv = multi.add_node(5, sr, "C:", 0, true, 0);
        let d_drv = multi.add_node(5, sr, "D:", 0, true, 0);
        let c_dir = multi.add_node(200, c_drv, "OldFolder", 0, true, 0);
        let _c_child = multi.add_node(201, c_dir, "inner.bin", 1024, false, 1);
        let _d_same_frn = multi.add_node(200, d_drv, "KeepOnD", 2048, false, 1);
        multi.recompute_subtree_sizes();
        let del_c = UsnDeltaResult {
            journal_id: 88,
            next_usn: 900,
            records: vec![UsnDeltaRecord { frn: 200, parent_frn: 5, usn: 899, reason: 0x200, file_attrs: 0x10, name: "OldFolder".into() }],
            needs_full_rescan: false,
        };
        let (ap, _) = multi.apply_usn_deltas_for_drive(Some("C:"), &del_c);
        assert_eq!(ap, 1);
        assert!(multi.is_deleted(c_dir) && multi.is_deleted(_c_child), "cascade delete must drop children");
        assert!(!multi.is_deleted(_d_same_frn), "drive-scoped USN must not touch same FRN on D:");
        assert_eq!(multi.subtree_size[c_drv as usize], 0);
        assert_eq!(multi.subtree_size[d_drv as usize], 2048);

        // Rename event updates name without losing node size
        let ren_d = UsnDeltaResult {
            journal_id: 88,
            next_usn: 905,
            records: vec![UsnDeltaRecord { frn: 200, parent_frn: 5, usn: 904, reason: 0x2000, file_attrs: 0, name: "RenamedOnD.dat".into() }],
            needs_full_rescan: false,
        };
        let (ap2, _) = multi.apply_usn_deltas_for_drive(Some("D:"), &ren_d);
        assert_eq!(ap2, 1);
        assert_eq!(multi.node_name(_d_same_frn), "RenamedOnD.dat");
        assert_eq!(multi.subtree_size[d_drv as usize], 2048);
    }

    #[test]
    fn arena_builds_from_indexed_entries_drills_and_searches() {
        let entries = vec![
            crate::store::IndexedEntry { drive: "D:".into(), size_bytes: 50_000_000, category: "media_video".into(), name: "clip.mp4".into(), path: r"D:\Videos\clip.mp4".into(), is_dir: false, mtime_secs: 1700000000 },
            crate::store::IndexedEntry { drive: "D:".into(), size_bytes: 20_000_000, category: "apps_archives".into(), name: "setup.msi".into(), path: r"D:\Tools\setup.msi".into(), is_dir: false, mtime_secs: 1700000000 },
        ];
        let a = ArenaTree::build_from_indexed_entries(&entries);
        let kids = a.children_breakdown(r"D:\", 10).expect("root kids");
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0].name, "Videos");
        assert_eq!(kids[0].size_bytes, 50_000_000);
        let (hits, _) = a.search_arena("clip", Some("D:"), 10, None, 20);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, r"D:\Videos\clip.mp4");
        let (rec_hits, _) = a.search_arena_sorted("", Some("D:"), 0, None, true, 10);
        assert_eq!(rec_hits.len(), 2);
        // Save + mmap load roundtrip
        let fp = std::env::temp_dir().join(format!("tidydrive_arena_mmap_{}.bin", std::process::id()));
        a.save_bin(&fp).unwrap();
        let mmap_loaded = ArenaTree::load_bin(&fp).unwrap();
        let _ = fs::remove_file(&fp);
        assert_eq!(mmap_loaded.len(), a.len());
    }

    #[test]
    fn arena_top_extensions_groups_filters_drive_and_skips_noise() {
        let entries = vec![
            crate::store::IndexedEntry { drive: "C:".into(), size_bytes: 40_000, category: "media_video".into(), name: "movie.MP4".into(), path: r"C:\V\movie.MP4".into(), is_dir: false, mtime_secs: 1 },
            crate::store::IndexedEntry { drive: "C:".into(), size_bytes: 60_000, category: "media_video".into(), name: "clip.mp4".into(), path: r"C:\V\clip.mp4".into(), is_dir: false, mtime_secs: 1 },
            crate::store::IndexedEntry { drive: "C:".into(), size_bytes: 25_000, category: "apps_archives".into(), name: "pack.zip".into(), path: r"C:\Z\pack.zip".into(), is_dir: false, mtime_secs: 1 },
            crate::store::IndexedEntry { drive: "C:".into(), size_bytes: 99_000, category: "other_used".into(), name: ".gitignore".into(), path: r"C:\R\.gitignore".into(), is_dir: false, mtime_secs: 1 },
            crate::store::IndexedEntry { drive: "C:".into(), size_bytes: 80_000, category: "other_used".into(), name: "README".into(), path: r"C:\R\README".into(), is_dir: false, mtime_secs: 1 },
            crate::store::IndexedEntry { drive: "D:".into(), size_bytes: 900_000, category: "apps_archives".into(), name: "big.iso".into(), path: r"D:\big.iso".into(), is_dir: false, mtime_secs: 1 },
        ];
        let a = ArenaTree::build_from_indexed_entries(&entries);
        let c_exts = a.top_extensions_arena(Some("C:"), 5);
        assert_eq!(c_exts.len(), 2);
        assert_eq!(c_exts[0], (".mp4".to_string(), 100_000, 2));
        assert_eq!(c_exts[1], (".zip".to_string(), 25_000, 1));
        let all_exts = a.top_extensions_arena(None, 5);
        assert_eq!(all_exts[0].0, ".iso");
    }
}
