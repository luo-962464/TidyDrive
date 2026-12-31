//! Same-volume zero-copy 7-day Reversible Quarantine Vault.
//!
//! Solves the fatal Windows Recycle Bin size-limit flaw (where 35 GB caches are silently forced
//! into permanent deletion): items move instantaneously via same-volume `rename()` into
//! `<Drive>:\.TidyDrive_Quarantine\<id>\payload`, allowing 7 days of real-world app verification,
//! 1-second lossless rollback, or explicit permanent purge after expiry.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::atomic_io;
use crate::extras;
use crate::native_cleanup;
use crate::win_native;

pub const VAULT_DIR_NAME: &str = ".TidyDrive_Quarantine";
pub const DEFAULT_TTL_DAYS: u64 = 7;

#[derive(Debug, Clone)]
pub struct QuarantineItem {
    pub id: String,
    pub orig_path: String,
    pub quar_path: String,
    pub bytes: u64,
    pub created_ts: u64,
    pub expires_ts: u64,
    pub reason: String,
    pub status: String, // "quarantined" | "restored" | "purged"
}

fn index_file_path() -> Option<PathBuf> {
    let base = if cfg!(test) {
        std::env::temp_dir().join(format!("tidydrive_quar_idx_{}", std::process::id()))
    } else {
        PathBuf::from(std::env::var("LOCALAPPDATA").ok()?).join("TidyDrive")
    };
    let _ = fs::create_dir_all(&base);
    Some(base.join("native_quarantine.tsv"))
}

fn clean_field(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ")
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn load_all_from(fp: &Path) -> Vec<QuarantineItem> {
    let Ok(txt) = fs::read_to_string(fp) else { return Vec::new(); };
    let mut out = Vec::new();
    for line in txt.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() >= 8 {
            out.push(QuarantineItem {
                id: p[0].to_string(),
                orig_path: p[1].to_string(),
                quar_path: p[2].to_string(),
                bytes: p[3].parse().unwrap_or(0),
                created_ts: p[4].parse().unwrap_or(0),
                expires_ts: p[5].parse().unwrap_or(0),
                reason: p[6].to_string(),
                status: p[7].to_string(),
            });
        }
    }
    out
}

fn save_all_to(fp: &Path, items: &[QuarantineItem]) -> Result<(), String> {
    let mut out = String::with_capacity(items.len() * 128);
    for it in items {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            clean_field(&it.id),
            clean_field(&it.orig_path),
            clean_field(&it.quar_path),
            it.bytes,
            it.created_ts,
            it.expires_ts,
            clean_field(&it.reason),
            clean_field(&it.status),
        ));
    }
    atomic_io::with_file_lock(fp, 4000, || atomic_io::write_text_atomic(fp, &out))?
}

pub fn load_active_quarantine() -> Vec<QuarantineItem> {
    let Some(fp) = index_file_path() else { return Vec::new(); };
    let mut all = load_all_from(&fp);
    if recover_orphan_slots_into(&mut all) {
        let _ = save_all_to(&fp, &all);
    }
    let mut items: Vec<QuarantineItem> = all
        .into_iter()
        .filter(|it| (it.status == "quarantined" || it.status == "purging") && Path::new(&it.quar_path).exists())
        .collect();
    items.sort_by(|a, b| b.created_ts.cmp(&a.created_ts));
    items
}

fn parse_meta_txt(meta_p: &Path, payload_p: &Path) -> Option<QuarantineItem> {
    let txt = fs::read_to_string(meta_p).ok()?;
    let mut id = String::new();
    let mut orig = String::new();
    let mut bytes = 0u64;
    let mut created = 0u64;
    let mut expires = 0u64;
    let mut reason = String::new();
    for line in txt.lines() {
        if let Some(v) = line.strip_prefix("id=") { id = v.trim().to_string(); }
        else if let Some(v) = line.strip_prefix("orig=") { orig = v.trim().to_string(); }
        else if let Some(v) = line.strip_prefix("bytes=") { bytes = v.trim().parse().unwrap_or(0); }
        else if let Some(v) = line.strip_prefix("created=") { created = v.trim().parse().unwrap_or(0); }
        else if let Some(v) = line.strip_prefix("expires=") { expires = v.trim().parse().unwrap_or(0); }
        else if let Some(v) = line.strip_prefix("reason=") { reason = v.trim().to_string(); }
    }
    if id.is_empty() || orig.is_empty() { return None; }
    Some(QuarantineItem {
        id,
        orig_path: orig,
        quar_path: payload_p.to_string_lossy().into_owned(),
        bytes,
        created_ts: created,
        expires_ts: expires,
        reason: if reason.is_empty() { "断电/中断后自动找回的隔离项".into() } else { reason },
        status: "quarantined".into(),
    })
}

