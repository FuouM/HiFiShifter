//! ARA 文档存档：把插件的编辑交给宿主的工程存档通道。
//!
//! 【为什么需要它】ARA 的 `storeDocumentToArchive` / `beginRestoringDocumentFromArchive`
//! 是宿主保存/重载工程时携带插件状态的通道。此前本插件**没有注册** persistence 能力
//! （`runtime.rs` 的 builder 链里没有 `.persistence(...)`），于是四个存档回调全部以
//! `Unsupported` 告终、返回 `kARAFalse`：宿主每次存盘都被告知"插件存档失败"，
//! 重载时状态全丢。
//!
//! 【为什么它不是唯一的持久化通道】插件的编辑也经 VST3 `IComponent::getState/setState`
//! 持久化（`render/extension.rs` 的 `encode_state` / `restore_state`）。两条通道携带的是
//! **同一份** `EditState`：VST3 组件状态按组件走，ARA 存档按文档走。这里复用同一份
//! 编码与合并逻辑，不另写一套。
//!
//! 【为什么不需要路由表】`PluginBuilder` 是**每个文档控制器一份**的（见 `runtime.rs` 的
//! `document_controller` 闭包），所以 provider 在构造时就能直接拿到所属文档的会话 ——
//! 不存在"该服务哪个文档"的歧义，也就不需要共享登记表。这是比"猜一个当前文档"更强的
//! 保证：猜错会把用户的编辑写到别的轨道上。

use ara2_bridge::core::{AraError, FilterSelection, RestoreFilter, StoreFilter};
use ara2_bridge::plugin::{PartialPersistence, Persistence};
use std::collections::BTreeSet;
use std::sync::{Arc, Weak};

use crate::render::document::DocumentSession;

/// ARA 文档存档 provider，绑定到一份具体的文档会话。
pub struct ArchivePersistence {
    /// 弱引用：文档由 `ModelHandle` 持有，provider 不应延长它的生命周期
    /// （与 `ExtensionOwner::document` 同一口径）。
    document: Weak<DocumentSession>,
}

impl ArchivePersistence {
    /// 绑定一份文档会话。
    pub(crate) fn new(document: &Arc<DocumentSession>) -> Self {
        Self {
            document: Arc::downgrade(document),
        }
    }
}

impl Persistence for ArchivePersistence {
    fn restore_document(&mut self, bytes: &[u8]) -> Result<(), AraError> {
        let Some(document) = self.document.upgrade() else {
            log::warn!("[ara] document archive restore dropped: the document is already gone");
            return Err(AraError::InvalidState(
                "the ARA document was destroyed before its archive could be restored",
            ));
        };
        document.restore_archive(bytes).map_err(|error| {
            // 细节进日志；返回给宿主的必须是 `&'static str`（`AraError` 的形状），
            // 所以用一条固定措辞，具体原因在上面那行日志里。
            log::error!("[ara] document archive restore failed: {error}");
            AraError::InvalidState("ARA document archive could not be decoded")
        })?;
        // 【为什么是 Warn 而不是 Info】这条通道此前只有 log::info!，而 release 的默认
        // 级别是 Warn（见 diagnostics.rs）—— 用户机器上一条都不落盘，于是
        // "宿主到底有没有走 ARA 存档通道"在真机上**无法回答**。而修法完全取决于它
        // （存档通道 ≠ VST3 组件状态通道）。限流只压重复，不压信号。
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.archive.restored",
            format_args!(
                "[ara] document archive restored: {} byte(s); edits are held until the model \
                 graph is ready",
                bytes.len()
            ),
        );
        Ok(())
    }

    fn store_document(&mut self) -> Result<Vec<u8>, AraError> {
        let Some(document) = self.document.upgrade() else {
            // 文档已释放 ⇒ 没有编辑可存。返回空载荷而不是失败：宿主对失败的反应是提示
            // 用户"插件存档失败"，而这里并没有失败。
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.archive.teardown",
                format_args!("[ara] document archive requested after teardown; storing empty"),
            );
            return Ok(Vec::new());
        };
        let bytes = document.encode_archive().map_err(|error| {
            log::error!("[ara] document archive store failed: {error}");
            AraError::InvalidState("ARA document archive could not be encoded")
        })?;
        // 同 restore_document：这一行是"宿主确实走存档通道"的唯一证据。
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.archive.stored",
            format_args!("[ara] document archive stored: {} byte(s)", bytes.len()),
        );
        Ok(bytes)
    }
}

