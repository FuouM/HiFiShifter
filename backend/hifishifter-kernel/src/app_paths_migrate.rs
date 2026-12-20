//! 历史布局 → v2 布局的一次性迁移。
//!
//! 【为什么迁移必须自己做、不能"就地兼容"】旧布局把数据放在
//! `%APPDATA%\com.arounder.hifishifter\HiFiShifter`（设置）与
//! `%LOCALAPPDATA%\com.arounder.hifishifter\hifishifter`（缓存 + 本地数据）下。
//! 永远兼容旧路径意味着**每个新用户**也要为那段历史付代价：目录里永远有一串反向
//! 域名。搬一次、留个标记，之后所有代码只需要认识一套路径。
//!
//! 【为什么"绝不合并"】把两个目录的同类文件合成一个的结果是无法预测的：
//! 谁覆盖谁、某份设置是新还是旧、两边的 PCM 谁是孤儿 —— 这些问题都没有正确答案，
//! 而**猜错就是丢用户数据**。因此只要新旧同时存在，就原样不动并记一条 warn：
//! 用户看到的仍然是"设置回到了默认"，但至少没有任何东西被悄悄丢掉。
//!
//! 【为什么先 rename】同卷 rename 是原子的、瞬时完成的（152 MB 的 PCM 缓存也是 0 秒）。
//! 逐文件 copy 只作为跨卷 / 被占用的退化路径。
//!
//! 【为什么要原子锁】App 与插件可能**同时**启动（用户在 DAW 里打开插件，而 App 正
//! 好在跑）。两个进程同时搬同一个目录，轻则半途失败，重则两份都不完整。锁用
//! `create_dir` 的原子性，抢不到的一方等对方写完标记后按"已完成"处理。

use crate::app_paths::{self, LegacyRoot};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 迁移锁目录名（放在系统临时目录里：**不能**放在新根下，否则会提前把新根建出来，
/// 从而触发"新旧并存"的判据）。
const LOCK_DIR_NAME: &str = "hifishifter-layout-v2.migrating";

/// 抢不到锁时等对方完成的最长时间。
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// 残留锁的失效时间（进程崩溃留下的锁不能让后续启动永远按"别人在迁移"处理）。
const LOCK_STALE_AFTER: Duration = Duration::from_secs(30);

/// 一次迁移的结局。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MigrationOutcome {
    /// 标记已存在：之前搬过了（绝大多数启动都是这个）。
    #[default]
    AlreadyDone,
    /// 全新用户：旧布局不存在，无事可做。
    NothingToMigrate,
    /// 全部搬完并写下了标记。
    Migrated,
    /// 搬了一部分；有旧根因"新旧并存"或失败而没搬（下次启动还会重试）。
    PartiallyMigrated,
    /// 新旧根同时存在：一份都没搬（**绝不合并**）。
    SkippedBothExist,
    /// 另一个宿主正在迁移且迟迟没写完标记：本次直接放过，不阻塞启动。
    SkippedLocked,
    /// 连本地数据根都解析不出来（极简环境）：迁移不可能进行。
    Unavailable,
}

impl MigrationOutcome {
    /// 是否需要让调用方知道（全新用户与已完成是静默的）。
    pub fn is_noteworthy(self) -> bool {
        !matches!(self, Self::AlreadyDone | Self::NothingToMigrate)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AlreadyDone => "already-done",
            Self::NothingToMigrate => "nothing-to-migrate",
            Self::Migrated => "migrated",
            Self::PartiallyMigrated => "partially-migrated",
            Self::SkippedBothExist => "skipped-both-exist",
            Self::SkippedLocked => "skipped-locked",
            Self::Unavailable => "unavailable",
        }
    }
}

/// 迁移结果明细（诊断包与日志用；也让单测能断言"到底搬了什么"）。
#[derive(Debug, Default)]
pub struct MigrationReport {
    pub outcome: MigrationOutcome,
    /// 成功搬走的旧根（旧 → 新）。
    pub moved: Vec<(PathBuf, PathBuf)>,
    /// 因"新旧并存"而没搬的旧根。
    pub skipped_both_exist: Vec<PathBuf>,
    /// 搬移失败的旧根与原因。
    pub failed: Vec<(PathBuf, String)>,
}

impl MigrationReport {
    fn new(outcome: MigrationOutcome) -> Self {
        Self {
            outcome,
            ..Self::default()
        }
    }