/// Scans `<Drive>:\.TidyDrive_Quarantine\q_*` for payloads missing from the TSV index
/// (e.g. if power failed between `rename(src, payload)` and saving `native_quarantine.tsv`).
pub(crate) fn recover_orphan_slots_in_drive(drive_root: &Path, all: &mut Vec<QuarantineItem>) -> bool {
    let vdir = drive_root.join(VAULT_DIR_NAME);
    let Ok(rd) = fs::read_dir(&vdir) else { return false; };
    let mut changed = false;
    for ent in rd.flatten() {
        let slot = ent.path();
        if !slot.is_dir() || native_cleanup::is_reparse_point_path(&slot) { continue; }
        let payload = slot.join("payload");
        let meta = slot.join("meta.txt");
        if !payload.exists() || !meta.is_file() { continue; }
        if let Some(item) = parse_meta_txt(&meta, &payload) {
            if !all.iter().any(|x| x.id == item.id) {
                all.push(item);
                changed = true;
            }
        }
    }
    changed
}

fn recover_orphan_slots_into(all: &mut Vec<QuarantineItem>) -> bool {
    let mut changed = false;
    for drv in win_native::list_fixed_drives() {
        if recover_orphan_slots_in_drive(Path::new(&format!("{drv}\\")), all) {
            changed = true;
        }
    }
    changed
}

pub fn remaining_days(it: &QuarantineItem) -> i64 {
    let now = now_secs() as i64;
    let exp = it.expires_ts as i64;
    if exp <= now { 0 } else { ((exp - now) + 86399) / 86400 }
}

fn is_strictly_inside_vault(p: &Path) -> bool {
    let norm = native_cleanup::normalize_win_path_strict(p);
    norm.contains(&format!("\\{}\\", VAULT_DIR_NAME.to_lowercase()))
        && !native_cleanup::is_reparse_point_path(p)
}

fn drive_root_for(p: &Path) -> Result<PathBuf, String> {
    let s = p.to_string_lossy();
    if s.len() >= 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':' {
        Ok(PathBuf::from(format!("{}\\", &s[..2].to_uppercase())))
    } else {
        Err("仅支持本地盘符路径（C:/D:/E:/F:…）".into())
    }
}

/// Zero-copy same-volume quarantine: instant `rename()` into `<Drive>:\.TidyDrive_Quarantine\<id>\payload`.
pub fn quarantine_path(
    orig_raw: &str,
    reason: &str,
    exclusions: &[String],
    ttl_days: u64,
) -> Result<QuarantineItem, String> {
    let src = Path::new(orig_raw.trim());
    if !src.exists() {
        return Err("路径不存在，无法隔离".into());
    }
    if native_cleanup::is_reparse_point_path(src) {
        return Err("软连接 / Junction 不可隔离，请到搬家页管理".into());
    }
    if native_cleanup::is_game_or_program_asset_blocked(src) {
        return Err("命中游戏/已安装软件资产保护，禁止移入暂存箱".into());
    }
    if src.is_dir() && native_cleanup::contains_nested_reparse_point(src) {
        return Err("目录内部包含软连接 / Junction，已阻断隔离以防误伤目标盘".into());
    }
    if native_cleanup::is_cloud_placeholder(src) {
        return Err("OneDrive/云盘按需占位符不可隔离".into());
    }
    if native_cleanup::hits_user_exclusions(src, exclusions) || !native_cleanup::is_safe_to_recycle(src) {
        return Err("命中安全护栏或用户白名单，禁止隔离".into());
    }
    if native_cleanup::normalize_win_path_strict(src).contains(&VAULT_DIR_NAME.to_lowercase()) {
        return Err("该路径已在隔离仓内".into());
    }
    let bytes = if src.is_dir() {
        win_native::measure_dir_fast(src, 30_000).total_bytes
    } else {
        fs::metadata(src).map(|m| m.len()).unwrap_or(0)
    };
    let drv_root = drive_root_for(src)?;
    let now = now_secs();
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let id = format!("q_{now}_{nanos}");
    let slot_dir = drv_root.join(VAULT_DIR_NAME).join(&id);
    fs::create_dir_all(&slot_dir).map_err(|e| format!("创建隔离仓失败: {e}"))?;
    let payload = slot_dir.join("payload");

    let item = QuarantineItem {
        id: id.clone(),
        orig_path: src.to_string_lossy().into_owned(),
        quar_path: payload.to_string_lossy().into_owned(),
        bytes,
        created_ts: now,
        expires_ts: now.saturating_add(ttl_days.max(1) * 86400),
        reason: reason.to_string(),
        status: "quarantined".into(),
    };
    // Write meta.txt BEFORE rename() so there is zero microsecond window where a power loss
    // leaves an unidentifiable payload inside `.TidyDrive_Quarantine` (W4).
    let meta_txt = format!(
        "id={}\norig={}\nbytes={}\ncreated={}\nexpires={}\nreason={}\n",
        item.id, item.orig_path, item.bytes, item.created_ts, item.expires_ts, item.reason
    );
    if let Err(e) = atomic_io::write_text_atomic(&slot_dir.join("meta.txt"), &meta_txt) {
        let _ = fs::remove_dir_all(&slot_dir);
        return Err(format!("写入隔离元数据失败（可能磁盘空间不足）: {e}"));
    }

    if let Err(e) = atomic_io::rename_path_with_retry(src, &payload, 5) {
        let _ = fs::remove_dir_all(&slot_dir);
        return Err(format!("同盘隔离失败（可能有软件正在占用文件，请先关闭后重试）: {e}"));
    }

    if let Some(fp) = index_file_path() {
        let mut all = load_all_from(&fp);
        all.insert(0, item.clone());
        let _ = save_all_to(&fp, &all);
    }
    extras::append_ledger("移入隔离仓", &item.orig_path, bytes, &format!("TTL={}d {reason}", ttl_days.max(1)));
    Ok(item)
}