/// ARA 2 的**部分存档**：按宿主给出的筛选只保存被选中的对象。
///
/// 【为什么必须实现它】宿主可以只保存"它知道变过的"那部分（`storeObjectsToArchive` 的
/// 筛选正是为此而设，`ARAInterface.h:2979-2988`）。此前只注册了整份存档，于是任何带筛选
/// 的保存都会拿到 `kARAFalse` —— 宿主据此认为"插件存档失败"，做增量保存时**丢掉**编辑。
impl PartialPersistence for ArchivePersistence {
    fn restore_objects(
        &mut self,
        filter: &FilterSelection<RestoreFilter>,
        bytes: &[u8],
    ) -> Result<(), AraError> {
        let Some(document) = self.document.upgrade() else {
            log::warn!("[ara] partial archive restore dropped: the document is already gone");
            return Err(AraError::InvalidState(
                "the ARA document was destroyed before its partial archive could be restored",
            ));
        };
        let outcome = match filter {
            // null 筛选 = 整份文档，走同一条完整恢复路径。
            FilterSelection::All => document.restore_archive(bytes),
            FilterSelection::Selected(filter) => {
                // 【为什么必须做 ID 重映射】persistentID 只保证**文档内**唯一，跨文档导入
                // 时宿主要求把存档 ID 映射到当前图里的 ID（`ARAInterface.h:2291-2294`）。
                // 直接按存档 ID 合入会把参数挂到一个不存在的键上 —— 静默丢失。
                let remap = filter
                    .audio_modifications()
                    .iter()
                    .map(|mapping| {
                        (
                            mapping.archive_id().to_owned(),
                            mapping.current_id().to_owned(),
                        )
                    })
                    .collect::<Vec<_>>();
                document.restore_archive_partial(bytes, &remap)
            }
        };
        outcome.map_err(|error| {
            log::error!("[ara] partial archive restore failed: {error}");
            AraError::InvalidState("ARA partial archive could not be decoded")
        })?;
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.archive.partial-restored",
            format_args!(
                "[ara] partial archive restored: {} byte(s); it is merged by key once the model \
                 graph is ready",
                bytes.len()
            ),
        );
        Ok(())
    }

    fn store_objects(
        &mut self,
        filter: &FilterSelection<StoreFilter>,
    ) -> Result<Vec<u8>, AraError> {
        let Some(document) = self.document.upgrade() else {
            log::info!("[ara] partial archive requested after teardown; storing empty");
            return Ok(Vec::new());
        };
        let (modifications, document_data) = match filter {
            FilterSelection::All => (None, true),
            FilterSelection::Selected(filter) => {
                // 筛选交出的句柄要映射回插件自己的 persistentID —— 权威表按它索引。
                let ids = filter
                    .audio_modifications()
                    .iter()
                    .filter_map(|handle| {
                        document.modification_id_for_handle(handle.index(), handle.session())
                    })
                    .collect::<BTreeSet<_>>();
                (Some(ids), filter.includes_document_data())
            }
        };
        let bytes = document
            .encode_partial(modifications.as_ref(), document_data)
            .map_err(|error| {
                log::error!("[ara] partial archive store failed: {error}");
                AraError::InvalidState("ARA partial archive could not be encoded")
            })?;
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.archive.partial-stored",
            format_args!(
                "[ara] partial archive stored: {} byte(s); {} modification(s) selected",
                bytes.len(),
                modifications.as_ref().map_or(0, BTreeSet::len)
            ),
        );
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests;