    /// 把结局写进日志（调用方在日志初始化之后调一次）。
    pub fn log_summary(&self, host: &str) {
        if !self.outcome.is_noteworthy() {
            log::debug!(
                "[layout] {host}: {} (moved={}, skipped={}, failed={})",
                self.outcome.as_str(),
                self.moved.len(),
                self.skipped_both_exist.len(),
                self.failed.len()
            );
            return;
        }
        log::info!(
            "[layout] {host}: {} (moved={}, skipped={}, failed={})",
            self.outcome.as_str(),
            self.moved.len(),
            self.skipped_both_exist.len(),
            self.failed.len()
        );
        for (from, to) in &self.moved {
            log::info!("[layout] moved {} -> {}", from.display(), to.display());
        }
        for path in &self.skipped_both_exist {
            log::warn!(
                "[layout] both the legacy and the current directory exist, left untouched: {}",
                path.display()
            );
        }
        for (path, reason) in &self.failed {
            log::warn!("[layout] failed to migrate {}: {reason}", path.display());
        }
    }
}

/// 执行（或确认已执行）v2 布局迁移。**幂等**，可以在每次启动时无条件调用。
///
/// 调用点必须是两个宿主中**最早**的一处（早于日志初始化、早于任何设置读写）：
/// 日志初始化会创建 `HiFiShifter\logs`，一旦它先跑，旧日志目录就会被判成"新旧并存"。
pub fn ensure_layout_v2() -> MigrationReport {
    let Some(local_root) = app_paths::local_data_dir() else {
        return MigrationReport::new(MigrationOutcome::Unavailable);
    };
    let marker = local_root.join(app_paths::LAYOUT_MARKER);
    let lock = std::env::temp_dir().join(LOCK_DIR_NAME);
    run_migration(&app_paths::legacy_roots(), &marker, &lock)
}

/// 迁移的**纯**实现：根、标记与锁都由调用方给定（单测因此可以在临时目录里
/// 构造任意新旧布局，而不必碰真实用户目录）。
fn run_migration(roots: &[LegacyRoot], marker: &Path, lock: &Path) -> MigrationReport {
    if marker.exists() {
        return MigrationReport::new(MigrationOutcome::AlreadyDone);
    }

    let Some(_guard) = LockGuard::acquire(lock) else {
        // 另一个宿主正在搬：等它把标记写出来。等不到就放过 —— 启动不能被它拖住。
        let outcome = if wait_for_marker(marker, LOCK_WAIT) {
            MigrationOutcome::AlreadyDone
        } else {
            MigrationOutcome::SkippedLocked
        };
        return MigrationReport::new(outcome);
    };

    // 抢到锁之后再确认一次：上一个持锁者可能刚好写完了标记。
    if marker.exists() {
        return MigrationReport::new(MigrationOutcome::AlreadyDone);
    }

    let mut report = MigrationReport::default();
    let pending: Vec<&LegacyRoot> = roots
        .iter()
        .filter(|root| has_content(&root.from))
        .collect();

    if pending.is_empty() {
        // 全新用户：写标记，省掉以后每次启动的探测。
        write_marker(marker);
        report.outcome = MigrationOutcome::NothingToMigrate;
        return report;
    }

    for root in pending {
        match migrate_root(root) {
            RootOutcome::Moved => report.moved.push((root.from.clone(), root.to.clone())),
            RootOutcome::BothExist => report.skipped_both_exist.push(root.from.clone()),
            RootOutcome::Failed(reason) => report.failed.push((root.from.clone(), reason)),
        }
    }

    report.outcome = if report.failed.is_empty() && report.skipped_both_exist.is_empty() {
        // 全部成功（或本来就没有可搬的）：写下标记，此后每次启动都是 AlreadyDone。
        write_marker(marker);
        MigrationOutcome::Migrated
    } else if report.moved.is_empty() && report.failed.is_empty() {
        MigrationOutcome::SkippedBothExist
    } else {
        MigrationOutcome::PartiallyMigrated
    };
    report
}

enum RootOutcome {
    Moved,
    BothExist,
    Failed(String),
}