/// 1-second lossless rollback from vault back to original location (never overwrites non-empty target!).
pub fn restore_quarantine_item(id: &str) -> Result<String, String> {
    let fp = index_file_path().ok_or("未找到 LOCALAPPDATA")?;
    let mut all = load_all_from(&fp);
    let pos = all.iter().position(|it| it.id == id && it.status == "quarantined")
        .ok_or_else(|| {
            if all.iter().any(|it| it.id == id && it.status == "purging") {
                "该隔离项上次清空时被中断（可能已半删），已禁止恢复；请点「彻底删除」清理残骸".to_string()
            } else {
                "未找到对应的隔离记录".to_string()
            }
        })?;
    let qp = PathBuf::from(&all[pos].quar_path);
    let op = PathBuf::from(&all[pos].orig_path);
    if !qp.exists() || !is_strictly_inside_vault(&qp) {
        return Err("隔离仓载荷缺失或校验失败".into());
    }
    if op.exists() {
        if op.is_dir() {
            let nonempty = fs::read_dir(&op).map(|mut r| r.next().is_some()).unwrap_or(true);
            if nonempty {
                return Err("原位置已有新的非空文件夹，为防覆盖已取消恢复".into());
            }
            let _ = fs::remove_dir(&op);
        } else {
            return Err("原位置已存在同名文件，为防覆盖已取消恢复".into());
        }
    }
    if let Some(par) = op.parent() {
        let _ = fs::create_dir_all(par);
    }
    atomic_io::rename_path_with_retry(&qp, &op, 5)
        .map_err(|e| format!("恢复失败: {e}"))?;
    if let Some(slot_dir) = qp.parent() {
        let _ = fs::remove_dir_all(slot_dir);
    }
    let orig = all[pos].orig_path.clone();
    let bytes = all[pos].bytes;
    all[pos].status = "restored".into();
    let _ = save_all_to(&fp, &all);
    extras::append_ledger("隔离仓恢复", &orig, bytes, "已原位无损恢复");
    Ok(orig)
}

