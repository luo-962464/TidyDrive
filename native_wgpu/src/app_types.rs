//! Shared UI enums, action types, modal specs, and pure layout/dedup helpers.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OvSub { Drill, Apps, Snapshots, Health }

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrillMode { Folders, Files, MediaOnly, DevOnly }

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CleanSub { Caches, Domestic, Orphans, Archive, DeepFind, Vault }

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExpSub { Search, Large, Tree, Dups, Similar, Hygiene }

#[derive(Clone)]
pub(crate) struct BasketItem {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) bytes: u64,
    pub(crate) tag: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MigSub { Folders, Software, Links, EnvVars, HotCold, History }

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AiSub { Inspect, Ask }

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CacheFilter { All, L1, L2, System, App, Dev, Migrate }

pub(crate) enum BgMsg {
    Overview { drives: Vec<VolumeStats>, rb: RecycleBinStats, rb_pol: Vec<RecyclePolicy> },
    Breakdown { epoch: u64, bd: DriveBreakdown, used_mft: bool, mft_recs: u64, mft_index: Vec<IndexedEntry>, mft_arena: Option<arena_index::ArenaTree>, mft_usn: Option<(u64, i64)> },
    Children { epoch: u64, path: String, items: Vec<BreakdownItem>, elapsed_ms: f64, is_exp: bool },
    DrillPrewarm { path: String, items: Vec<BreakdownItem>, elapsed_ms: f64 },
    DrillLarge { epoch: u64, path: String, files: Vec<LargeFileItem>, elapsed_ms: f64 },
    CacheChildren { parent_path: String, items: Vec<BreakdownItem> },
    Usn(UsnStatus),
    Apps { epoch: u64, apps: Vec<AppFootprint>, catalog: Vec<migrator::CatalogAppCard>, elapsed_ms: f64 },
    Caches { epoch: u64, items: Vec<CacheEntry>, elapsed_ms: f64, is_eod: bool },
    Orphans { epoch: u64, items: Vec<CacheEntry>, elapsed_ms: f64 },
    Large { epoch: u64, items: Vec<LargeFileItem>, elapsed_ms: f64 },
    Dups { epoch: u64, groups: Vec<DupGroup>, elapsed_ms: f64 },
    Search { epoch: u64, hits: Vec<pro::SearchHit>, elapsed_ms: f64, query: String },
    IndexRebuilt { epoch: u64, entries: Vec<IndexedEntry>, summary: IndexSummary },
    IndexErr { epoch: u64, msg: String },
    HotCold { epoch: u64, list: Vec<pro::HotColdPreset> },
    Junctions { epoch: u64, list: Vec<pro::JunctionHealth> },
    Backups(Vec<migrator::BackupItem>),
    Hotspots { drive: String, cat: &'static str, items: Vec<BreakdownItem> },
    SpaceSuspects { drive: String, items: Vec<extras::SpaceSuspect> },
    Migration { epoch: u64, items: Vec<MigrationCandidate>, elapsed_ms: f64, junction_broken_count: usize },
    MigrationDone(Result<migrator::MigrationResult, String>),
    RestoreDone(Result<String, String>),
    UnmountDone(Result<(), String>),
    RepairDone(Result<(u64, usize), String>),
    RelinkDone(Result<(), String>),
    HardlinkDone(Result<u64, String>),
    BatchHardlinkDone { merged: usize, bytes: u64, skipped: usize },
    EmptyRbDone(Result<(), String>),
    DeepInspect { path: String, stats: DeepPathStats },
    AiReply { epoch: u64, kind: AiSub, question: String, res: Result<String, String>, verdict: Option<ai_client::AiStructuredVerdict> },
    AiStreamDelta { epoch: u64, kind: AiSub, delta: String },
    OllamaModels(Result<Vec<String>, String>),
    AiTestDone(Result<(String, u128), String>),
    PickedFolder { target: FocusField, path: String },
    CleanupDone { moved: usize, bytes: u64, skipped: Vec<(String, String)>, vol_deltas: Vec<(String, i64)>, verified: bool, tag: &'static str, c_free_before: u64, c_free_after: u64, cleaned_paths: Vec<String> },
    DupConfirmReady { items: Vec<native_cleanup::CleanupItem>, est: u64, kept_forced: usize, changed_blocked: usize },
    BreakdownPrewarm { drive: String, bd: DriveBreakdown },
    DupProgress { epoch: u64, pct: f32, msg: String },
    MigBakDone(Result<(String, u64), String>),
    MigRollbackDone(Result<String, String>),
    Heuristic { epoch: u64, stats: heuristic::HeuristicScanStats },
    JudgeReply { text: String },
    ArenaReady { tree: arena_index::ArenaTree },
    RulepackSynced(Result<usize, String>),
    UpdateChecked(Result<(String, String, bool), String>),
    SimilarPhotos { epoch: u64, groups: Vec<media_sim::SimilarPhotoGroup>, elapsed_ms: f64 },
    HygieneDone { items: Vec<v24_features::HygieneItem> },
    HealthMeta { drives: Vec<v24_features::DriveHealthMeta>, hidden: Vec<v24_features::HiddenSpaceRow>, startup: Vec<everyday_helpers::StartupEntry> },
    DomesticApps(Vec<everyday_helpers::DomesticAppRow>),
    WorkerPanic { task: &'static str, msg: String },
    BentoExported(Result<PathBuf, String>),
    ArchiveDone { res: Result<(usize, u64, usize), String>, preview: Vec<extras::ArchiveMove>, ledger: Vec<extras::LedgerEntry> },
    VaultOpDone { msg: String, is_err: bool, items: Vec<quarantine::QuarantineItem>, ledger: Vec<extras::LedgerEntry>, removed_heur: Option<String>, requeue_basket: Vec<BasketItem> },
    ReportReady { title: String, line1: String, md: String },
    MigCatalogReady(Vec<migrator::CatalogAppCard>),
    ToastNotice { msg: String, is_err: bool },
    JunctionMergePreview { src: String, dst: String, conflicts: Vec<migrator::MergeConflict> },
    MigSafetyReady { seq: u64, rows: Vec<migrator::SafetyCheckRow> },
    WeeklyTaskDone { next: bool, res: Result<String, String> },
    RulepackOpDone { msg: Option<String>, is_err: bool, summary: (usize, String, bool), close_modal: bool, open_path: Option<String> },
    LedgerReady { entries: Vec<extras::LedgerEntry> },
    StartupHydrate {
        arena: Option<arena_index::ArenaTree>,
        index_summary: Option<IndexSummary>,
        index_freshness: String,
        archive_preview: Vec<extras::ArchiveMove>,
        mig_safety: Vec<migrator::SafetyCheckRow>,
        env_statuses: Vec<extras::EnvRedirectStatus>,
        premount_statuses: Vec<extras::PreMountStatus>,
        tools_catalog: Vec<pro::EngineToolItem>,
        ledger_entries: Vec<extras::LedgerEntry>,
        mig_history: Vec<migrator::MigHistoryEntry>,
        cached_apps: Vec<AppFootprint>,
        interrupted_migs: Vec<migrator::InterruptedMigration>,
        healed_hardlinks: usize,
        installed_app_roots: Vec<String>,
        vault_items: Vec<quarantine::QuarantineItem>,
        snapshots: Vec<SnapshotFrame>,
        ai_deep_dl: Option<DeepPathStats>,
        rulepack_summary: (usize, String, bool),
        ai_profiles: Vec<AiProfileEntry>,
    },
}

#[derive(Clone)]
pub(crate) enum HitAction {
    Nav(usize),
    OvSub(OvSub),
    DrillMode(DrillMode),
    SelectBdCat(&'static str),
    DrillRoot,
    SelectSnapBaseline(usize),
    RunSpaceThief,
    CleanSub(CleanSub),
    ExpSub(ExpSub),
    MigSub(MigSub),
    AiSub(AiSub),
    SwitchDrive(String),
    RescanBreakdown,
    SetTheme(bool),
    SetLang(&'static str),
    RefreshAll,
    OneClickClean,
    Quit,
    BackParent,
    Drill(String),
    ExpBackParent,
    ExpDrill(String),
    Open(String),
    CopyText(String),
    OpenRecycleBin,
    AskEmptyRecycleBin,
    ExportReport,
    SaveExportReport,
    OpenBentoStudio,
    OpenSafetyNotice,
    RunEngineBench,
    SetBentoRatio(&'static str),
    ToggleBentoPrivacy,
    CopyBentoCaption,
    ExportBentoCard,
    RelaunchAdminMft,
    FocusInput(FocusField),
    BrowseInto(FocusField),
    OpenAiFab,
    SetAiQuickTab(u8),
    InspectAi(String),
    PasteAi,
    RunAiInspect,
    CallOnlineAiInspect,
    CancelAi,
    RetryLastAi,
    DetectOllamaModels,
    SelectOllamaModel(String),
    RememberAsRule,
    AddProtectFromAi(String),
    JumpAiFullPage,
    ClearAiHistory,
    AskAi(String),
    ScanApps,
    ToggleMigSoftRec(bool),
    ToggleExpandApp(String),
    SelectAppForMig { name: String, path: String },
    CaptureSnapshot,
    CompactSnapshots,
    ClearOldSnapshots,
    ScanCaches(bool),
    CancelScans,
    InspectCacheSub { path: String, action: String },
    CloseCacheSub,
    ToggleCacheSubSelect(String),
    AskRecycleCacheSubSelected,
    DismissCleanupReport,
    ExcludePathQuick(String),
    SetCacheDriveC(bool),
    ToggleCacheDrive(String),
    ToggleCacheAge7,
    SetCacheFilter(CacheFilter),
    ToggleCache(usize),
    SelectCachesPreset(u8),
    AskRecycleCaches,
    ScanOrphans,
    ToggleOrphan(usize),
    AskRecycleOrphans,
    SetArchivePreset(String),
    PreviewArchive,
    ToggleArchiveExclude(PathBuf),
    SetArchiveCat(Option<&'static str>),
    SetArchiveMinAge(u64),
    SelectArchivePreset(u8),
    CycleRuleMinAge,
    CopyConfigJson,
    AskExecuteArchive,
    ScanHeuristic,
    SetHeuristicFilter(u8),
    QuarantineNow { path: String, reason: String },
    JudgeHeuristic(usize),
    ExportRulepack,
    OpenRulepackModal,
    ImportRulepackClipboard,
    FetchRulepackHttps,
    RefreshVault,
    RestoreVault(String),
    PurgeVault(String),
    PurgeExpiredVault,
    AskRecycleSingle { path: String, action: String, label: String, tag: &'static str },
    ToggleDupSelect(String),
    SelectDupPreset(u8),
    SetDupPage(usize),
    SetDupPageSize(usize),
    BatchHardlinkDups,
    AskRecycleSelectedDups,
    ConfirmModal,
    CancelModal,
    AskConfirm { title: String, line1: String, line2: String, label: String, danger: bool, action: Box<HitAction> },
    SetExpRoot(String),
    SetSearchCat(Option<&'static str>),
    SetSearchMinMb(u64),
    RebuildFileIndex,
    SetLargeMin(u64),
    ScanLarge,
    SetDupMin(u64),
    SetDupLock(String),
    ScanDups,
    RunSearch(String),
    PasteSearch,
    SetMigTarget(String),
    ScanMig,
    InspectCustomMig,
    ResetMigDst,
    PinCustomMig,
    RemoveMigPin(usize),
    StartCustomMig,
    RefreshMigHistory,
    RefreshLedger,
    ToggleFaq360,
    AskMigrate { src: String, dst: String, name: String },
    AskRestore { src: String, name: String },
    AskUnmountJunction(String),
    AskRepairJunction { src: String, dst: String },
    SetMigRepairPolicy(&'static str),
    AskRelinkKeep { src: String, dst: String },
    OpenOrphanRelink(String),
    RefreshJunctions,
    ApplyEnvRedirects,
    ApplySingleEnv(&'static str),
    PremountJunctions,
    PremountSingle(&'static str),
    HardlinkDup { keep: String, dup: String },
    SelectAiPreset(&'static str),
    ToggleAiEnabled,
    TestAiConnection,
    SaveAiConfig,
    SaveAiProfileSlot,
    EditAiProfile(usize),
    ActivateAiProfile(usize),
    DeleteAiProfile(usize),
    ClearAiForm,
    SaveAppSettings,
    ResetAppSettings,
    AddExclusion,
    RemoveExclusion(usize),
    SetRuleRisk(&'static str),
    SetRuleAction(&'static str),
    AddCustomRule,
    RemoveCustomRule(usize),
    CreateDesktopShortcut,
    CopyMcpConfig,
    ToggleAllowedDrive(String),
    DismissToast,
    ToggleShowAppsGames,
    ToggleDupIncludeApps,
    JumpOverviewDrill,
    ToggleAiSendFilenames,
    ToggleDryRun,
    ToggleLowSpaceAlert,
    ToggleReadonlyMode,
    ToggleSearchSort,
    ExportDiagLog,
    ExportLedgerCsv,
    CheckUpdates,
    ReportBug,
    #[allow(dead_code)]
    AckPanicLog,
    SetLargeColdDays(u64),
    ToggleTreemapMode(bool),
    ExportDiagZip,
    ExportScanCsv,
    ExportScanJson,
    AddToBasket { path: String, name: String, bytes: u64, tag: &'static str },
    #[allow(dead_code)]
    RemoveBasket(usize),
    ClearBasket,
    BasketRecycleAll,
    BasketHoldAll,
    ScanSimilarPhotos,
    ScanHygiene,
    PreviewWinappRules,
    ToggleMigGuide,
    GracefulCloseApps(Vec<String>),
    OpenTaskManager,
    ScanDomesticApps,
    OpenUpdateDownload,
    ToggleWeeklyReminder,
    ShowLastCleanupDetails,
    OpenMsSettings(&'static str),
    JumpSearchExt(String),
    JumpOrphans,
    JumpHealth,
    AskRecycleDomesticSafe,
    SelectEmptyRbDrive(Option<String>),
    CleanupHistoryBackup { id: String, label: String },
    RollbackHistoryMig { id: String, src: String },
    RecoverInterruptedMig { src: String, recovery_path: String, kind: &'static str },
}

pub(crate) struct HitBox {
    pub(crate) rect: [f32; 4],
    pub(crate) action: HitAction,
}

#[derive(Clone)]
pub(crate) struct CtxHit {
    pub(crate) rect: [f32; 4],
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) copy_text: Option<String>,
    pub(crate) allow_inspect: bool,
}

#[derive(Clone)]
pub(crate) struct ContextMenuState {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) copy_text: Option<String>,
    pub(crate) allow_inspect: bool,
}

pub(crate) enum ModalKind {
    Recycle { items: Vec<native_cleanup::CleanupItem>, tag: &'static str },
    EmptyRecycleBin(Option<String>),
    Migrate { src: String, dst: String },
    Restore { src: String },
    UnmountJunction(String),
    RepairJunction { src: String, dst: String, policy: &'static str },
    RelinkKeep { src: String, dst: String },
    OrphanRelink(String),
    Archive(PathBuf),
    BentoStudio,
    AiQuick,
    ReportPreview,
    PanicNotice,
    ActionConfirm(Box<HitAction>),
    SafetyNotice,
    RulepackSync,
    EngineBench,
}

pub(crate) struct PendingModal {
    pub(crate) title: String,
    pub(crate) line1: String,
    pub(crate) line2: String,
    pub(crate) confirm_label: String,
    pub(crate) is_danger: bool,
    pub(crate) kind: ModalKind,
}

pub(crate) fn rgba(r: u8, g: u8, b: u8, a: f32) -> [f32; 4] {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a]
}
pub(crate) fn ru8(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [r, g, b, a]
}
pub(crate) fn score_dup_keeper(path: &str) -> (i32, usize, String) {
    let low = path.to_lowercase().replace('/', "\\");
    let fname = Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
    let mut penalty = 0i32;
    for kw in ["\\temp\\", "\\tmp\\", "\\cache\\", "\\$recycle", "\\downloads\\", "\\desktop\\", "\\appdata\\local\\temp"] {
        if low.contains(kw) { penalty += 40; }
    }
    if low.contains("\\backup") || low.contains("\\bak") || low.contains("备份") { penalty += 20; }
    if fname.contains("副本") || fname.contains("copy") || fname.contains(" (1)") || fname.contains(" (2)") || fname.contains(" (3)") || fname.contains("-copy") {
        penalty += 30;
    }
    if low.starts_with("c:") { penalty += 12; }
    let depth = low.matches('\\').count();
    (penalty, depth, low)
}

pub(crate) fn parse_dup_lock_roots(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(|s| s.trim().to_lowercase().replace('/', "\\"))
        .filter(|s| !s.is_empty())
        .collect()
}

pub(crate) fn path_hits_any_lock(path: &str, locks: &[String]) -> bool {
    if locks.is_empty() { return false; }
    let pl = path.to_lowercase().replace('/', "\\");
    locks.iter().any(|lk| pl.starts_with(lk))
}

pub(crate) fn pick_dup_keeper_idx_multi(paths: &[String], locks: &[String]) -> usize {
    if !locks.is_empty() {
        if let Some(idx) = paths.iter().position(|p| path_hits_any_lock(p, locks)) {
            return idx;
        }
    }
    paths.iter().enumerate()
        .min_by_key(|(_, p)| score_dup_keeper(p))
        .map(|(i, _)| i)
        .unwrap_or(0)
}

pub(crate) fn pick_dup_keeper_idx(paths: &[String], lk_low: &str) -> usize {
    pick_dup_keeper_idx_multi(paths, &parse_dup_lock_roots(lk_low))
}

pub(crate) fn dup_role_reason(path: &str, is_locked: bool, is_keep: bool, is_en: bool) -> &'static str {
    let low = path.to_lowercase().replace('/', "\\");
    let fname = Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
    if is_locked { return if is_en { "Locked ref" } else { "指定保留盘" }; }
    if is_keep {
        if !low.starts_with("c:") { return if is_en { "Data drive" } else { "优先数据盘" }; }
        return if is_en { "Clean path" } else { "推荐保留" };
    }
    if low.contains("\\downloads\\") { return if is_en { "In Downloads" } else { "下载目录副本" }; }
    if low.contains("\\temp\\") || low.contains("\\tmp\\") || low.contains("\\cache\\") { return if is_en { "Temp/cache" } else { "临时缓存副本" }; }
    if fname.contains("副本") || fname.contains("copy") || fname.contains(" (1)") || fname.contains(" (2)") { return if is_en { "Copy name" } else { "副本命名" }; }
    if low.contains("\\desktop\\") { return if is_en { "On Desktop" } else { "桌面副本" }; }
    if low.starts_with("c:") { return if is_en { "On C: drive" } else { "占 C 盘空间" }; }
    if is_en { "Extra copy" } else { "多余副本" }
}

pub(crate) fn in_rect(mx: f32, my: f32, r: [f32; 4]) -> bool {
    mx >= r[0] && mx <= r[0] + r[2] && my >= r[1] && my <= r[1] + r[3]
}
pub(crate) fn est_text_w(s: &str, size: f32) -> f32 {
    s.chars().map(|c| if c.is_ascii() { size * 0.56 } else { size * 1.0 }).sum()
}
pub(crate) fn ellipsize_end(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars { return s.to_string(); }
    let head: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{head}…")
}
pub(crate) fn ellipsize_head(s: &str, max_chars: usize) -> String {
    let cnt = s.chars().count();
    if cnt <= max_chars { return s.to_string(); }
    let tail: String = s.chars().skip(cnt.saturating_sub(max_chars.saturating_sub(1))).collect();
    format!("…{tail}")
}
pub(crate) fn fit_single_line(s: &str, max_px: f32, size: f32, keep_tail: bool) -> String {
    if max_px <= 16.0 || s.is_empty() { return String::new(); }
    let w_of = |ch: char| if ch.is_ascii() { size * 0.62 } else { size * 1.04 };
    let total_w: f32 = s.chars().map(w_of).sum();
    if total_w <= max_px { return s.to_string(); }
    let budget = (max_px - size * 1.04).max(8.0);
    let mut acc = 0.0f32;
    if keep_tail {
        let mut rev: Vec<char> = Vec::new();
        for ch in s.chars().rev() {
            let cw = w_of(ch);
            if acc + cw > budget { break; }
            acc += cw;
            rev.push(ch);
        }
        rev.reverse();
        let tail: String = rev.into_iter().collect();
        format!("…{tail}")
    } else {
        let mut out = String::new();
        for ch in s.chars() {
            let cw = w_of(ch);
            if acc + cw > budget { break; }
            acc += cw;
            out.push(ch);
        }
        format!("{out}…")
    }
}
pub(crate) fn delta_fmt(d: i128) -> String {
    if d >= 0 { format!("+{}", engine::fmt_bytes(d as u64)) } else { format!("-{}", engine::fmt_bytes((-d) as u64)) }
}
pub(crate) fn seg_color(id: &str, dark: bool) -> [f32; 4] {
    match id {
        "system_reserved" => if dark { rgba(123, 138, 159, 1.0) } else { rgba(100, 116, 139, 1.0) },
        "apps_archives" => if dark { rgba(10, 132, 255, 1.0) } else { rgba(0, 122, 255, 1.0) },
        "dev_ai" => if dark { rgba(191, 90, 242, 1.0) } else { rgba(175, 82, 222, 1.0) },
        "media_video" => rgba(255, 159, 10, 1.0),
        "docs_office" => if dark { rgba(48, 209, 88, 1.0) } else { rgba(52, 199, 89, 1.0) },
        "cache_temp" => if dark { rgba(255, 69, 58, 1.0) } else { rgba(255, 59, 48, 1.0) },
        "free" => if dark { rgba(255, 255, 255, 0.14) } else { rgba(226, 232, 242, 0.92) },
        _ => if dark { rgba(108, 116, 134, 0.85) } else { rgba(148, 158, 174, 0.92) },
    }
}
pub(crate) fn clip_rect(r: [f32; 4], clip: [f32; 4]) -> Option<[f32; 4]> {
    let x0 = r[0].max(clip[0]);
    let y0 = r[1].max(clip[1]);
    let x1 = (r[0] + r[2]).min(clip[0] + clip[2]);
    let y1 = (r[1] + r[3]).min(clip[1] + clip[3]);
    if x1 > x0 && y1 > y0 { Some([x0, y0, x1 - x0, y1 - y0]) } else { None }
}
pub(crate) fn load_window_icon() -> Option<Icon> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}
pub(crate) fn filter_allowed_drives(raw: Vec<VolumeStats>, allowed: &[String]) -> Vec<VolumeStats> {
    if allowed.is_empty() {
        return raw;
    }
    let filtered: Vec<VolumeStats> = raw
        .iter()
        .filter(|d| allowed.iter().any(|a| a.eq_ignore_ascii_case(&d.drive)))
        .cloned()
        .collect();
    if filtered.is_empty() { raw } else { filtered }
}