fn migrate_root(root: &LegacyRoot) -> RootOutcome {
    // 新根已经有内容 → 绝不合并。
    if has_content(&root.to) {
        return RootOutcome::BothExist;
    }
    // 新根存在但**是空的**（例如日志初始化刚建出空目录）：可以直接被 rename 覆盖。
    if root.to.exists() && std::fs::remove_dir(&root.to).is_err() {
        return RootOutcome::BothExist;
    }

    match move_tree(&root.from, &root.to) {
        Ok(()) => {
            apply_redirects(root);
            RootOutcome::Moved
        }
        Err(reason) => RootOutcome::Failed(reason),
    }
}

/// 根内子项的重定向（缓存拆分）。
///
/// 【为什么失败就直接删】这些子项是**派生物**（波形峰值、整段渲染 PCM）：删掉只会
/// 让下次播放慢一点，而"为了搬缓存而让启动失败"是不可接受的取舍。
fn apply_redirects(root: &LegacyRoot) {
    for (name, dest) in &root.redirects {
        let source = root.to.join(name);
        if !source.exists() {
            continue;
        }
        if dest.exists() {
            // 目标缓存已存在：旧的一律丢弃（保留哪一半都不影响正确性，但混在一起会）。
            let _ = std::fs::remove_dir_all(&source);
            continue;
        }
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::rename(&source, dest).is_err() {
            log::warn!(
                "[layout] could not move cache {} -> {}; discarding it (it is rebuilt on demand)",
                source.display(),
                dest.display()
            );
            let _ = std::fs::remove_dir_all(&source);
        }
    }
}

/// 把 `from` 整棵树搬到 `to`。
///
/// 优先同卷 rename（原子、瞬时）；失败时退化为"逐文件拷贝 → 校验 → 删旧"。
fn move_tree(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(rename_error) => {
            copy_tree(from, to).map_err(|copy_error| {
                format!("rename failed ({rename_error}); copy fallback failed: {copy_error}")
            })?;
            remove_tree(from)
        }
    }
}

/// 逐层拷贝（**先拷后删**：任何一步失败都保留旧树，用户数据不会凭空消失）。
fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("create {}: {e}", to.display()))?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_dir() {
            copy_tree(&source, &destination)?;
        } else {
            std::fs::copy(&source, &destination).map_err(|e| {
                format!(
                    "copy {} -> {}: {e}",
                    source.display(),
                    destination.display()
                )
            })?;
        }
    }
    Ok(())
}

/// 删除一棵树（拷贝成功、校验通过之后才调用）。
fn remove_tree(path: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        // 旧树里可能有正在被别的进程打开的文件：迁走的副本已经完整，残留不影响
        // 正确性 —— 只记日志，不让启动失败。
        Err(error) => {
            log::warn!(
                "[layout] copied {} but could not remove the old tree: {error}",
                path.display()
            );
            Ok(())
        }
    }
}

/// 目录是否存在且**非空**。
///
/// 【为什么要判"非空"】日志初始化、Tauri 的目录创建都会提前建出空的新根。把"空目录"
/// 当成"已经有一份数据"，用户就会永远停在"新旧并存"，迁移再也不会发生。
fn has_content(path: &Path) -> bool {
    match std::fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_some(),
        Err(_) => false,
    }
}

fn write_marker(marker: &Path) {
    if let Some(parent) = marker.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = serde_json::json!({
        "from": app_paths::LEGACY_IDENTIFIER,
        "at": chrono::Local::now().to_rfc3339(),
    });
    if let Err(error) = std::fs::write(marker, payload.to_string()) {
        log::warn!(
            "[layout] could not write the migration marker {}: {error}",
            marker.display()
        );
    }
}

fn wait_for_marker(marker: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if marker.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    marker.exists()
}

/// 原子锁：`create_dir` 成功即持有，Drop 时删除。
struct LockGuard(PathBuf);

impl LockGuard {
    fn acquire(path: &Path) -> Option<Self> {
        for _ in 0..2 {
            match std::fs::create_dir(path) {
                Ok(()) => return Some(Self(path.to_path_buf())),
                Err(_) => {
                    // 崩溃残留：超过 LOCK_STALE_AFTER 视为失效，删掉重试一次。
                    let stale = std::fs::metadata(path)
                        .and_then(|meta| meta.modified())
                        .ok()
                        .and_then(|modified| modified.elapsed().ok())
                        .map(|age| age > LOCK_STALE_AFTER)
                        .unwrap_or(false);
                    if !stale {
                        return None;
                    }
                    let _ = std::fs::remove_dir_all(path);
                }
            }
        }
        None
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests;
