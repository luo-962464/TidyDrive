//! Background thread spawners & BgMsg event drain for App.

use super::*;

#[link(name = "kernel32")]
extern "system" {
    fn SetThreadExecutionState(es_flags: u32) -> u32;
}

/// Prevents Windows auto-sleep while long migration or cleanup threads are active.
/// Automatically restores normal power policy on drop (even if returning early).
struct SleepGuard;
impl SleepGuard {
    fn acquire() -> Self {
        const ES_CONTINUOUS: u32 = 0x8000_0000;
        const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED); }
        Self
    }
}
impl Drop for SleepGuard {
    fn drop(&mut self) {
        const ES_CONTINUOUS: u32 = 0x8000_0000;
        unsafe { SetThreadExecutionState(ES_CONTINUOUS); }
    }
}

impl App {
    pub(crate) fn spawn_guarded<F>(&self, task: &'static str, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let tx = self.tx.clone();
        self.task_mgr.spawn_panic_safe(task, f, move |t, msg| {
            let _ = tx.send(BgMsg::WorkerPanic { task: t, msg });
        });
    }

    pub(crate) fn spawn_mig_safety_check(&mut self, confirm_after: bool) {
        self.mig_safety_seq = self.mig_safety_seq.wrapping_add(1);
        let seq = self.mig_safety_seq;
        self.mig_safety_confirm_seq = if confirm_after { Some(seq) } else { None };
        let src = self.mig_custom_src.clone();
        let dst = self.mig_custom_dst.clone();
        let tx = self.tx.clone();
        self.spawn_guarded("mig_safety", move || {
            let rows = migrator::inspect_migration_safety(&src, &dst);
            let _ = tx.send(BgMsg::MigSafetyReady { seq, rows });
        });
    }

    pub(crate) fn spawn_ledger_refresh(&self, limit: usize) {
        let tx = self.tx.clone();
        self.spawn_guarded("ledger", move || {
            let entries = extras::load_ledger(limit);
            let _ = tx.send(BgMsg::LedgerReady { entries });
        });
    }

    pub(crate) fn spawn_overview_refresh(&self) {
        let tx = self.tx.clone();
        self.spawn_guarded("overview", move || {
            let drives: Vec<VolumeStats> = win_native::list_fixed_drives()
                .into_iter()
                .filter_map(|d| win_native::get_volume_stats(&d))
                .collect();
            let dnames: Vec<String> = drives.iter().map(|d| d.drive.clone()).collect();
            let rb_pol = native_cleanup::inspect_recycle_bin_policy(&dnames);
            let (mut i, mut b) = (0u64, 0u64);
            for d in &drives {
                if let Some(q) = win_native::query_recycle_bin(Some(&d.drive)) {
                    i += q.items;
                    b += q.bytes;
                }
            }
            let _ = tx.send(BgMsg::Overview { drives, rb: RecycleBinStats { items: i, bytes: b }, rb_pol });
        });
    }