/// Permanently deletes ONE quarantined payload after strict vault-boundary verification.
/// Uses a two-phase WAL status (`"purging"`) before physical deletion so interrupted purges
/// are never mistakenly restored as half-deleted wreckage.
pub fn purge_quarantine_item(id: &str) -> Result<u64, String> {
    let fp = index_file_path().ok_or("未找到 LOCALAPPDATA")?;
    let mut all = load_all_from(&fp);
    let pos = all.iter().position(|it| it.id == id && (it.status == "quarantined" || it.status == "purging"))
        .ok_or("未找到对应的隔离记录")?;
    let qp = PathBuf::from(&all[pos].quar_path);
    if !is_strictly_inside_vault(&qp) {
        return Err("安全护栏阻断：目标路径不在 .TidyDrive_Quarantine 仓内或为联接点".into());
    }
    let bytes = all[pos].bytes;
    let orig = all[pos].orig_path.clone();
    // Phase 1 (WAL): mark as "purging" on disk BEFORE any irreversible delete.
    all[pos].status = "purging".into();
    let _ = save_all_to(&fp, &all);

    if qp.is_dir() {
        fs::remove_dir_all(&qp).map_err(|e| format!("彻底删除失败: {e}"))?;
    } else if qp.is_file() {
        fs::remove_file(&qp).map_err(|e| format!("彻底删除失败: {e}"))?;
    }
    if let Some(slot_dir) = qp.parent() {
        let _ = fs::remove_dir_all(slot_dir);
    }
    // Phase 2 (commit): finalize as "purged".
    all[pos].status = "purged".into();
    let _ = save_all_to(&fp, &all);
    extras::append_ledger("隔离仓清空", &orig, bytes, "到期/确认彻底释放物理空间");
    Ok(bytes)
}

/// Permanently purges all items whose TTL has expired.
pub fn purge_expired_quarantine() -> (usize, u64) {
    let now = now_secs();
    let expired_ids: Vec<String> = load_active_quarantine()
        .into_iter()
        .filter(|it| it.expires_ts <= now)
        .map(|it| it.id)
        .collect();
    let mut count = 0usize;
    let mut bytes = 0u64;
    for id in expired_ids {
        if let Ok(b) = purge_quarantine_item(&id) {
            count += 1;
            bytes = bytes.saturating_add(b);
        }
    }
    (count, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarantine_roundtrip_restore_and_purge_strictly_enforced() {
        let base = std::env::temp_dir().join(format!("tidydrive_quar_unit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let target = base.join("cache_demo");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("a.tmp"), vec![9u8; 4096]).unwrap();

        // Quarantining System32 or excluded path must fail!
        assert!(quarantine_path(r"C:\Windows\System32", "test", &[], 7).is_err());
        assert!(quarantine_path(&target.to_string_lossy(), "test", &[target.to_string_lossy().into_owned()], 7).is_err());

        // Roundtrip: quarantine -> verify gone & vaulted -> restore -> verify back intact
        let it = quarantine_path(&target.to_string_lossy(), "unit test", &[], 7).expect("quarantine ok");
        assert!(!target.exists());
        assert!(Path::new(&it.quar_path).exists());
        assert_eq!(it.bytes, 4096);
        assert!(remaining_days(&it) >= 6);

        let restored = restore_quarantine_item(&it.id).expect("restore ok");
        assert_eq!(PathBuf::from(&restored), target);
        assert!(target.join("a.tmp").is_file());

        // Re-quarantine -> permanent purge releases payload cleanly
        let it2 = quarantine_path(&target.to_string_lossy(), "purge test", &[], 7).expect("quarantine 2 ok");
        let freed = purge_quarantine_item(&it2.id).expect("purge ok");
        assert_eq!(freed, 4096);
        assert!(!Path::new(&it2.quar_path).exists());

        let _ = fs::remove_dir_all(&base);
        if let Some(fp) = index_file_path() {
            let _ = fs::remove_file(fp);
        }
    }

    #[test]
    fn wal_purging_blocks_restore_and_orphan_meta_recovers() {
        let fp = index_file_path().expect("idx");
        let base = std::env::temp_dir().join(format!("tidydrive_quar_wal_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let slot = base.join(VAULT_DIR_NAME).join("q_orphan_test");
        let payload = slot.join("payload");
        fs::create_dir_all(&payload).unwrap();
        fs::write(payload.join("x.bin"), vec![1u8; 64]).unwrap();
        fs::write(slot.join("meta.txt"), "id=q_orphan_test\norig=D:\\Fake\\Orphan\nbytes=64\ncreated=1\nexpires=9999999999\nreason=crash test\n").unwrap();

        let mut all = Vec::new();
        assert!(recover_orphan_slots_in_drive(&base, &mut all));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, "q_orphan_test");
        assert!(!recover_orphan_slots_in_drive(&base, &mut all), "idempotent recovery");

        all[0].status = "purging".into();
        save_all_to(&fp, &all).unwrap();
        let err = restore_quarantine_item("q_orphan_test").expect_err("purging must block restore");
        assert!(err.contains("禁止恢复"), "got: {err}");

        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_file(fp);
    }

    #[test]
    fn quarantine_blocks_game_and_program_assets() {
        let fake_game = PathBuf::from(r"C:\SteamLibrary\steamapps\common\DemoGame");
        assert!(native_cleanup::is_game_or_program_asset_blocked(&fake_game));
    }
}