    pub(crate) fn spawn_breakdown(&mut self, drive: &str) {
        self.active_drive = drive.to_string();
        self.drill_path = format!("{drive}\\");
        self.drill_mode = DrillMode::Folders;
        self.snapshots = engine::load_snapshots(drive);
        if let Some(c) = self.bd_cache.get(drive).cloned().or_else(|| store::load_ui_breakdown_cache(drive)) {
            self.drill_items = c.items.clone();
            self.drill_ms = c.elapsed_ms;
            self.breakdown = Some(c);
        }
        self.bd_busy = true;
        self.reset_scroll(0.0);
        let d = drive.to_string();
        let tx = self.tx.clone();
        let elev = self.is_elevated;
        let cancel = self.cancel_flag.clone();
        let epoch = self.cancel_epoch;
        self.spawn_guarded("breakdown", move || {
            let usn = ntfs_mft::query_usn_status(&d);
            let _ = tx.send(BgMsg::Usn(usn));
            if cancel.load(Ordering::Relaxed) { return; }
            if elev {
                if let Ok(mft) = ntfs_mft::scan_drive_mft(&d) {
                    if !cancel.load(Ordering::Relaxed) {
                        let _ = tx.send(BgMsg::Breakdown {
                            epoch,
                            bd: mft.breakdown,
                            used_mft: true,
                            mft_recs: mft.record_count,
                            mft_index: mft.index_entries,
                            mft_arena: mft.arena,
                            mft_usn: mft.usn_journal,
                        });
                    }
                    return;
                }
            }
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(BgMsg::Breakdown {
                    epoch,
                    bd: engine::scan_drive_breakdown(&d),
                    used_mft: false,
                    mft_recs: 0,
                    mft_index: Vec::new(),
                    mft_arena: None,
                    mft_usn: None,
                });
            }
        });
    }

    /// Layer 5 hover prewarm: quietly fills `drill_cache` after >120ms hover without flashing UI.
    pub(crate) fn spawn_drill_prewarm(&self, path: &str) {
        if self.bd_busy { return; }
        let key = path.trim_end_matches('\\').to_lowercase();
        if self.drill_cache.get(&key).is_some_and(|(ts, _, _)| ts.elapsed().as_secs() < 60) {
            return;
        }
        if !Path::new(path).is_dir() { return; }
        let p = path.to_string();
        let excl = self.exclusions.clone();
        let tx = self.tx.clone();
        self.spawn_guarded("drill_prewarm", move || {
            let (items, elapsed_ms) = engine::list_children_measured_opts(Path::new(&p), 6_000, 20, &excl, None);
            let _ = tx.send(BgMsg::DrillPrewarm { path: p, items, elapsed_ms });
        });
    }

    pub(crate) fn spawn_prewarm_drives(&self) {
        let targets: Vec<String> = self
            .drives
            .iter()
            .filter(|d| !d.drive.eq_ignore_ascii_case(&self.active_drive))
            .take(3)
            .map(|d| d.drive.clone())
            .collect();
        if targets.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        let elev = self.is_elevated;
        self.spawn_guarded("prewarm", move || {
            thread::sleep(Duration::from_millis(1500));
            for d in targets {
                let bd = if elev {
                    ntfs_mft::scan_drive_mft(&d)
                        .map(|m| m.breakdown)
                        .unwrap_or_else(|_| engine::scan_drive_breakdown(&d))
                } else {
                    engine::scan_drive_breakdown(&d)
                };
                let _ = tx.send(BgMsg::BreakdownPrewarm { drive: d, bd });
            }
        });
    }

    pub(crate) fn refresh_recycle_bin_now(&mut self) {
        let mut total_i = 0u64;
        let mut total_b = 0u64;
        let mut per = Vec::with_capacity(self.all_drives.len());
        for d in &self.all_drives {
            if let Some(q) = win_native::query_recycle_bin(Some(d)) {
                total_i += q.items;
                total_b += q.bytes;
                per.push((d.clone(), q));
            }
        }
        self.recycle_bin = RecycleBinStats { items: total_i, bytes: total_b };
        self.rb_per_drive = per;
    }

    pub(crate) fn spawn_drill(&mut self, path: &str, dir: f32) {
        self.drill_path = path.to_string();
        self.drill_cancel.store(true, Ordering::Relaxed);
        self.drill_cancel = Arc::new(AtomicBool::new(false));
        self.drill_epoch = self.drill_epoch.wrapping_add(1);
        let key = path.trim_end_matches('\\').to_lowercase();
        if let Some((ts, cached, ms)) = self.drill_cache.get(&key) {
            if ts.elapsed().as_secs() < 60 {
                self.drill_items = cached.clone();
                self.drill_ms = *ms;
                self.bd_busy = false;
                // Instant cache hit -> smooth directional slide
                self.reset_scroll(dir);
                return;
            }
        }
        // Cache miss -> ZERO horizontal bounce so the list doesn't "jitter" before real sizes arrive.
        self.reset_scroll(0.0);
        if let Some(arena_kids) = self.arena.as_ref().and_then(|a| a.children_breakdown(path, 60)) {
            self.drill_items = arena_kids;
            self.drill_ms = 0.4;
        } else {
            let (mut shallow, sh_ms) = engine::list_children_shallow(Path::new(path), 60);
            shallow.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
            self.drill_items = shallow;
            self.drill_ms = sh_ms;
        }
        self.bd_busy = true;
        let p = path.to_string();
        let excl = self.exclusions.clone();
        let cancel = self.drill_cancel.clone();
        let tx = self.tx.clone();
        let epoch = self.drill_epoch;
        self.spawn_guarded("drill", move || {
            let (items, elapsed_ms) = engine::list_children_measured_opts(Path::new(&p), 14_000, 30, &excl, Some(&cancel));
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(BgMsg::Children { epoch, path: p, items, elapsed_ms, is_exp: false });
            }
        });
    }

    pub(crate) fn spawn_drill_files(&mut self) {
        self.bd_busy = true;
        self.reset_scroll(0.0);
        let p = self.drill_path.clone();
        let min_mb = self.large_min_mb.min(50);
        let tx = self.tx.clone();
        let epoch = self.drill_epoch;
        self.spawn_guarded("drill", move || {
            let (files, elapsed_ms) = engine::scan_large_files(Path::new(&p), min_mb, 40);
            let _ = tx.send(BgMsg::DrillLarge { epoch, path: p, files, elapsed_ms });
        });
    }

    pub(crate) fn spawn_exp_tree(&mut self, path: &str) {
        self.exp_tree_path = path.to_string();
        self.reset_scroll(0.0);
        self.exp_tree_cancel.store(true, Ordering::Relaxed);
        self.exp_tree_cancel = Arc::new(AtomicBool::new(false));
        self.exp_tree_epoch = self.exp_tree_epoch.wrapping_add(1);
        let key = path.trim_end_matches('\\').to_lowercase();
        if let Some((ts, cached, ms)) = self.drill_cache.get(&key) {
            if ts.elapsed().as_secs() < 60 {
                self.exp_tree_items = cached.clone();
                self.exp_tree_ms = *ms;
                self.exp_tree_busy = false;
                return;
            }
        }
        if let Some(arena_kids) = self.arena.as_ref().and_then(|a| a.children_breakdown(path, 60)) {
            self.exp_tree_items = arena_kids;
            self.exp_tree_ms = 0.4;
        } else {
            let (shallow, sh_ms) = engine::list_children_shallow(Path::new(path), 60);
            self.exp_tree_items = shallow;
            self.exp_tree_ms = sh_ms;
        }
        self.exp_tree_busy = true;
        let p = path.to_string();
        let excl = self.exclusions.clone();
        let cancel = self.exp_tree_cancel.clone();
        let tx = self.tx.clone();
        let epoch = self.exp_tree_epoch;
        self.spawn_guarded("exp_tree", move || {
            let (items, elapsed_ms) = engine::list_children_measured_opts(Path::new(&p), 14_000, 30, &excl, Some(&cancel));
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(BgMsg::Children { epoch, path: p, items, elapsed_ms, is_exp: true });
            }
        });
    }

    pub(crate) fn spawn_apps(&mut self) {
        self.apps_busy = true;
        self.apps_loaded = true;
        self.reset_scroll(0.0);
        let excl = self.exclusions.clone();
        let cancel = self.cancel_flag.clone();
        let epoch = self.cancel_epoch;
        let tx = self.tx.clone();
        self.spawn_guarded("apps", move || {
            let (apps, elapsed_ms) = engine::scan_installed_apps_and_sizes_cancel(Some(&cancel));
            if cancel.load(Ordering::Relaxed) { return; }
            let catalog = migrator::scan_software_migration_catalog(&apps, &excl);
            let _ = tx.send(BgMsg::Apps { epoch, apps, catalog, elapsed_ms });
        });
    }

    pub(crate) fn spawn_caches(&mut self, is_eod: bool) {
        self.cache_busy = true;
        self.cache_loaded = true;
        self.cache_is_eod = is_eod;
        self.cache_sub_parent = None;
        self.reset_scroll(0.0);
        let df = if !self.cache_drives_sel.is_empty() {
            None
        } else if self.cache_c_only {
            Some("C:".to_string())
        } else {
            None
        };
        let multi_sel = self.cache_drives_sel.clone();
        let age = if self.cache_age7 { 7 } else { 0 };
        let rules = self.custom_rules.clone();
        let allowed_drv = self.app_cfg.allowed_drives.clone();
        let excl = self.exclusions.clone();
        let max_entries = self.app_cfg.rule_preview_max_entries as u64;
        let timeout_sec = self.app_cfg.rule_preview_timeout_sec as u64;
        let cancel = self.cancel_flag.clone();
        let tx = self.tx.clone();
        let epoch = self.cancel_epoch;
        self.spawn_guarded("caches", move || {
            let (mut items, elapsed_ms) = if is_eod {
                engine::scan_eod_caches_opts(&allowed_drv, &excl, Some(&cancel))
            } else {
                engine::scan_caches_full_opts(false, df.as_deref(), age, max_entries, timeout_sec, &allowed_drv, &excl, Some(&cancel))
            };
            if !is_eod {
                let mut custom_entries = store::measure_custom_rules_as_caches_filtered(&rules, &allowed_drv, &excl);
                items.append(&mut custom_entries);
            }
            if !multi_sel.is_empty() {
                items.retain(|it| {
                    let d = it.path.get(..2).unwrap_or("C:").to_uppercase();
                    multi_sel.iter().any(|sel| sel.eq_ignore_ascii_case(&d))
                });
            }
            items.retain(|it| native_cleanup::is_safe_cache_entry(Path::new(&it.path), &it.action, &excl));
            items.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
            let _ = tx.send(BgMsg::Caches { epoch, items, elapsed_ms, is_eod });
        });
    }

    pub(crate) fn spawn_cache_children(&mut self, dir: &str, action: &str) {
        let p = dir.to_string();
        let act = action.to_string();
        let tx = self.tx.clone();
        self.spawn_guarded("cache_sub", move || {
            let items = engine::inspect_cache_children_for(Path::new(&p), &act, 25);
            let _ = tx.send(BgMsg::CacheChildren { parent_path: p, items });
        });
    }

    pub(crate) fn spawn_orphans(&mut self) {
        self.orphans_busy = true;
        self.orphans_loaded = true;
        self.reset_scroll(0.0);
        let excl = self.exclusions.clone();
        let cancel = self.cancel_flag.clone();
        let tx = self.tx.clone();
        let epoch = self.cancel_epoch;
        self.spawn_guarded("orphans", move || {
            let (items, elapsed_ms) = engine::scan_uninstall_orphans_opts(&excl, Some(&cancel));
            let _ = tx.send(BgMsg::Orphans { epoch, items, elapsed_ms });
        });
    }

    pub(crate) fn spawn_heuristic(&mut self) {
        self.heur_busy = true;
        self.heur_loaded = true;
        self.reset_scroll(0.0);
        let allowed = self.app_cfg.allowed_drives.clone();
        let excl = self.exclusions.clone();
        let covered: Vec<String> = self.caches.iter().map(|c| c.path.clone()).collect();
        let cancel = self.cancel_flag.clone();
        let epoch = self.cancel_epoch;
        let tx = self.tx.clone();
        self.spawn_guarded("heuristic", move || {
            let stats = heuristic::scan_heuristic_all_drives(&allowed, &excl, 100, &covered, Some(&cancel));
            let _ = tx.send(BgMsg::Heuristic { epoch, stats });
        });
    }

    pub(crate) fn spawn_large(&mut self) {
        self.reset_scroll(0.0);
        let root = self.exp_root.clone();
        let min_mb = self.large_min_mb;
        let min_age_days = self.large_cold_days;
        let allowed = self.app_cfg.allowed_drives.clone();
        let excl = self.exclusions.clone();
        let is_all = root.eq_ignore_ascii_case("ALL") || root.trim().is_empty();

        // Instant <5 ms response from the in-memory ArenaTree when already indexed!
        if let Some(arena) = self.arena.as_ref().filter(|a| !a.is_empty()) {
            let filter = if is_all { None } else { Some(root.as_str()) };
            let (hits, ms) = arena.largest_files_arena_aged(filter, min_mb, min_age_days, 200);
            let safe_hits: Vec<LargeFileItem> = hits
                .into_iter()
                .filter(|it| {
                    let drv_ok = !is_all
                        || allowed.is_empty()
                        || it.path.get(..2).is_some_and(|d| allowed.iter().any(|a| a.eq_ignore_ascii_case(d)));
                    drv_ok && !native_cleanup::hits_user_exclusions(Path::new(&it.path), &excl)
                })
                .collect();
            if !safe_hits.is_empty() || min_age_days > 0 {
                self.large_files = safe_hits;
                self.large_ms = ms;
                self.large_busy = false;
                return;
            }
        }

        // Fallback: parallel per-drive Win32 walk (never blocks sequentially across C:/D:/E:/F:)
        self.large_busy = true;
        let cancel = self.cancel_flag.clone();
        let tx = self.tx.clone();
        let epoch = self.cancel_epoch;
        self.spawn_guarded("large", move || {
            let age_filter = |mut items: Vec<LargeFileItem>| -> Vec<LargeFileItem> {
                if min_age_days == 0 {
                    return items;
                }
                let cutoff = std::time::SystemTime::now()
                    .checked_sub(std::time::Duration::from_secs(min_age_days.saturating_mul(86_400)));
                if let Some(cut) = cutoff {
                    items.retain(|it| {
                        std::fs::metadata(&it.path)
                            .and_then(|m| m.modified())
                            .is_ok_and(|mt| mt <= cut)
                    });
                }
                items
            };
            if is_all {
                let drives: Vec<String> = win_native::list_fixed_drives()
                    .into_iter()
                    .filter(|d| allowed.is_empty() || allowed.iter().any(|a| a.eq_ignore_ascii_case(d)))
                    .collect();
                let (all, ms) = engine::scan_large_files_multi_opts(&drives, min_mb, 80, &excl, Some(&cancel));
                let _ = tx.send(BgMsg::Large { epoch, items: age_filter(all), elapsed_ms: ms });
            } else {
                let (items, elapsed_ms) = engine::scan_large_files_opts(Path::new(&root), min_mb, 60, &excl, Some(&cancel));
                let _ = tx.send(BgMsg::Large { epoch, items: age_filter(items), elapsed_ms });
            }
        });
    }

    pub(crate) fn spawn_similar_photos(&mut self) {
        self.sim_busy = true;
        self.reset_scroll(0.0);
        let root_in = self.exp_root.trim().to_string();
        let scan_dir = if !root_in.is_empty() && !root_in.eq_ignore_ascii_case("ALL") && Path::new(&root_in).is_dir() {
            PathBuf::from(root_in)
        } else if let Ok(prof) = std::env::var("USERPROFILE") {
            let pic = PathBuf::from(&prof).join("Pictures");
            if pic.is_dir() { pic } else { PathBuf::from(prof).join("Downloads") }
        } else {
            PathBuf::from(format!("{}\\", self.active_drive))
        };
        let cancel = self.cancel_flag.clone();
        let epoch = self.cancel_epoch;
        let tx = self.tx.clone();
        self.spawn_guarded("similar", move || {
            let (groups, elapsed_ms) = media_sim::scan_similar_photos(&scan_dir, 6, 320, Some(&cancel));
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(BgMsg::SimilarPhotos { epoch, groups, elapsed_ms });
            }
        });
    }

    pub(crate) fn spawn_hygiene(&mut self) {
        self.hygiene_busy = true;
        self.reset_scroll(0.0);
        let root_in = self.exp_root.trim().to_string();
        let tx = self.tx.clone();
        self.spawn_guarded("hygiene", move || {
            let mut items = Vec::new();
            if !root_in.is_empty() && !root_in.eq_ignore_ascii_case("ALL") && Path::new(&root_in).is_dir() {
                let p = Path::new(&root_in);
                items.extend(v24_features::scan_broken_shortcuts_safe(p, 60));
                items.extend(v24_features::scan_empty_folders_safe(p, 120));
            } else if let Ok(prof) = std::env::var("USERPROFILE") {
                let desk = PathBuf::from(&prof).join("Desktop");
                let dl = PathBuf::from(&prof).join("Downloads");
                let docs = PathBuf::from(&prof).join("Documents");
                if desk.is_dir() {
                    items.extend(v24_features::scan_broken_shortcuts_safe(&desk, 40));
                    items.extend(v24_features::scan_empty_folders_safe(&desk, 40));
                }
                if dl.is_dir() {
                    items.extend(v24_features::scan_broken_shortcuts_safe(&dl, 20));
                    items.extend(v24_features::scan_empty_folders_safe(&dl, 60));
                }
                if docs.is_dir() {
                    items.extend(v24_features::scan_empty_folders_safe(&docs, 60));
                }
            }
            let _ = tx.send(BgMsg::HygieneDone { items });
        });
    }

    pub(crate) fn refresh_top_exts(&mut self) {
        self.top_exts = self
            .arena
            .as_ref()
            .filter(|a| !a.is_empty())
            .map(|a| a.top_extensions_arena(Some(&self.active_drive), 12))
            .unwrap_or_default();
    }

    pub(crate) fn spawn_health_meta(&mut self) {
        self.health_meta_loaded = true;
        let tx = self.tx.clone();
        self.spawn_guarded("health_meta", move || {
            let drives = v24_features::query_drive_health_infos();
            let hidden = v24_features::scan_hidden_system_space();
            let startup = everyday_helpers::query_startup_apps();
            let _ = tx.send(BgMsg::HealthMeta { drives, hidden, startup });
        });
    }

    pub(crate) fn recompute_dup_selection(&mut self) {
        self.dup_selected.clear();
        let locks = parse_dup_lock_roots(&self.dup_lock);
        for g in &self.dup_groups {
            let keep_idx = pick_dup_keeper_idx_multi(&g.paths, &locks);
            for (pi, p) in g.paths.iter().enumerate() {
                let is_locked = path_hits_any_lock(p, &locks);
                let safety = engine::classify_file_safety(p, &self.installed_app_roots);
                if !is_locked && pi != keep_idx && self.is_safe_ui(p) && safety.allow_recycle {
                    self.dup_selected.insert(p.clone());
                }
            }
        }
    }

    pub(crate) fn spawn_hotspots(&mut self, cat: &'static str) {
        self.cat_hotspot_busy = true;
        let drv = self.active_drive.clone();
        let base_items = self.breakdown.as_ref().map(|b| b.items.clone()).unwrap_or_default();
        let tx = self.tx.clone();
        self.spawn_guarded("hotspots", move || {
            let items = engine::collect_category_hotspots(&drv, cat, &base_items);
            let _ = tx.send(BgMsg::Hotspots { drive: drv, cat, items });
        });
    }

    pub(crate) fn spawn_suspects(&mut self) {
        self.suspects_busy = true;
        let drv = self.active_drive.clone();
        let tx = self.tx.clone();
        self.spawn_guarded("suspects", move || {
            let items = extras::scan_sudden_bloat_suspects(&drv);
            let _ = tx.send(BgMsg::SpaceSuspects { drive: drv, items });
        });
    }

    pub(crate) fn spawn_dups(&mut self) {
        self.dup_busy = true;
        self.dup_progress = Some((0.02, "准备扫描重复文件…".into()));
        self.reset_scroll(0.0);
        let root = self.exp_root.clone();
        let lock_ref = self.dup_lock.trim().to_string();
        let min_mb = self.dup_min_mb;
        let allowed = self.app_cfg.allowed_drives.clone();
        let excl = self.exclusions.clone();
        let app_roots = self.installed_app_roots.clone();
        let include_apps = self.dup_include_apps;
        let cancel = self.cancel_flag.clone();
        let tx = self.tx.clone();
        let epoch = self.cancel_epoch;
        self.spawn_guarded("dup", move || {
            let roots: Vec<PathBuf> = if root.eq_ignore_ascii_case("ALL") || root.trim().is_empty() {
                let all_d = win_native::list_fixed_drives();
                let use_d: Vec<String> = if allowed.is_empty() {
                    all_d
                } else {
                    all_d.into_iter().filter(|d| allowed.iter().any(|a| a.eq_ignore_ascii_case(d))).collect()
                };
                use_d.into_iter().map(|d| PathBuf::from(format!("{d}\\"))).collect()
            } else {
                vec![PathBuf::from(&root)]
            };
            if roots.is_empty() {
                let _ = tx.send(BgMsg::Dups { epoch, groups: Vec::new(), elapsed_ms: 0.0 });
                return;
            }
            let ref_roots: Vec<PathBuf> = lock_ref
                .split([',', ';'])
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && Path::new(s).is_dir())
                .map(PathBuf::from)
                .filter(|lp| !roots.iter().any(|r| r == lp))
                .collect();
            let (groups, elapsed_ms) = engine::scan_duplicates_smart(
                &roots,
                &ref_roots,
                min_mb,
                &excl,
                &app_roots,
                include_apps,
                Some(&cancel),
                &|msg, pct| {
                    let _ = tx.send(BgMsg::DupProgress { epoch, pct, msg: msg.to_string() });
                },
            );
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(BgMsg::Dups { epoch, groups, elapsed_ms });
            }
        });
    }

    pub(crate) fn spawn_startup_hydrate(&self) {
        let tx = self.tx.clone();
        let dl_dir = self.archive_dir.clone();
        let excl = self.exclusions.clone();
        let src = self.mig_custom_src.clone();
        let dst = self.mig_custom_dst.clone();
        let active_drv = self.active_drive.clone();
        let ai_path_init = self.ai_path.clone();
        let wk_on = self.app_cfg.weekly_reminder;
        let wk_gb = self.app_cfg.low_space_gb;
        self.spawn_guarded("hydrate", move || {
            // Kick off Recycle Bin policy/sizes refresh asynchronously too!
            let drv_list: Vec<VolumeStats> = win_native::list_fixed_drives()
                .into_iter()
                .filter_map(|d| win_native::get_volume_stats(&d))
                .collect();
            let dnames: Vec<String> = drv_list.iter().map(|d| d.drive.clone()).collect();
            let rb_pol = native_cleanup::inspect_recycle_bin_policy(&dnames);
            let (mut rbi, mut rbb) = (0u64, 0u64);
            for d in &drv_list {
                if let Some(q) = win_native::query_recycle_bin(Some(&d.drive)) {
                    rbi += q.items;
                    rbb += q.bytes;
                }
            }
            let _ = tx.send(BgMsg::Overview { drives: drv_list, rb: RecycleBinStats { items: rbi, bytes: rbb }, rb_pol });
            let installed_app_roots = engine::collect_installed_app_roots();
            let vault_items = quarantine::load_active_quarantine();
            let snapshots = engine::load_snapshots(&active_drv);
            let ai_deep_dl = (!ai_path_init.is_empty()).then(|| engine::inspect_path_deep(&ai_path_init));
            let rulepack_summary = rulepack::active_rulepack_summary();
            let ai_profiles = ai_client::load_ai_profiles();
            if wk_on {
                if let Ok(exe) = std::env::current_exe() {
                    everyday_helpers::refresh_weekly_script_if_enabled(true, wk_gb, &exe);
                }
            }
            let mut arena = arena_index::ArenaTree::snapshot_path()
                .and_then(|p| arena_index::ArenaTree::load_bin(&p).ok());
            // Layer 3: wire live USN Journal delta sync into ArenaTree when elevated!
            if pro::is_process_elevated() {
                if let Some(ref mut tree) = arena {
                    let mut cursors = arena_index::ArenaTree::load_usn_cursors();
                    let mut any_applied = 0usize;
                    let mut cursor_dirty = false;
                    for (drv, jid, last_usn) in &mut cursors {
                        if let Ok(delta) = ntfs_mft::read_usn_journal_deltas(drv, *jid, *last_usn, 4096) {
                            if !delta.needs_full_rescan && delta.next_usn != *last_usn {
                                let (applied, need_full) = tree.apply_usn_deltas_for_drive(Some(drv), &delta);
                                if !need_full {
                                    *jid = delta.journal_id;
                                    *last_usn = delta.next_usn;
                                    any_applied += applied;
                                    cursor_dirty = true;
                                }
                            }
                        }
                    }
                    if any_applied > 0 {
                        if let Some(fp) = arena_index::ArenaTree::snapshot_path() {
                            let _ = tree.save_bin(&fp);
                        }
                    }
                    if cursor_dirty {
                        let _ = arena_index::ArenaTree::save_usn_cursors(&cursors);
                    }
                }
            }
            let (idx_entries, mut index_summary) = if arena.is_some() {
                let (_, sum) = store::load_file_index_summary_only();
                (Vec::new(), sum)
            } else {
                store::load_file_index()
            };
            if arena.is_none() && !idx_entries.is_empty() {
                let built = arena_index::ArenaTree::build_from_indexed_entries(&idx_entries);
                if let Some(fp) = arena_index::ArenaTree::snapshot_path() {
                    let _ = built.save_bin(&fp);
                }
                arena = Some(built);
            }
            let n_indexed = arena.as_ref().map(|a| a.len()).unwrap_or(0);
            if let Some(ref mut s) = index_summary {
                if s.total_entries == 0 && n_indexed > 0 { s.total_entries = n_indexed; }
            }
            let index_freshness = store::check_index_freshness(index_summary.as_ref()).1;
            let archive_preview = if !dl_dir.is_empty() {
                extras::preview_smart_archive_filtered(Path::new(&dl_dir), &excl, 0)
            } else {
                Vec::new()
            };
            let mig_safety = migrator::inspect_migration_safety(&src, &dst);
            let env_statuses = extras::get_env_redirect_statuses();
            let premount_statuses = extras::get_premount_statuses();
            let tools_catalog = pro::detect_tools_catalog(&active_drv, n_indexed);
            let ledger_entries = extras::load_ledger(30);
            let mig_history = migrator::load_mig_history(30);
            let cached_apps = store::load_apps_cache().unwrap_or_default();
            let healed_hardlinks = extras::recover_interrupted_hardlinks();
            let interrupted_migs = migrator::scan_interrupted_migrations();
            let _ = tx.send(BgMsg::StartupHydrate {
                arena,
                index_summary,
                index_freshness,
                archive_preview,
                mig_safety,
                env_statuses,
                premount_statuses,
                tools_catalog,
                ledger_entries,
                mig_history,
                cached_apps,
                interrupted_migs,
                healed_hardlinks,
                installed_app_roots,
                vault_items,
                snapshots,
                ai_deep_dl,
                rulepack_summary,
                ai_profiles,
            });
        });
    }

    pub(crate) fn spawn_arena_rebuild(&self, entries: Vec<IndexedEntry>) {
        let tx = self.tx.clone();
        self.spawn_guarded("arena", move || {
            let tree = arena_index::ArenaTree::build_from_indexed_entries(&entries);
            if let Some(fp) = arena_index::ArenaTree::snapshot_path() {
                let _ = tree.save_bin(&fp);
            }
            let _ = tx.send(BgMsg::ArenaReady { tree });
        });
    }

    pub(crate) fn run_search(&mut self, query: String) {
        self.search_query = query.clone();
        self.reset_scroll(0.0);
        let drv = if self.exp_root.len() >= 2 && self.exp_root.as_bytes()[1] == b':' {
            Some(&self.exp_root[..2])
        } else {
            None
        };
        // Ultra-fast path 1: flat SoA ArenaTree (zero heap alloc for non-matching files)
        if let Some(arena) = &self.arena {
            if !arena.is_empty() {
                let (hits, ms) = arena.search_arena_sorted(&query, drv, self.search_min_mb, self.search_cat, self.search_sort_recent, 100);
                self.search_hits = hits;
                self.search_ms = ms;
                return;
            }
        }
        // Fast path 2: persistent TSV index (< 15ms)
        if !self.file_index.is_empty() {
            let (hits_idx, ms) = store::search_file_index(&self.file_index, &query, drv, self.search_min_mb, self.search_cat, 100);
            self.search_hits = hits_idx.into_iter().map(|e| pro::SearchHit { name: e.name, path: e.path, size_bytes: e.size_bytes }).collect();
            self.search_ms = ms;
            return;
        }
        // Fallback: instant BFS search
        self.search_busy = true;
        let root = self.exp_root.clone();
        let min_b = self.search_min_mb.saturating_mul(1024 * 1024);
        let cat = self.search_cat;
        let cancel = self.cancel_flag.clone();
        let tx = self.tx.clone();
        let epoch = self.cancel_epoch;
        self.spawn_guarded("search", move || {
            let (mut hits, elapsed_ms) = pro::quick_search_files_opts(Path::new(&root), query.trim(), 45_000, Some(&cancel));
            hits.retain(|h| h.size_bytes >= min_b && cat.is_none_or(|c| engine::classify_file_with_size(&h.path, h.size_bytes) == c));
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(BgMsg::Search { epoch, hits, elapsed_ms, query });
            }
        });
    }

    pub(crate) fn spawn_rebuild_index(&mut self) {
        self.index_busy = true;
        let drives: Vec<String> = self.drives.iter().map(|d| d.drive.clone()).collect();
        let excl = self.exclusions.clone();
        let cancel = self.cancel_flag.clone();
        let tx = self.tx.clone();
        let epoch = self.cancel_epoch;
        self.spawn_guarded("index", move || {
            match store::rebuild_file_index_with_opts(&drives, 25_000, &excl, &cancel, None) {
                Ok((entries, summary)) => {
                    let _ = tx.send(BgMsg::IndexRebuilt { epoch, entries, summary });
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::IndexErr { epoch, msg: e });
                }
            }
        });
    }

    pub(crate) fn spawn_hot_cold(&mut self) {
        self.hot_cold_busy = true;
        let cancel = self.cancel_flag.clone();
        let epoch = self.cancel_epoch;
        let tx = self.tx.clone();
        self.spawn_guarded("hot_cold", move || {
            if cancel.load(Ordering::Relaxed) { return; }
            let list = pro::scan_hot_cold_presets();
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(BgMsg::HotCold { epoch, list });
            }
        });
    }

    pub(crate) fn spawn_junctions(&mut self) {
        self.junctions_busy = true;
        let mut cands: Vec<String> = self.mig_items.iter().map(|i| i.path.clone()).collect();
        if !self.mig_custom_src.trim().is_empty() {
            cands.push(self.mig_custom_src.trim().to_string());
        }
        let cancel = self.cancel_flag.clone();
        let epoch = self.cancel_epoch;
        let tx = self.tx.clone();
        self.spawn_guarded("junctions", move || {
            if cancel.load(Ordering::Relaxed) { return; }
            let list = pro::scan_junction_inventory(&cands);
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(BgMsg::Junctions { epoch, list });
            }
        });
    }

    pub(crate) fn spawn_mig(&mut self) {
        self.mig_busy = true;
        self.mig_loaded = true;
        self.reset_scroll(0.0);
        let pins: Vec<(String, String)> = self
            .custom_mig_pins
            .iter()
            .map(|p| (p.name.clone(), p.path.clone()))
            .collect();
        let cancel = self.cancel_flag.clone();
        let epoch = self.cancel_epoch;
        let tx = self.tx.clone();
        self.spawn_guarded("mig", move || {
            if cancel.load(Ordering::Relaxed) { return; }
            let (items, elapsed_ms) = engine::scan_migration_candidates_with_pins(&pins);
            let paths: Vec<String> = items.iter().map(|i| i.path.clone()).collect();
            let junction_broken_count = pro::check_junction_health(&paths).iter().filter(|h| !h.healthy).count();
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(BgMsg::Migration { epoch, items, elapsed_ms, junction_broken_count });
            }
        });
    }

    pub(crate) fn spawn_domestic_apps(&mut self) {
        self.domestic_busy = true;
        self.domestic_loaded = true;
        let tx = self.tx.clone();
        self.spawn_guarded("domestic", move || {
            let list = everyday_helpers::scan_domestic_apps();
            let _ = tx.send(BgMsg::DomesticApps(list));
        });
    }

    pub(crate) fn spawn_cleanup(&mut self, items: Vec<native_cleanup::CleanupItem>, tag: &'static str) {
        if self.block_if_readonly() { return; }
        self.cleanup_busy = true;
        let excl = self.exclusions.clone();
        let app_roots = self.installed_app_roots.clone();
        let dry = self.app_cfg.dry_run;
        let tx = self.tx.clone();
        let check_app_guard = !matches!(tag, "caches" | "orphans" | "mig_bak" | "domestic");
        self.spawn_guarded("cleanup", move || {
            let _sleep_guard = SleepGuard::acquire();
            let c_free_before = win_native::get_volume_stats("C:").map(|v| v.free_bytes).unwrap_or(0);
            let mut gated = Vec::new();
            let mut blocked = Vec::new();
            for it in items {
                if !native_cleanup::is_safe_cache_entry(Path::new(&it.path), &it.action, &excl) {
                    blocked.push((it.path, "命中保护名单或用户白名单，已拦截".into()));
                } else if check_app_guard && !engine::classify_file_safety(&it.path, &app_roots).allow_recycle {
                    blocked.push((it.path, "命中游戏/已安装软件保护，已硬阻断回收".into()));
                } else {
                    gated.push(it);
                }
            }
            let attempted_paths: Vec<String> = gated.iter().take(60).map(|i| i.path.clone()).collect();
            let mut out = native_cleanup::execute_cleanup_items_with_exclusions(&gated, &excl, dry);
            out.skipped.extend(blocked);
            let skip_low: std::collections::HashSet<String> = out.skipped.iter().map(|(p, _)| p.to_lowercase()).collect();
            let cleaned_paths: Vec<String> = attempted_paths.into_iter().filter(|p| !skip_low.contains(&p.to_lowercase())).collect();
            let c_free_after = win_native::get_volume_stats("C:").map(|v| v.free_bytes).unwrap_or(c_free_before);
            let _ = tx.send(BgMsg::CleanupDone {
                moved: out.moved_count,
                bytes: out.recycled_bytes,
                skipped: out.skipped,
                vol_deltas: out.volume_free_deltas,
                verified: out.recycle_verified,
                tag,
                c_free_before,
                c_free_after,
                cleaned_paths,
            });
        });
    }

    pub(crate) fn spawn_empty_rb(&mut self, drive: Option<String>) {
        if self.block_if_readonly() || self.block_if_dry_run() { return; }
        self.empty_rb_busy = true;
        let tx = self.tx.clone();
        self.spawn_guarded("empty_rb", move || { let _ = tx.send(BgMsg::EmptyRbDone(native_cleanup::empty_recycle_bin_for(drive.as_deref()))); });
    }

    pub(crate) fn spawn_cleanup_mig_backup(&mut self, id: String, label: String) {
        if self.block_if_readonly() || self.block_if_dry_run() { return; }
        self.mig_busy = true;
        let tx = self.tx.clone();
        self.spawn_guarded("migrate", move || {
            let res = migrator::cleanup_backup_by_id(&id).map(|b| (label, b));
            let _ = tx.send(BgMsg::MigBakDone(res));
        });
    }

    pub(crate) fn spawn_rollback_mig(&mut self, id: String) {
        if self.block_if_readonly() || self.block_if_dry_run() { return; }
        self.mig_busy = true;
        let tx = self.tx.clone();
        self.spawn_guarded("migrate", move || {
            let _ = tx.send(BgMsg::MigRollbackDone(migrator::rollback_migration_by_id(&id)));
        });
    }

    pub(crate) fn spawn_migrate(&mut self, src: String, dst: String) {
        if self.block_if_readonly() || self.block_if_dry_run() { return; }
        self.mig_busy = true;
        let tx = self.tx.clone();
        self.spawn_guarded("migrate", move || {
            let _sleep_guard = SleepGuard::acquire();
            let _ = tx.send(BgMsg::MigrationDone(migrator::migrate_folder_junction(&src, &dst)));
        });
    }

    pub(crate) fn spawn_restore(&mut self, src: String) {
        if self.block_if_readonly() || self.block_if_dry_run() { return; }
        self.mig_busy = true;
        let tx = self.tx.clone();
        self.spawn_guarded("restore", move || {
            let _sleep_guard = SleepGuard::acquire();
            let _ = tx.send(BgMsg::RestoreDone(migrator::restore_junction_migration(&src)));
        });
    }

    pub(crate) fn spawn_unmount_junction(&mut self, path: String) {
        if self.block_if_readonly() || self.block_if_dry_run() { return; }
        self.junctions_busy = true;
        let tx = self.tx.clone();
        self.spawn_guarded("unmount", move || { let _ = tx.send(BgMsg::UnmountDone(migrator::unmount_broken_junction(&path))); });
    }

    pub(crate) fn spawn_repair_junction(&mut self, src: String, dst: String, policy: &'static str) {
        if self.block_if_readonly() || self.block_if_dry_run() { return; }
        self.junctions_busy = true;
        let tx = self.tx.clone();
        self.spawn_guarded("repair", move || { let _ = tx.send(BgMsg::RepairDone(migrator::repair_junction_merge_mode(&src, &dst, policy))); });
    }

    pub(crate) fn spawn_relink_keep(&mut self, src: String, dst: String) {
        if self.block_if_readonly() || self.block_if_dry_run() { return; }
        self.junctions_busy = true;
        let tx = self.tx.clone();
        self.spawn_guarded("relink", move || { let _ = tx.send(BgMsg::RelinkDone(migrator::relink_keep_target(&src, &dst))); });
    }

    pub(crate) fn spawn_mig_history(&mut self) {
        self.mig_backups_busy = true;
        self.mig_history = migrator::load_mig_history(40);
        self.interrupted_migs = migrator::scan_interrupted_migrations();
        let mut origins: Vec<String> = self.mig_history.iter().map(|h| h.src.clone()).collect();
        origins.extend(self.mig_items.iter().map(|c| c.path.clone()));
        let tx = self.tx.clone();
        self.spawn_guarded("mig_history", move || {
            let baks = migrator::scan_all_migration_backups(&origins);
            let _ = tx.send(BgMsg::Backups(baks));
        });
    }

    pub(crate) fn spawn_hardlink(&mut self, keep: String, dup: String) {
        if !self.require_writable_live() { return; }
        self.dup_busy = true;
        let excl = self.exclusions.clone();
        let tx = self.tx.clone();
        self.spawn_guarded("dup", move || {
            let _ = tx.send(BgMsg::HardlinkDone(extras::merge_duplicate_hardlink_guarded(&keep, &dup, &excl)));
        });
    }

    pub(crate) fn spawn_batch_hardlink(&mut self, pairs: Vec<(String, String)>) {
        if !self.require_writable_live() { return; }
        self.dup_busy = true;
        let excl = self.exclusions.clone();
        let tx = self.tx.clone();
        self.spawn_guarded("dup", move || {
            let mut merged = 0usize;
            let mut bytes = 0u64;
            let mut skipped = 0usize;
            for (k, d) in pairs {
                match extras::merge_duplicate_hardlink_guarded(&k, &d, &excl) {
                    Ok(b) => { merged += 1; bytes = bytes.saturating_add(b); }
                    Err(_) => { skipped += 1; }
                }
            }
            let _ = tx.send(BgMsg::BatchHardlinkDone { merged, bytes, skipped });
        });
    }

    pub(crate) fn spawn_browse_folder(&self, target: FocusField, title: &'static str) {
        let hwnd = self.hwnd_raw();
        let tx = self.tx.clone();
        self.spawn_guarded("dialog", move || {
            if let Some(p) = data::browse_folder_dialog(hwnd, title) {
                let _ = tx.send(BgMsg::PickedFolder { target, path: p });
            }
        });
    }

    fn build_live_disk_context(&self) -> String {
        let mut lines = Vec::new();
        let drives_s: Vec<String> = self
            .drives
            .iter()
            .map(|d| format!("{} free {}/{} ({:.0}% used)", d.drive, engine::fmt_bytes(d.free_bytes), engine::fmt_bytes(d.total_bytes), d.used_pct))
            .collect();
        if !drives_s.is_empty() {
            lines.push(format!("Drives: {}", drives_s.join("; ")));
        }
        if self.cache_loaded {
            let l1_b: u64 = self.caches.iter().filter(|c| c.risk == "L1").map(|c| c.size_bytes).sum();
            let l1_n = self.caches.iter().filter(|c| c.risk == "L1").count();
            let l2_b: u64 = self.caches.iter().filter(|c| c.risk != "L1").map(|c| c.size_bytes).sum();
            lines.push(format!("Scanned safe junk L1: {} ({} items); Review L2: {}", engine::fmt_bytes(l1_b), l1_n, engine::fmt_bytes(l2_b)));
        }
        if self.recycle_bin.bytes > 0 {
            lines.push(format!("Recycle Bin: {} ({} items)", engine::fmt_bytes(self.recycle_bin.bytes), self.recycle_bin.items));
        }
        if self.mig_loaded && !self.mig_items.is_empty() {
            let tot_m: u64 = self.mig_items.iter().map(|m| m.size_bytes).sum();
            lines.push(format!("Migration candidates: {} folders ({} total)", self.mig_items.len(), engine::fmt_bytes(tot_m)));
        }
        lines.join("\n")
    }

    pub(crate) fn run_local_ai_inspect(&mut self, raw: &str) {
        let changed = raw.trim() != self.ai_path.trim();
        self.ai_path = raw.to_string();
        self.ai_res = Some(engine::explain_path_offline(raw));
        self.ai_last_error = None;
        if changed {
            self.ai_cancel_flag.store(true, Ordering::Relaxed);
            self.ai_req_epoch = self.ai_req_epoch.wrapping_add(1);
            self.ai_busy = false;
            self.ai_deep = None;
            self.ai_inspect_answer = None;
            self.ai_inspect_verdict = None;
        }
        let p = raw.to_string();
        let tx = self.tx.clone();
        self.spawn_guarded("inspect", move || {
            let stats = engine::inspect_path_deep(&p);
            let _ = tx.send(BgMsg::DeepInspect { path: p, stats });
        });
    }

    pub(crate) fn spawn_online_ai_inspect(&mut self) {
        if !self.ai_cfg.enabled || self.ai_cfg.provider == "offline" {
            self.toast(i18n::tr(&self.lang, "请先在「系统设置」启用在线 AI 并保存配置", "Enable online AI in Settings first"), true);
            return;
        }
        if self.ai_busy {
            return;
        }
        self.ai_cancel_flag.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.ai_cancel_flag = cancel.clone();
        self.ai_req_epoch = self.ai_req_epoch.wrapping_add(1);
        let epoch = self.ai_req_epoch;
        self.ai_busy = true;
        self.ai_last_error = None;
        self.ai_inspect_answer = Some(String::new());
        self.ai_inspect_verdict = None;
        let cfg = self.ai_cfg.clone();
        let path = self.ai_path.clone();
        let deep = self.ai_deep.clone();
        let hint = self.ai_res.as_ref().map(|r| r.title).unwrap_or("");
        let excl = self.exclusions.clone();
        let app_roots = self.installed_app_roots.clone();
        let is_en = i18n::is_en(&self.lang);
        let tx = self.tx.clone();
        let tx_d = tx.clone();
        self.spawn_guarded("ai", move || {
            let ext_info = deep.map(|d| {
                let exts: Vec<String> = d.top_exts.iter().map(|(e, b)| format!("{e} {}", engine::fmt_bytes(*b))).collect();
                format!("exists={}, size={}, files={}, top_exts=[{}]", d.exists, engine::fmt_bytes(d.total_bytes), d.file_count, exts.join(", "))
            }).unwrap_or_default();
            let sys = if is_en {
                "You are a Windows disk safety expert. Reply concisely with a JSON object {\"risk\":\"L1|L2|L3\",\"summary\":\"what it is\",\"advice\":\"safe action\"} followed by brief plain-language notes. Never encourage deleting OS dirs, code repos, or personal chats/media."
            } else {
                "你是 Windows 磁盘清理与存储架构专家。请先输出一段 JSON {\"risk\":\"L1|L2|L3\",\"summary\":\"这是什么\",\"advice\":\"推荐操作\"}，再用简洁中文说明能否安全删除或是否适合搬家（绝不鼓励删除系统目录、代码仓库或聊天/个人媒体原文件）。"
            };
            let usr = format!("路径：{path}\n离线初判：{hint}\n磁盘结构统计：{ext_info}");
            let mut on_delta = |delta: &str| {
                let _ = tx_d.send(BgMsg::AiStreamDelta { epoch, kind: AiSub::Inspect, delta: delta.to_string() });
            };
            let res = ai_client::call_chat_completion_messages_stream(&cfg, sys, &[("user", &usr)], Some(&cancel), &mut on_delta);
            let verdict = res.as_ref().ok().and_then(|raw| {
                ai_client::parse_structured_ai_verdict_guarded(raw, Path::new(&path), &excl, &app_roots)
            });
            let _ = tx.send(BgMsg::AiReply { epoch, kind: AiSub::Inspect, question: path, res, verdict });
        });
    }

    pub(crate) fn spawn_ai_ask(&mut self, q: String) {
        if self.ai_busy {
            return;
        }
        let q_trim = q.trim().to_string();
        if q_trim.is_empty() {
            return;
        }
        self.ai_question = q_trim.clone();
        self.ai_last_error = None;
        let summary = self.build_live_disk_context();
        let is_en = i18n::is_en(&self.lang);
        if !self.ai_cfg.enabled || self.ai_cfg.provider == "offline" {
            let ql = q_trim.to_lowercase();
            let ans = if is_en {
                if ql.contains("c:") || ql.contains("first") || ql.contains("low") || ql.contains("clean") {
                    format!("[Offline Advisor]\n{summary}\n1. Open Smart Clean -> Scan All and recycle green L1 Safe caches first (logins & chats untouched).\n2. Open Migration to move Downloads, Videos, AI models, or big app data to a data drive.\n3. Open Files & Dups to check large cold files and verified duplicates.")
                } else if ql.contains("move") || ql.contains("migrat") {
                    "[Best Folders to Move]\n- Downloads, Videos, Pictures, AI models (.ollama / huggingface), CapCut drafts, and Steam libraries.\n- Migration -> Defaults can also route future caches to your data drive automatically.".into()
                } else if ql.contains("chat") || ql.contains("login") || ql.contains("wechat") {
                    "[Will chats or logins be deleted?]\n- Green L1 Safe caches never touch WeChat/Feishu chat databases or logins. Never delete the whole WeChat Files folder — use Lossless Migration instead.".into()
                } else {
                    format!("[Offline Storage Plan]\n{summary}\n1. Scan & recycle L1 safe junk in Smart Clean.\n2. Inspect what grew recently in Overview -> History.\n3. Move large non-system folders to a data drive in Migration.")
                }
            } else if ql.contains("c 盘") || ql.contains("优先") || ql.contains("先清") {
                format!("【离线小建议】\n{summary}\n1. 点「智能瘦身 → 一键扫垃圾」，绿色「安全」项可以直接清，不会丢登录。\n2. 去「无损搬家」把下载、视频、AI 模型或微信大文件夹挪到别的盘，软件照常能打开。\n3. 去「文件整理」一键找出大视频和存了两份的重复文件。")
            } else if ql.contains("搬") {
                "【适合搬到 D/E 盘的大文件夹】\n• 推荐：下载(Downloads)、视频(Videos)、图片(Pictures)、AI 模型(.ollama / huggingface)、剪映缓存、Steam 游戏库。\n• 在「无损搬家 → 默认存数据盘」里可以顺手把以后新下载的东西自动指到数据盘。".into()
            } else if ql.contains("聊天") || ql.contains("登录") {
                "【会不会丢聊天记录或登录？】\n• 绿色「安全」缓存和临时文件不会动微信聊天记录和登录状态；千万别直接删整个 WeChat Files 文件夹，用「无损搬家」挪走最稳妥。".into()
            } else {
                format!("【离线清理建议】\n{summary}\n推荐 3 步走：① 智能瘦身点「一键扫垃圾」清安全项；② 空间变化看看最近什么变大了；③ 无损搬家把占 C 盘的大文件夹挪走。")
            };
            self.ai_ask_answer = Some(ans.clone());
            self.ai_history.insert(0, (q_trim, ans));
            self.ai_history.truncate(8);
            return;
        }
        self.ai_cancel_flag.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.ai_cancel_flag = cancel.clone();
        self.ai_req_epoch = self.ai_req_epoch.wrapping_add(1);
        let epoch = self.ai_req_epoch;
        self.ai_busy = true;
        self.ai_ask_answer = Some(String::new());
        let cfg = self.ai_cfg.clone();
        let history_turns: Vec<(String, String)> = self
            .ai_history
            .iter()
            .take(3)
            .rev()
            .map(|(pq, pa)| (pq.clone(), pa.chars().take(600).collect()))
            .collect();
        let tx = self.tx.clone();
        let tx_d = tx.clone();
        self.spawn_guarded("ai", move || {
            let sys = if is_en {
                "You are TidyDrive's Windows storage advisor. Be conservative and practical: route junk through Recycle Bin, recommend Lossless Migration for big app/media folders, warn users to double-check personal files and chats. Base advice strictly on the redacted machine summary provided."
            } else {
                "你是 TidyDrive Windows 磁盘整理顾问，回答需安全保守且紧扣本机实盘摘要：普通清理走回收站，大户推荐无损搬家到数据盘，个人媒体与聊天记录提醒先核对。"
            };
            let mut msgs: Vec<(&str, String)> = Vec::new();
            for (pq, pa) in &history_turns {
                msgs.push(("user", pq.clone()));
                msgs.push(("assistant", pa.clone()));
            }
            let cur_usr = format!("[Machine Summary — zero filenames/usernames]\n{summary}\n\n[User Question]\n{q_trim}");
            msgs.push(("user", cur_usr));
            let msg_refs: Vec<(&str, &str)> = msgs.iter().map(|(r, t)| (*r, t.as_str())).collect();
            let mut on_delta = |delta: &str| {
                let _ = tx_d.send(BgMsg::AiStreamDelta { epoch, kind: AiSub::Ask, delta: delta.to_string() });
            };
            let res = ai_client::call_chat_completion_messages_stream(&cfg, sys, &msg_refs, Some(&cancel), &mut on_delta);
            let _ = tx.send(BgMsg::AiReply { epoch, kind: AiSub::Ask, question: q_trim, res, verdict: None });
        });
    }

    pub(crate) fn is_user_task_busy(&self) -> bool {
        self.bd_busy || self.cat_hotspot_busy || self.suspects_busy || self.apps_busy || self.cache_busy || self.orphans_busy || self.large_busy
            || self.dup_busy || self.search_busy || self.index_busy || self.exp_tree_busy
            || self.hot_cold_busy || self.mig_busy || self.junctions_busy || self.mig_backups_busy || self.ai_busy
            || self.heur_busy || self.judge_busy || self.sim_busy || self.hygiene_busy || self.domestic_busy
            || self.cleanup_busy || self.empty_rb_busy
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.is_user_task_busy() || self.hydrate_busy
    }

    pub(crate) fn is_animating(&self) -> bool {
        let scroll_m = (self.scroll_target_y - self.scroll_y).abs() > 0.25;
        let trans = self.trans_dir.abs() > 0.1 && self.trans_start.elapsed() < Duration::from_millis(145);
        self.is_busy() || scroll_m || trans || self.toast.is_some() || self.scrollbar_drag.is_some()
    }

    pub(crate) fn drain_bg(&mut self) -> bool {
        let mut dirty = false;
        while let Ok(msg) = self.rx.try_recv() {
            dirty = true;
            match msg {
                BgMsg::Overview { drives, rb, rb_pol } => {
                    self.all_drives = drives.iter().map(|d| d.drive.clone()).collect();
                    let filtered = filter_allowed_drives(drives, &self.app_cfg.allowed_drives);
                    let drv_names: Vec<String> = filtered.iter().map(|d| d.drive.clone()).collect();
                    self.rec_drives = win_native::suggest_preferred_migration_drives(&drv_names);
                    self.drives = filtered;
                    self.recycle_bin = rb;
                    self.rb_policy = rb_pol;
                    self.refresh_recycle_bin_now();
                    self.index_freshness = store::check_index_freshness(self.index_summary.as_ref()).1;
                    self.tools_catalog = pro::detect_tools_catalog(&self.active_drive, self.indexed_count());
                    if self.app_cfg.low_space_alert && !self.low_space_warned {
                        if let Some(low) = self.drives.iter().find(|d| (d.free_bytes / (1024 * 1024 * 1024)) < self.app_cfg.low_space_gb) {
                            self.low_space_warned = true;
                            let free_s = engine::fmt_bytes(low.free_bytes);
                            let msg = if i18n::is_en(&self.lang) {
                                format!("Low disk space on {}: {} left (threshold {} GB)", low.drive, free_s, self.app_cfg.low_space_gb)
                            } else {
                                format!("{} 剩余空间不足（仅剩 {}，低于 {} GB 提醒线）", low.drive, free_s, self.app_cfg.low_space_gb)
                            };
                            self.toast(msg, true);
                        }
                    }
                }
                BgMsg::Usn(u) => {
                    // Never overwrite saved USN cursor before deltas are actually applied!
                    self.usn_status = Some(u);
                    self.tools_catalog = pro::detect_tools_catalog(&self.active_drive, self.indexed_count());
                }
                BgMsg::Breakdown { epoch, bd, used_mft, mft_recs, mft_index, mft_arena, mft_usn } => {
                    if epoch != self.cancel_epoch { continue; }
                    store::save_ui_breakdown_cache(&bd);
                    let _ = engine::maybe_auto_snapshot(&bd);
                    // Install direct real-FRN $MFT ArenaTree when available (preserves ALL files & real mtimes!).
                    if let Some(tree) = mft_arena {
                        let drv = bd.volume.drive.clone();
                        let n_nodes = tree.len();
                        if let Some((jid, nusn)) = mft_usn {
                            let mut cursors = arena_index::ArenaTree::load_usn_cursors();
                            if let Some(entry) = cursors.iter_mut().find(|(d, _, _)| d.eq_ignore_ascii_case(&drv)) {
                                entry.1 = jid;
                                entry.2 = nusn;
                            } else {
                                cursors.push((drv.clone(), jid, nusn));
                            }
                            let _ = arena_index::ArenaTree::save_usn_cursors(&cursors);
                        }
                        self.arena = Some(tree);
                        self.refresh_top_exts();
                        self.tools_catalog = pro::detect_tools_catalog(&self.active_drive, n_nodes);
                    } else if !mft_index.is_empty() {
                        if let Some((merged, msum)) = store::merge_drive_index_entries(&bd.volume.drive, &mft_index, mft_usn) {
                            self.index_freshness = store::check_index_freshness(Some(&msum)).1;
                            self.file_index = merged.clone();
                            self.index_summary = Some(msum);
                            self.spawn_arena_rebuild(merged);
                            self.tools_catalog = pro::detect_tools_catalog(&self.active_drive, self.indexed_count());
                        }
                    }
                    self.bd_cache.insert(bd.volume.drive.clone(), bd.clone());
                    if bd.volume.drive == self.active_drive {
                        self.drill_items = bd.items.clone();
                        self.drill_ms = bd.elapsed_ms;
                        self.drill_path = format!("{}\\", bd.volume.drive);
                        self.snapshots = engine::load_snapshots(&self.active_drive);
                        self.breakdown = Some(bd);
                        self.bd_used_mft = used_mft;
                        self.bd_mft_recs = mft_recs;
                        self.bd_busy = false;
                    }
                }
                BgMsg::BreakdownPrewarm { drive, bd } => {
                    store::save_ui_breakdown_cache(&bd);
                    self.bd_cache.insert(drive, bd);
                }
                BgMsg::Children { epoch, path, items, elapsed_ms, is_exp } => {
                    let expected = if is_exp { self.exp_tree_epoch } else { self.drill_epoch };
                    if epoch == expected {
                        let key = path.trim_end_matches('\\').to_lowercase();
                        if self.drill_cache.len() > 64 {
                            self.drill_cache.clear();
                        }
                        self.drill_cache.insert(key, (Instant::now(), items.clone(), elapsed_ms));
                        if is_exp {
                            self.exp_tree_path = path;
                            self.exp_tree_items = items;
                            self.exp_tree_ms = elapsed_ms;
                            self.exp_tree_busy = false;
                        } else {
                            self.drill_path = path;
                            self.drill_items = items;
                            self.drill_ms = elapsed_ms;
                            self.bd_busy = false;
                        }
                    }
                }
                BgMsg::DrillPrewarm { path, items, elapsed_ms } => {
                    let key = path.trim_end_matches('\\').to_lowercase();
                    if self.drill_cache.len() > 64 {
                        self.drill_cache.clear();
                    }
                    self.drill_cache.insert(key, (Instant::now(), items, elapsed_ms));
                }
                BgMsg::DrillLarge { epoch, path, files, elapsed_ms } => {
                    if epoch == self.drill_epoch {
                        if path == self.drill_path {
                            self.drill_files = files;
                            self.drill_ms = elapsed_ms;
                        }
                        self.bd_busy = false;
                    }
                }
                BgMsg::CacheChildren { parent_path, items } => {
                    self.cache_sub_parent = Some(parent_path);
                    self.cache_sub_selected.clear();
                    for it in &items {
                        if native_cleanup::is_safe_with_exclusions(Path::new(&it.path), &self.exclusions) {
                            self.cache_sub_selected.insert(it.path.clone());
                        }
                    }
                    self.cache_sub_items = items;
                }
                BgMsg::Apps { epoch, apps, catalog, elapsed_ms } => {
                    if epoch == self.cancel_epoch {
                        store::save_apps_cache(&apps);
                        self.apps = apps;
                        self.mig_catalog = catalog;
                        self.apps_ms = elapsed_ms;
                        self.apps_busy = false;
                    }
                }
                BgMsg::Caches { epoch, items, elapsed_ms, is_eod } => {
                    if epoch == self.cancel_epoch {
                        let count = items.len();
                        self.caches = items;
                        self.cache_ms = elapsed_ms;
                        self.cache_busy = false;
                        if is_eod { self.toast(format!("快速扫描完成：{count} 项，耗时 {:.0} ms", elapsed_ms), false); }
                    }
                }
                BgMsg::Orphans { epoch, items, elapsed_ms } => {
                    if epoch == self.cancel_epoch {
                        self.orphans = items;
                        self.orphans_ms = elapsed_ms;
                        self.orphans_busy = false;
                    }
                }
                BgMsg::Large { epoch, items, elapsed_ms } => {
                    if epoch == self.cancel_epoch {
                        self.large_files = items;
                        self.large_ms = elapsed_ms;
                        self.large_busy = false;
                    }
                }
                BgMsg::DupProgress { epoch, pct, msg } => {
                    if epoch == self.cancel_epoch {
                        self.dup_progress = Some((pct, msg));
                    }
                }
                BgMsg::Dups { epoch, groups, elapsed_ms } => {
                    if epoch == self.cancel_epoch {
                        self.dup_page = 0;
                        self.dup_groups = groups;
                        self.recompute_dup_selection();
                        self.dup_ms = elapsed_ms;
                        self.dup_busy = false;
                        self.dup_progress = None;
                    }
                }
                BgMsg::Search { epoch, hits, elapsed_ms, query } => {
                    if epoch == self.cancel_epoch {
                        self.search_hits = hits;
                        self.search_ms = elapsed_ms;
                        self.search_query = query;
                        self.search_busy = false;
                    }
                }
                BgMsg::IndexRebuilt { epoch, entries, summary } => {
                    if epoch == self.cancel_epoch {
                        let n = summary.total_entries;
                        let ms = summary.elapsed_ms;
                        self.index_freshness = store::check_index_freshness(Some(&summary)).1;
                        self.tools_catalog = pro::detect_tools_catalog(&self.active_drive, n);
                        self.file_index = entries.clone();
                        self.index_summary = Some(summary);
                        self.spawn_arena_rebuild(entries);
                        self.index_busy = false;
                        let m = if i18n::is_en(&self.lang) {
                            format!("Index rebuilt: {n} files in {:.0} ms", ms)
                        } else {
                            format!("全盘索引建立完成：{n} 个文件，耗时 {:.0} ms", ms)
                        };
                        self.toast(m, false);
                        let q = self.search_query.clone();
                        self.run_search(q);
                    }
                }
                BgMsg::IndexErr { epoch, msg: e } => {
                    if epoch == self.cancel_epoch {
                        self.index_busy = false;
                        self.toast(e, true);
                    }
                }
                BgMsg::HotCold { epoch, list } => {
                    if epoch == self.cancel_epoch {
                        self.hot_cold = list;
                        self.hot_cold_busy = false;
                    }
                }
                BgMsg::Junctions { epoch, list } => {
                    if epoch == self.cancel_epoch {
                        self.junction_broken_count = list.iter().filter(|h| !h.healthy).count();
                        self.junctions = list;
                        self.junctions_busy = false;
                    }
                }
                BgMsg::Backups(baks) => {
                    self.mig_backups = baks;
                    self.mig_backups_busy = false;
                }
                BgMsg::Hotspots { drive, cat, items } => {
                    if drive == self.active_drive && self.bd_cat_filter == Some(cat) {
                        self.cat_hotspot_items = items;
                    }
                    self.cat_hotspot_busy = false;
                }
                BgMsg::SpaceSuspects { drive, items } => {
                    if drive == self.active_drive {
                        self.space_suspects = items;
                    }
                    self.suspects_busy = false;
                }
                BgMsg::Migration { epoch, items, elapsed_ms, junction_broken_count } => {
                    if epoch == self.cancel_epoch {
                        self.junction_broken_count = junction_broken_count;
                        self.mig_items = items;
                        self.mig_ms = elapsed_ms;
                        self.mig_busy = false;
                    }
                }
                BgMsg::MigrationDone(res) => {
                    self.mig_busy = false;
                    match res {
                        Ok(ok) => {
                            self.toast(format!("无损搬家成功（{}），原目录已备份为 .bak", engine::fmt_bytes(ok.copied_bytes)), false);
                            self.ledger_entries = extras::load_ledger(40);
                            self.spawn_overview_refresh();
                            self.spawn_mig();
                            self.spawn_junctions();
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                BgMsg::RestoreDone(res) => {
                    self.mig_busy = false;
                    match res {
                        Ok(prev) => {
                            self.toast(format!("已搬回原位，原目标保留作备份：{prev}"), false);
                            self.ledger_entries = extras::load_ledger(40);
                            self.spawn_overview_refresh();
                            self.spawn_mig();
                            self.spawn_junctions();
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                BgMsg::UnmountDone(res) => {
                    self.junctions_busy = false;
                    match res {
                        Ok(()) => {
                            self.toast("已安全卸载失效死链，未触动目标盘文件", false);
                            self.ledger_entries = extras::load_ledger(40);
                            self.spawn_junctions();
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                BgMsg::RepairDone(res) => {
                    self.junctions_busy = false;
                    match res {
                        Ok((b, kept)) => {
                            let extra = if kept > 0 { format!("（{kept} 个同名冲突已自动保留双份副本）") } else { String::new() };
                            self.toast(format!("已合并新文件（{}）并恢复文件夹连接{extra}", engine::fmt_bytes(b)), false);
                            self.ledger_entries = extras::load_ledger(40);
                            self.drill_cache.clear();
                            self.spawn_junctions();
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                BgMsg::RelinkDone(res) => {
                    self.junctions_busy = false;
                    match res {
                        Ok(()) => {
                            self.toast("已把原位置重新连到目标盘旧数据（未覆盖任何文件）", false);
                            self.ledger_entries = extras::load_ledger(40);
                            self.spawn_junctions();
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                BgMsg::HardlinkDone(res) => {
                    self.dup_busy = false;
                    match res {
                        Ok(saved) => {
                            self.toast(format!("省空间合并成功，省下 {}（两处都能照常打开）", engine::fmt_bytes(saved)), false);
                            self.ledger_entries = extras::load_ledger(40);
                            self.spawn_dups();
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                BgMsg::BatchHardlinkDone { merged, bytes, skipped } => {
                    self.dup_busy = false;
                    self.toast(format!("批量合并完成：合并 {merged} 组（省 {}），跨盘/跳过 {skipped} 项", engine::fmt_bytes(bytes)), merged == 0 && skipped > 0);
                    self.ledger_entries = extras::load_ledger(40);
                    self.spawn_dups();
                }
                BgMsg::EmptyRbDone(res) => {
                    self.empty_rb_busy = false;
                    match res {
                        Ok(()) => {
                            self.refresh_recycle_bin_now();
                            self.toast(i18n::tr(&self.lang, "Windows 回收站已安全清空", "Windows Recycle Bin emptied"), false);
                            self.spawn_overview_refresh();
                        }
                        Err(e) => {
                            self.refresh_recycle_bin_now();
                            self.toast(e, true);
                        }
                    }
                }
                BgMsg::Heuristic { epoch, stats } => {
                    if epoch != self.cancel_epoch { continue; }
                    let n = stats.findings.len();
                    let gb = stats.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                    self.heur_stats = Some(stats);
                    self.heur_busy = false;
                    self.toast(
                        if i18n::is_en(&self.lang) {
                            format!("Deep Find complete: {n} items ({gb:.1} GB)")
                        } else {
                            format!("深查完成：找到 {n} 处可能可清的缓存/残留（约 {gb:.1} GB）")
                        },
                        false,
                    );
                }
                BgMsg::JudgeReply { text } => {
                    self.judge_busy = false;
                    self.report_preview_md = text;
                    self.report_scroll = 0;
                    self.modal = Some(PendingModal {
                        title: i18n::tr(&self.lang, "AI 分析建议（系统重要文件已锁定保护）", "AI Analysis (System Files Protected)").into(),
                        line1: i18n::tr(&self.lang, "仅分析文件夹结构，不上传用户名和文件内容；没配 API 也会离线分析。", "Structure only; zero username or file contents uploaded.").into(),
                        line2: String::new(),
                        confirm_label: i18n::tr(&self.lang, "知道了", "Close").into(),
                        is_danger: false,
                        kind: ModalKind::ReportPreview,
                    });
                }
                BgMsg::ArenaReady { tree } => {
                    self.arena = Some(tree);
                    self.refresh_top_exts();
                    // Memory diet: drop duplicate Vec<IndexedEntry> once compact SoA ArenaTree is live!
                    if !self.file_index.is_empty() {
                        self.file_index.clear();
                        self.file_index.shrink_to_fit();
                    }
                }
                BgMsg::StartupHydrate {
                    arena,
                    index_summary,
                    index_freshness,
                    archive_preview,
                    mig_safety,
                    env_statuses,
                    premount_statuses,
                    tools_catalog,
                    ledger_entries,
                    mig_history,
                    cached_apps,
                    interrupted_migs,
                    healed_hardlinks,
                    installed_app_roots,
                    vault_items,
                    snapshots,
                    ai_deep_dl,
                    rulepack_summary,
                    ai_profiles,
                } => {
                    self.hydrate_busy = false;
                    self.installed_app_roots = installed_app_roots;
                    if self.vault_items.is_empty() { self.vault_items = vault_items; }
                    if self.snapshots.is_empty() { self.snapshots = snapshots; }
                    if self.ai_deep.is_none() { self.ai_deep = ai_deep_dl; }
                    self.rulepack_summary = rulepack_summary;
                    if self.ai_profiles.is_empty() { self.ai_profiles = ai_profiles; }
                    let im_cnt = interrupted_migs.len();
                    self.interrupted_migs = interrupted_migs;
                    if healed_hardlinks > 0 {
                        self.toast(
                            if self.lang == "en" {
                                format!("Auto-healed {healed_hardlinks} interrupted hardlink swap(s) safely")
                            } else {
                                format!("已自动修复 {healed_hardlinks} 个上次中断的硬链接合并，文件已完整复原")
                            },
                            false,
                        );
                    } else if im_cnt > 0 {
                        self.toast(
                            if self.lang == "en" {
                                format!("Detected {im_cnt} interrupted migration(s) with intact backup — open Migration › History to recover")
                            } else {
                                format!("检测到 {im_cnt} 个上次中断的搬家事务（备份完整），请到「无损搬家 › 记录/备份」一键恢复")
                            },
                            true,
                        );
                    }
                    if let Some(a) = arena {
                        self.arena = Some(a);
                        self.refresh_top_exts();
                        self.file_index.clear();
                        self.file_index.shrink_to_fit();
                    }
                    if index_summary.is_some() { self.index_summary = index_summary; }
                    self.index_freshness = index_freshness;
                    if self.archive_preview.is_empty() { self.archive_preview = archive_preview; }
                    if self.mig_safety.is_empty() { self.mig_safety = mig_safety; }
                    self.env_statuses = env_statuses;
                    self.premount_statuses = premount_statuses;
                    self.tools_catalog = tools_catalog;
                    self.ledger_entries = ledger_entries;
                    self.mig_history = mig_history;
                    if !self.apps_loaded && !cached_apps.is_empty() {
                        self.apps = cached_apps;
                        self.apps_loaded = true;
                    }
                    if let Some(q) = self.pending_startup_search.take() {
                        self.run_search(q);
                    } else if self.exp_sub == ExpSub::Search && self.search_hits.is_empty() && self.arena.as_ref().is_some_and(|a| !a.is_empty()) {
                        let q = self.search_query.clone();
                        self.run_search(q);
                    }
                    if self.pending_startup_large {
                        self.pending_startup_large = false;
                        self.spawn_large();
                    }
                }
                BgMsg::SimilarPhotos { epoch, groups, elapsed_ms } => {
                    if epoch != self.cancel_epoch { continue; }
                    let n = groups.len();
                    self.sim_groups = groups;
                    self.sim_ms = elapsed_ms;
                    self.sim_busy = false;
                    self.toast(
                        if i18n::is_en(&self.lang) {
                            format!("Found {n} similar photo groups ({elapsed_ms:.0} ms)")
                        } else {
                            format!("找到 {n} 组相似照片（{elapsed_ms:.0} ms，已跳过游戏和软件素材）")
                        },
                        false,
                    );
                }
                BgMsg::HygieneDone { items } => {
                    let n = items.len();
                    self.hygiene_items = items;
                    self.hygiene_busy = false;
                    self.toast(
                        if i18n::is_en(&self.lang) {
                            format!("Hygiene scan complete: {n} items")
                        } else {
                            format!("卫生检查完成：发现 {n} 个空文件夹或失效快捷方式")
                        },
                        false,
                    );
                }
                BgMsg::HealthMeta { drives, hidden, startup } => {
                    self.drive_health = drives;
                    self.hidden_space = hidden;
                    self.startup_apps = startup;
                }
                BgMsg::DomesticApps(list) => {
                    self.domestic_apps = list;
                    self.domestic_busy = false;
                }
                BgMsg::RulepackSynced(res) => {
                    self.rulepack_busy = false;
                    match res {
                        Ok(cnt) => {
                            self.rulepack_summary = rulepack::active_rulepack_summary();
                            self.toast(if i18n::is_en(&self.lang) {
                                format!("Rulepack verified & loaded: {cnt} rules (review required)")
                            } else {
                                format!("规则校验通过并已生效：共 {cnt} 条（默认需你确认才清）")
                            }, false);
                            self.modal = None;
                        }
                        Err(e) => self.toast(i18n::friendly_error(&self.lang, &e), true),
                    }
                }
                BgMsg::WorkerPanic { task, msg } => {
                    match task {
                        "breakdown" | "drill" => self.bd_busy = false,
                        "exp_tree" => self.exp_tree_busy = false,
                        "apps" => self.apps_busy = false,
                        "caches" => self.cache_busy = false,
                        "orphans" => self.orphans_busy = false,
                        "large" => self.large_busy = false,
                        "search" => self.search_busy = false,
                        "domestic" => self.domestic_busy = false,
                        "hygiene" => self.hygiene_busy = false,
                        "heuristic" => self.heur_busy = false,
                        "similar" => self.sim_busy = false,
                        "index" => self.index_busy = false,
                        "hot_cold" => self.hot_cold_busy = false,
                        "hotspots" => self.cat_hotspot_busy = false,
                        "suspects" => self.suspects_busy = false,
                        "junctions" | "unmount" | "repair" | "relink" => self.junctions_busy = false,
                        "mig" | "migrate" | "restore" => self.mig_busy = false,
                        "mig_history" => self.mig_backups_busy = false,
                        "mig_safety" => self.mig_safety_confirm_seq = None,
                        "dup" => { self.dup_busy = false; self.dup_progress = None; }
                        "cleanup" => self.cleanup_busy = false,
                        "empty_rb" => self.empty_rb_busy = false,
                        "ai" => { self.ai_busy = false; self.judge_busy = false; self.ollama_busy = false; }
                        "update" => self.update_checking = false,
                        "rulepack" => self.rulepack_busy = false,
                        _ => {}
                    }
                    self.toast(format!("后台任务 ({task}) 异常已安全隔离：{}", ellipsize_end(&msg, 48)), true);
                }
                BgMsg::JunctionMergePreview { src, dst, conflicts } => {
                    let (line1, line2, confirm_label, policy): (String, String, &'static str, &'static str) = if !conflicts.is_empty() {
                        let sample = &conflicts[0];
                        (
                            format!("发现 {} 个同名冲突文件（如 {}：C盘 {} vs 目标 {}）", conflicts.len(), sample.rel_path, engine::fmt_bytes(sample.src_size), engine::fmt_bytes(sample.dst_size)),
                            "可在下方选择冲突处理策略（默认「保留双份」绝不覆盖任一版本）：".into(),
                            "执行合并并重连".into(),
                            "keep_both",
                        )
                    } else {
                        (
                            format!("将把 {src} 中新增文件合入 {dst}，保留 .bak 后重建联接。"),
                            "不覆盖同名文件，解决软件更新后两边各存一份的占空间问题。".into(),
                            "合并并重连".into(),
                            "keep_newer",
                        )
                    };
                    self.modal = Some(PendingModal {
                        title: i18n::tr(&self.lang, "确认合并新文件并重新连好", "Merge & Reconnect Folder").into(),
                        line1,
                        line2,
                        confirm_label: confirm_label.into(),
                        is_danger: false,
                        kind: ModalKind::RepairJunction { src, dst, policy },
                    });
                }
                BgMsg::MigSafetyReady { seq, rows } => {
                    if seq >= self.mig_safety_seq {
                        self.mig_safety = rows;
                        if self.mig_safety_confirm_seq == Some(seq) {
                            self.mig_safety_confirm_seq = None;
                            if self.mig_safety.iter().all(|s| s.ok) {
                                let name = Path::new(self.mig_custom_src.trim()).file_name().and_then(|s| s.to_str()).unwrap_or("自定义目录").to_string();
                                self.modal = Some(PendingModal {
                                    title: "确认自定义无损搬家".into(),
                                    line1: format!("将把「{name}」迁至 {}", self.mig_custom_dst),
                                    line2: "已通过 5 项安全安检；将自动保留 .bak 备份，失败自动回滚。".into(),
                                    confirm_label: "确认开始搬家".into(),
                                    is_danger: false,
                                    kind: ModalKind::Migrate { src: self.mig_custom_src.trim().to_string(), dst: self.mig_custom_dst.trim().to_string() },
                                });
                            } else {
                                let fail_msg = self.mig_safety.iter().find(|s| !s.ok).map(|s| format!("{}：{}", s.label, s.detail)).unwrap_or_else(|| "5 项安全安检未通过".into());
                                self.toast(fail_msg, true);
                            }
                        }
                    }
                }
                BgMsg::WeeklyTaskDone { next, res } => match res {
                    Ok(msg) => {
                        self.app_cfg.weekly_reminder = next;
                        let _ = store::save_settings(&self.app_cfg);
                        self.toast(msg, false);
                    }
                    Err(e) => self.toast(e, true),
                },
                BgMsg::RulepackOpDone { msg, is_err, summary, close_modal, open_path } => {
                    self.rulepack_summary = summary;
                    if close_modal { self.modal = None; }
                    if let Some(p) = open_path { engine::open_path_in_explorer(&p); }
                    if let Some(m) = msg { self.toast(m, is_err); }
                }
                BgMsg::LedgerReady { entries } => {
                    self.ledger_entries = entries;
                }
                BgMsg::BentoExported(res) => match res {
                    Ok(out) => {
                        extras::append_ledger("生成战报", &out.to_string_lossy(), 0, &format!("分享战绩图 PNG ({})", self.bento_ratio));
                        self.ledger_entries = extras::load_ledger(10);
                        self.toast(format!("已保存战绩图到桌面：{}", out.file_name().unwrap_or_default().to_string_lossy()), false);
                    }
                    Err(e) => self.toast(e, true),
                },
                BgMsg::ArchiveDone { res, preview, ledger } => {
                    self.ledger_entries = ledger;
                    self.archive_preview = preview;
                    match res {
                        Ok((n, b, sk)) => {
                            self.archive_excluded.clear();
                            let msg = if sk > 0 {
                                format!("已整理归档 {n} 个文件（{}），跳过 {sk} 个（见账本）", engine::fmt_bytes(b))
                            } else {
                                format!("已整理归档 {n} 个文件（{}），零覆盖", engine::fmt_bytes(b))
                            };
                            self.toast(msg, sk > 0 && n == 0);
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                BgMsg::VaultOpDone { msg, is_err, items, ledger, removed_heur, requeue_basket } => {
                    self.vault_items = items;
                    self.ledger_entries = ledger;
                    if let Some(p) = removed_heur {
                        if let Some(st) = &mut self.heur_stats {
                            st.findings.retain(|f| !f.path.eq_ignore_ascii_case(&p));
                        }
                        self.drill_cache.clear();
                        self.bd_cache.clear();
                    }
                    if !requeue_basket.is_empty() {
                        self.basket.extend(requeue_basket);
                    }
                    if !is_err && msg.contains("恢复") {
                        self.drill_cache.clear();
                    }
                    self.toast(msg, is_err);
                }
                BgMsg::ReportReady { title, line1, md } => {
                    self.report_preview_md = md;
                    self.report_scroll = 0;
                    self.modal = Some(PendingModal {
                        title,
                        line1,
                        line2: String::new(),
                        confirm_label: i18n::tr(&self.lang, "知道了", "Close").into(),
                        is_danger: false,
                        kind: ModalKind::ReportPreview,
                    });
                }
                BgMsg::MigCatalogReady(catalog) => {
                    self.mig_catalog = catalog;
                }
                BgMsg::ToastNotice { msg, is_err } => {
                    self.toast(msg, is_err);
                }
                BgMsg::UpdateChecked(res) => {
                    self.update_checking = false;
                    match res {
                        Ok((tag, url, newer)) => {
                            let msg = if newer {
                                let safe_dl = if url.starts_with("https://cnb.cool/luo-962464/TidyDrive/")
                                    || url.starts_with("https://github.com/luo-962464/TidyDrive/")
                                {
                                    url
                                } else {
                                    everyday_helpers::CNB_RELEASES_URL.to_string()
                                };
                                self.update_download_url = Some(safe_dl);
                                if i18n::is_en(&self.lang) {
                                    format!("New version {tag} available — click Download below")
                                } else {
                                    format!("发现新版本 {tag}（点下方按钮前往下载）")
                                }
                            } else {
                                self.update_download_url = None;
                                i18n::tr(&self.lang, "当前已是最新版本", "You are on the latest version").to_string()
                            };
                            self.update_status = Some(msg.clone());
                            self.toast(msg, false);
                        }
                        Err(e) => {
                            let fe = i18n::friendly_error(&self.lang, &e);
                            self.update_status = Some(fe.clone());
                            self.toast(fe, true);
                        }
                    }
                }
                BgMsg::MigBakDone(res) => {
                    self.mig_busy = false;
                    match res {
                        Ok((lbl, freed)) => {
                            self.toast(format!("已安全清除「{lbl}」的 .bak 备份（释放 {}）", engine::fmt_bytes(freed)), false);
                            self.mig_history = migrator::load_mig_history(40);
                            self.ledger_entries = extras::load_ledger(40);
                            self.spawn_overview_refresh();
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                BgMsg::MigRollbackDone(res) => {
                    self.mig_busy = false;
                    match res {
                        Ok(src) => {
                            self.toast(format!("已按历史记录搬回原位：{src}"), false);
                            self.mig_history = migrator::load_mig_history(40);
                            self.ledger_entries = extras::load_ledger(40);
                            self.spawn_overview_refresh();
                            self.spawn_mig();
                            self.spawn_junctions();
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                BgMsg::DupConfirmReady { items, est, kept_forced, changed_blocked } => {
                    self.dup_busy = false;
                    let safe_set: HashSet<String> = items.iter().map(|it| it.path.clone()).collect();
                    self.dup_selected.retain(|p| safe_set.contains(p));
                    if kept_forced > 0 || changed_blocked > 0 {
                        self.toast(format!("护栏已生效：保留至少1份拦截 {kept_forced} 项，不可读/内容已变拦截 {changed_blocked} 项"), true);
                    }
                    if items.is_empty() {
                        self.toast(i18n::tr(&self.lang, "没有可回收的多余副本（每组至少保留 1 份）", "No extra duplicate copies to recycle"), true);
                    } else {
                        self.modal = Some(PendingModal {
                            title: i18n::tr(&self.lang, "确认将勾选副本移入回收站", "Recycle Selected Duplicate Copies").into(),
                            line1: format!("{} {} {} ({})", i18n::tr(&self.lang, "共选", "Selected"), items.len(), i18n::tr(&self.lang, "个重复副本，预计释放", "copies, est."), engine::fmt_bytes(est)),
                            line2: if kept_forced > 0 || changed_blocked > 0 {
                                format!("已核对文件内容；每组保留 1 份拦下 {kept_forced} 项，变动/打不开拦下 {changed_blocked} 项。")
                            } else {
                                i18n::tr(&self.lang, "已核对文件内容完全一致，并跳过保护盘文件。", "Verified byte-identical copies; protected files spared.").into()
                            },
                            confirm_label: i18n::tr(&self.lang, "回收所选副本", "Recycle Copies").into(),
                            is_danger: true,
                            kind: ModalKind::Recycle { items, tag: "dups" },
                        });
                    }
                }
                BgMsg::DeepInspect { path, stats } => {
                    if path == self.ai_path { self.ai_deep = Some(stats); }
                }
                BgMsg::AiTestDone(res) => {
                    self.ai_busy = false;
                    match res {
                        Ok((txt, ms)) => {
                            let badge = if i18n::is_en(&self.lang) {
                                format!("OK ({ms} ms): {}", ellipsize_end(&txt, 18))
                            } else {
                                format!("连通成功 ({ms} ms)：{}", ellipsize_end(&txt, 18))
                            };
                            self.ai_test_badge = Some((badge, true));
                            self.toast(i18n::tr(&self.lang, "在线 AI 接口连通成功！", "AI connection test passed!"), false);
                        }
                        Err(e) => {
                            let fe = i18n::friendly_error(&self.lang, &e);
                            self.ai_test_badge = Some((ellipsize_end(&fe, 28), false));
                            self.toast(fe, true);
                        }
                    }
                }
                BgMsg::AiStreamDelta { epoch, kind, delta } => {
                    if epoch == self.ai_req_epoch {
                        if kind == AiSub::Ask {
                            self.ai_ask_answer.get_or_insert_with(String::new).push_str(&delta);
                        } else {
                            self.ai_inspect_answer.get_or_insert_with(String::new).push_str(&delta);
                        }
                    }
                }
                BgMsg::OllamaModels(res) => {
                    self.ollama_busy = false;
                    match res {
                        Ok(list) if !list.is_empty() => {
                            let cnt = list.len();
                            self.ollama_models = list;
                            if self.ai_cfg.model.trim().is_empty() || !self.ollama_models.iter().any(|m| m == &self.ai_cfg.model) {
                                self.ai_cfg.model = self.ollama_models[0].clone();
                            }
                            self.toast(format!("已检测到 {cnt} 个本地 Ollama 模型"), false);
                        }
                        Ok(_) => {
                            self.ollama_models.clear();
                            self.toast(i18n::tr(&self.lang, "Ollama 已连接，但尚未下载任何模型", "Ollama reachable, no models pulled yet"), true);
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                BgMsg::AiReply { epoch, kind, question, res, verdict } => {
                    if epoch != self.ai_req_epoch {
                        // Discard stale response so slow reply for path A never pollutes path B!
                        continue;
                    }
                    self.ai_busy = false;
                    match res {
                        Ok(txt) => {
                            self.ai_last_error = None;
                            if kind == AiSub::Ask {
                                self.ai_ask_answer = Some(txt.clone());
                                self.ai_history.insert(0, (question, txt));
                                self.ai_history.truncate(8);
                            } else if question == self.ai_path {
                                self.ai_inspect_verdict = verdict;
                                self.ai_inspect_answer = Some(txt);
                            }
                        }
                        Err(e) => {
                            let fe = i18n::friendly_error(&self.lang, &e);
                            self.ai_last_error = Some(fe.clone());
                            if kind == AiSub::Ask && self.ai_ask_answer.as_deref() == Some("") {
                                self.ai_ask_answer = None;
                            } else if kind == AiSub::Inspect && self.ai_inspect_answer.as_deref() == Some("") {
                                self.ai_inspect_answer = None;
                            }
                            self.toast(fe, true);
                        }
                    }
                }
                BgMsg::PickedFolder { target, path } => {
                    let clean = path.trim().to_string();
                    *self.field_mut(target) = clean.clone();
                    match target {
                        FocusField::ExpRoot => {
                            if self.exp_sub == ExpSub::Tree { self.spawn_exp_tree(&clean); }
                            else if self.exp_sub == ExpSub::Large { self.spawn_large(); }
                            else if self.exp_sub == ExpSub::Dups { self.spawn_dups(); }
                        }
                        FocusField::DupRef => self.recompute_dup_selection(),
                        FocusField::ArchiveDir => {
                            self.archive_excluded.clear();
                            self.archive_preview = extras::preview_smart_archive_filtered(Path::new(&clean), &self.exclusions, self.archive_min_age_days);
                        }
                        FocusField::MigSrc => {
                            let leaf = Path::new(&clean).file_name().and_then(|s| s.to_str()).unwrap_or("Custom");
                            if self.mig_target != "C:" {
                                self.mig_custom_dst = format!("{}\\TidyDrive\\Custom\\{leaf}", self.mig_target);
                            }
                            self.spawn_mig_safety_check(false);
                        }
                        FocusField::AiPath => self.run_local_ai_inspect(&clean),
                        _ => {}
                    }
                }
                BgMsg::CleanupDone { moved, bytes, skipped, vol_deltas, verified, tag, c_free_before, c_free_after, cleaned_paths } => {
                    self.cleanup_busy = false;
                    self.last_cleanup_paths = cleaned_paths;
                    self.cleanup_report = Some((moved, bytes, skipped.len()));
                    self.cleanup_report_detail = Some((moved, bytes, skipped.clone(), vol_deltas, verified));
                    self.cleanup_c_before_after = if c_free_before > 0 { Some((c_free_before, c_free_after)) } else { None };
                    self.cleanup_blocking_apps = everyday_helpers::infer_blocked_apps_from_skips(&skipped);
                    if moved > 0 {
                        store::invalidate_ui_caches();
                        self.bd_cache.clear();
                        self.drill_cache.clear();
                    }
                    let status = if moved == 0 && !skipped.is_empty() {
                        "error"
                    } else if !skipped.is_empty() {
                        "partial"
                    } else {
                        "ok"
                    };
                    if moved > 0 || !skipped.is_empty() {
                        extras::append_ledger_status("回收清理", tag, bytes, &format!("移入 {moved} 项 / 跳过 {} 项", skipped.len()), status);
                        self.ledger_entries = extras::load_ledger(40);
                    }
                    if skipped.is_empty() {
                        let m = if i18n::is_en(&self.lang) {
                            format!("Moved {moved} items to Recycle Bin ({})", engine::fmt_bytes(bytes))
                        } else {
                            format!("已移入回收站 {moved} 项（{}）", engine::fmt_bytes(bytes))
                        };
                        self.toast(m, false);
                    } else if moved > 0 {
                        self.toast(format!("移入 {moved} 项（{}），跳过 {} 项：{}", engine::fmt_bytes(bytes), skipped.len(), skipped[0].1), true);
                    } else {
                        self.toast(format!("未能移入：{}（{} 项跳过）", skipped[0].1, skipped.len()), true);
                    }
                    self.spawn_overview_refresh();
                    if tag == "caches" { self.spawn_caches(self.cache_is_eod); }
                    else if tag == "domestic" { self.spawn_domestic_apps(); }
                    else if tag == "orphans" { self.spawn_orphans(); }
                    else if tag == "dups" { self.spawn_dups(); }
                    else if tag == "large" { self.spawn_large(); }
                    else if tag == "exp_tree" { let p = self.exp_tree_path.clone(); self.spawn_exp_tree(&p); }
                    else if tag == "mig_bak" { self.spawn_mig_history(); }
                    else if tag == "basket" {
                        let skip_set: HashSet<String> = skipped.iter().map(|(p, _)| p.to_lowercase()).collect();
                        self.basket.retain(|b| skip_set.contains(&b.path.to_lowercase()));
                        if self.nav == 2 && self.exp_sub == ExpSub::Large { self.spawn_large(); }
                        else if self.nav == 2 && self.exp_sub == ExpSub::Similar { self.spawn_similar_photos(); }
                        else if self.nav == 2 && self.exp_sub == ExpSub::Hygiene { self.spawn_hygiene(); }
                    }
                    else if self.nav == 0 {
                        let d = self.active_drive.clone();
                        self.spawn_breakdown(&d);
                    }
                }
            }
        }
        dirty
    }

    pub(crate) fn sync_dwm(&self) {
        let hwnd = self.hwnd_raw();
        if hwnd != 0 { data::set_window_dwm_style(hwnd, self.dark_mode); }
    }

    pub(crate) fn sync_ime(&self, ime_rect: Option<[f32; 4]>) {
        if let Some(w) = &self.window {
            let allow = self.input.focused.is_some() && !matches!(self.input.focused, Some(FocusField::ApiKey));
            w.set_ime_allowed(allow);
            if allow {
                if let Some(r) = ime_rect {
                    w.set_ime_cursor_area(LogicalPosition::new(r[0], r[1]), LogicalSize::new(r[2], r[3]));
                }
            }
        }
    }

    pub(crate) fn handle_submit_focused(&mut self) {
        let Some(f) = self.input.focused else { return; };
        match f {
            FocusField::CacheSearch => self.reset_scroll(0.0),
            FocusField::SearchQuery => { let q = self.search_query.clone(); self.run_search(q); }
            FocusField::ExpRoot => match self.exp_sub {
                ExpSub::Search => { let q = self.search_query.clone(); self.run_search(q); }
                ExpSub::Large => self.spawn_large(),
                ExpSub::Tree => { let p = self.exp_tree_path.clone(); self.spawn_exp_tree(&p); }
                ExpSub::Dups => self.spawn_dups(),
                ExpSub::Similar => self.spawn_similar_photos(),
                ExpSub::Hygiene => self.spawn_hygiene(),
            },
            FocusField::DupRef => {
                self.recompute_dup_selection();
                self.spawn_dups();
            }
            FocusField::ArchiveDir => {
                self.archive_preview = extras::preview_smart_archive_filtered(Path::new(&self.archive_dir), &self.exclusions, self.archive_min_age_days);
                self.toast(format!("已预览归档目录：{} 项", self.archive_preview.len()), false);
            }
            FocusField::MigSrc | FocusField::MigDst => {
                self.spawn_mig_safety_check(false);
            }
            FocusField::MigPinName => self.handle_pin_custom_mig(),
            FocusField::AiPath => { let p = self.ai_path.clone(); self.run_local_ai_inspect(&p); }
            FocusField::AiQuestion => { let q = self.ai_question.clone(); self.spawn_ai_ask(q); }
            FocusField::AiProfileName => self.handle_save_ai_profile_slot(),
            FocusField::ApiUrl | FocusField::ApiModel | FocusField::ApiKey | FocusField::AiTimeout => {
                let sec = self.ai_timeout_in.trim().parse::<u32>().unwrap_or(25).clamp(5, 120);
                self.ai_cfg.timeout_sec = sec;
                self.ai_timeout_in = sec.to_string();
                self.ai_last_ep_fp = ai_client::endpoint_fingerprint(&self.ai_cfg.provider, &self.ai_cfg.base_url);
                let _ = ai_client::save_ai_config(&self.ai_cfg);
                self.toast(i18n::tr(&self.lang, "已保存 AI 设置（密钥已加密存在本机）", "AI settings saved (encrypted locally)"), false);
            }
            FocusField::SetDefaultDrive | FocusField::SetPrefMig | FocusField::SetLowGb | FocusField::SetBigMb | FocusField::SetDupMb | FocusField::SetPreviewTimeout | FocusField::SetPreviewMax => self.apply_and_save_settings(),
            FocusField::ExclInput => self.add_exclusion_from_input(),
            FocusField::RuleName | FocusField::RulePath | FocusField::RuleReason => self.add_rule_from_input(),
            FocusField::LedgerFilter => self.reset_scroll(0.0),
            FocusField::OrphanLinkSrc => {
                if let Some(m) = &self.modal {
                    if matches!(m.kind, ModalKind::OrphanRelink(_)) {
                        let dst = if let ModalKind::OrphanRelink(d) = &m.kind { d.clone() } else { String::new() };
                        let src = self.orphan_link_src.trim().to_string();
                        if src.len() >= 4 {
                            self.modal = None;
                            self.spawn_relink_keep(src, dst);
                        }
                    }
                }
            }
            FocusField::RulepackUrl | FocusField::RulepackSha => {
                if !self.rulepack_busy && !self.rulepack_url_in.trim().is_empty() && self.rulepack_sha_in.trim().len() == 64 {
                    self.rulepack_busy = true;
                    let url = self.rulepack_url_in.clone();
                    let sha = self.rulepack_sha_in.clone();
                    let tx = self.tx.clone();
                    self.spawn_guarded("rulepack", move || {
                        let _ = tx.send(BgMsg::RulepackSynced(rulepack::fetch_rulepack_from_https(&url, &sha)));
                    });
                }
            }
        }
    }

    pub(crate) fn apply_and_save_settings(&mut self) {
        let low = self.set_low_gb.trim().parse::<u64>().unwrap_or(20).clamp(1, 500);
        let big = self.set_big_mb.trim().parse::<u64>().unwrap_or(100).clamp(1, 10240);
        let dup = self.set_dup_mb.trim().parse::<u64>().unwrap_or(20).clamp(1, 10240);
        let pto = self.set_prev_timeout.trim().parse::<u32>().unwrap_or(8).clamp(2, 60);
        let pmax = self.set_prev_max.trim().parse::<usize>().unwrap_or(15_000).clamp(500, 100_000);
        let sec = self.ai_timeout_in.trim().parse::<u32>().unwrap_or(self.ai_cfg.timeout_sec).clamp(5, 120);
        self.app_cfg.low_space_gb = low;
        self.app_cfg.large_min_mb = big;
        self.app_cfg.dup_min_mb = dup;
        self.app_cfg.default_drive = self.set_default_drive.trim().to_uppercase();
        self.app_cfg.preferred_mig = self.set_pref_mig.trim().to_uppercase();
        self.app_cfg.rule_preview_timeout_sec = pto;
        self.app_cfg.rule_preview_max_entries = pmax;
        self.app_cfg.theme = if self.dark_mode { "dark" } else { "light" }.into();
        self.app_cfg.lang = self.lang.clone();
        self.large_min_mb = big;
        self.dup_min_mb = dup;
        self.set_low_gb = low.to_string();
        self.set_big_mb = big.to_string();
        self.set_dup_mb = dup.to_string();
        self.set_prev_timeout = pto.to_string();
        self.set_prev_max = pmax.to_string();
        if sec != self.ai_cfg.timeout_sec {
            self.ai_cfg.timeout_sec = sec;
            let _ = ai_client::save_ai_config(&self.ai_cfg);
        }
        self.ai_timeout_in = sec.to_string();
        match store::save_settings(&self.app_cfg) {
            Ok(()) => self.toast(i18n::tr(&self.lang, "偏好参数已持久化保存", "Settings saved"), false),
            Err(e) => self.toast(e, true),
        }
    }

    pub(crate) fn handle_save_ai_profile_slot(&mut self) {
        let sec = self.ai_timeout_in.trim().parse::<u32>().unwrap_or(25).clamp(5, 120);
        self.ai_cfg.timeout_sec = sec;
        self.ai_timeout_in = sec.to_string();
        self.ai_profile_seq = self.ai_profile_seq.wrapping_add(1);
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let id = format!("slot_{ms}_{}", self.ai_profile_seq);
        let label = if self.ai_profile_name.trim().is_empty() {
            format!("{} · {}", self.ai_cfg.provider, self.ai_cfg.model)
        } else {
            self.ai_profile_name.trim().to_string()
        };
        let mut cfg = self.ai_cfg.clone();
        cfg.enabled = cfg.provider != "offline";
        // Dedup by (provider, base_url, model) so same model across two endpoints can coexist!
        self.ai_profiles.retain(|p| !(p.label == label || (p.config.provider == cfg.provider && p.config.base_url.eq_ignore_ascii_case(&cfg.base_url) && p.config.model == cfg.model)));
        self.ai_profiles.insert(0, AiProfileEntry { id, label, config: cfg.clone() });
        match ai_client::save_ai_profiles(&self.ai_profiles).and_then(|_| ai_client::save_ai_config(&cfg)) {
            Ok(()) => {
                self.ai_cfg.enabled = cfg.enabled;
                self.ai_profile_name.clear();
                self.ai_last_ep_fp = ai_client::endpoint_fingerprint(&self.ai_cfg.provider, &self.ai_cfg.base_url);
                self.toast(i18n::tr(&self.lang, "已存为新配置并启用（密钥本机加密）", "Profile saved & activated"), false);
            }
            Err(e) => self.toast(e, true),
        }
    }

    pub(crate) fn add_exclusion_from_input(&mut self) {
        let clean = self.excl_input.trim().to_string();
        if clean.len() < 4 {
            self.toast("请输入有效的保护文件夹完整路径", true);
            return;
        }
        if !self.exclusions.iter().any(|x| x.eq_ignore_ascii_case(&clean)) {
            self.exclusions.push(clean);
            let _ = store::save_exclusions(&self.exclusions);
            self.excl_input.clear();
            self.toast("已加入保护白名单（永不扫描与清理）", false);
        }
    }

    pub(crate) fn add_rule_from_input(&mut self) {
        let name = if self.rule_name_in.trim().is_empty() { "自定义缓存规则".into() } else { self.rule_name_in.trim().to_string() };
        let path = self.rule_path_in.trim().to_string();
        if path.len() < 4 {
            self.toast(i18n::tr(&self.lang, "请填写有效的文件夹路径", "Enter a valid folder path"), true);
            return;
        }
        let reason = if self.rule_reason_in.trim().is_empty() { "用户自定义规则（先核对后移入回收站）".into() } else { self.rule_reason_in.trim().to_string() };
        let risk = if self.rule_risk_in == "L1" { "L1" } else { "L2" }.to_string();
        let action = if self.rule_action_in == "clean_file" { "clean_file" } else { "clean_children" }.to_string();
        self.custom_rules.push(CustomRule { name, path, risk, action, reason, min_age_days: self.rule_min_age_in as f64 });
        let _ = store::save_custom_rules(&self.custom_rules);
        self.rule_name_in.clear();
        self.rule_path_in.clear();
        self.rule_reason_in.clear();
        self.toast(i18n::tr(&self.lang, "已保存自定义清理规则，下次扫描瘦身生效", "Custom rule saved for next scan"), false);
    }

    pub(crate) fn handle_pin_custom_mig(&mut self) {
        let path = self.mig_custom_src.trim().to_string();
        if !Path::new(&path).is_dir() {
            self.toast(i18n::tr(&self.lang, "源路径不存在，无法固定到关注列表", "Source directory not found"), true);
            return;
        }
        let name = if self.mig_pin_name.trim().is_empty() {
            Path::new(&path).file_name().and_then(|s| s.to_str()).unwrap_or("自定义大户").to_string()
        } else {
            self.mig_pin_name.trim().to_string()
        };
        if !self.custom_mig_pins.iter().any(|x| x.path.eq_ignore_ascii_case(&path)) {
            let id = format!("pin_{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
            self.custom_mig_pins.push(CustomMigPreset { id, name, path, hint: "用户置顶关注目录".into() });
            let _ = store::save_custom_mig_presets(&self.custom_mig_pins);
            self.mig_pin_name.clear();
            if self.mig_loaded { self.spawn_mig(); }
            self.toast(i18n::tr(&self.lang, "已置顶并合并到推荐列表测算大小", "Pinned & merged into list"), false);
        }
    }

}
