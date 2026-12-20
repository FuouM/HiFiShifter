//! 宿主GUI清单与ARA播放分配分离；枚举FX真实parent轨道（若它是folder，连同其全部
//! 后代轨道），静音item/空轨不消失。
use super::*;
use std::ffi::CStr;
use std::sync::Arc;

/// 单个 item 的 take 数量上限。REAPER 实际远低于此；设上限只为把畸形/竞态下的
/// `GetMediaItemNumTakes` 返回值挡在枚举循环之外。`pub(super)`：逐 take 写回
/// （`write.rs` 按 GUID 认领 take 指针）用同一道预算。
pub(super) const MAX_TAKES: i32 = 1024;

#[derive(Clone)]
pub(crate) struct UiTake {
    pub geometry: super::super::geometry::HostClipGeometry,
    pub name: String,
    /// 宿主 `GetActiveTake` 指向的那一个；每个 item 恰好一个。
    pub active: bool,
    /// 宿主报告的方向。读不出来时为 `false`（**按正放**）。
    ///
    /// 【为什么不再分三态】方向是纯渲染输入，不是需要用户决策的状态：读不到时按正放
    /// 渲染，与 `loop_enabled`（`geometry.rs` 的同名注释）是同一条纪律。此前把"读不到"
    /// 投影成一个面向用户的提示，等于让用户为一个**不可操作**的内部读数负责。
    pub reversed: bool,
    /// MIDI take 的只读快照；None = 音频 take / 宿主未提供 MIDI API / 这次读失败。
    ///
    /// 【为什么不再另存一份 `midi_hash`】快照里已经有**两个**哈希（规范哈希与宿主令牌），
    /// 再在 UiTake 上抄一份就是第三份真值 —— 而它们此前正是被混用的那两个。
    /// 比较时直接从快照派生（见 `UiTake::midi_content` / `UiTake::midi_token`）。
    pub midi: Option<Arc<MidiTakeSnapshot>>,
    /// 宿主是否把这条 take 报告成 MIDI take。
    ///
    /// 【为什么与 `midi` 分开】空 MIDI take 的快照是 `Some`（0 个音符也是 MIDI），
    /// 但"宿主 MIDI API 不可用"时两者都是 `None`。这个布尔让下游能区分
    /// "这是 MIDI，只是没有内容"与"这是音频"。
    pub midi_is_midi: bool,
    /// 宿主读取降级的原因；`Some` = 这条 take 的某些字段读不出来。
    ///
    /// 【为什么不是 Err】一条 take 的字段问题不允许让同轨其他 item 一起消失
    /// （见 `read_take` 的说明）。降级项仍然进清单，前端据它显示"宿主读取失败"。
    pub degraded: Option<String>,
}

#[derive(Clone)]
pub(crate) struct UiItem {
    /// **本实例写入的那条 take** 的几何。轨道 FX 下它就是 active take（与改动前一致）；
    /// take FX 下它是 `parent(2)` 那一条 —— 否则"非 active take 上的实例"会把几何、
    /// 名称与写回目标一起指到别人的 take 上。
    pub geometry: super::super::geometry::HostClipGeometry,
    pub name: String,
    pub target: HostClipTarget,
    /// 全部 take（含 active）。宿主没有枚举接口时恰好一个元素。
    pub takes: Vec<UiTake>,
    /// 本实例**绑定**的那条 take 的 GUID；`None` = 与 active take 相同（改动前的语义）。
    ///
    /// 【为什么它与 `takes` 里那个 `active` 标记分开】`active` 是**宿主**的选择
    /// （用户按 T 切换的那一条），绑定的 take 是**实例**的归属（take FX 挂在谁身上）。
    /// 轨道 FX 下两者恰好同一条，take FX 下则经常不是 —— 把两者合成一位，就回到了
    /// "非 active take 的实例写到别人的 take 上"。
    pub bound_take: Option<String>,
}
#[derive(Clone)]
pub(crate) struct UiTrack {
    pub guid: String,
    pub id: String,
    pub name: String,
    pub order: i32,
    pub items: Vec<UiItem>,
    /// 所属 folder 轨的 GUID（`None` = 根级）。
    ///
    /// 这是**宿主**给出的父子关系（`I_FOLDERDEPTH` 重建），不是插件的私有分组。
    /// 时间线据此设置 `Track.parent_id`，于是参数根、合成开关与分析算法的既有继承
    /// 逻辑零改动即可工作 —— 注意它只决定**参数根**，与 REAPER 的音频路由无关。
    pub parent_guid: Option<String>,
    /// 本轨是否有 VSTi（TrackFX_GetInstrument >= 0）。用于 MIDI 试听默认值：
    /// 有乐器时默认关闭 HFS 正弦试听，避免与宿主乐器叠音。
    pub has_instrument: bool,
    // 宿主 change 代次字段保留，随 UiTrack 一起快照（当前无读取方）。
    #[allow(dead_code)]
    pub change: i32,
    pub target: HostTrackTarget,
    /// 这一轮枚举里被**跳过**的 item 数（`0` = 完整）。
    ///
    /// 【为什么它必须存在】一条 take 读不出来时我们只降级**那一条 item**（I4：不 panic、
    /// 不整轮失败）。但"少了一条 item 的清单"与"用户真的删了一条 item"在内容比较上
    /// **同形**：两者都表现为 `items.len()` 少一。把它发布出去，就等于把一次授权抖动
    /// 说成一次真实删除 —— 装配随之少一条 clip，53 个实例一起重渲，界面上那条片段闪一下。
    /// 有了这个计数，调用方才能区分"这一轮不完整"与"这一轮真的变了"。
    pub omitted_items: usize,
}

impl UiTrack {
    /// 与另一份枚举结果的**内容**逐字比较（不含指针类 target 与死字段）。
    fn content_matches(&self, other: &Self) -> bool {
        self.guid == other.guid
            && self.id == other.id
            && self.name == other.name
            && self.order == other.order
            && self.parent_guid == other.parent_guid
            && self.has_instrument == other.has_instrument
            && self.items.len() == other.items.len()
            && self
                .items
                .iter()
                .zip(other.items.iter())
                .all(|(a, b)| a.content_matches(b))
    }
}

impl UiItem {
    fn content_matches(&self, other: &Self) -> bool {
        self.geometry == other.geometry
            && self.name == other.name
            && self.bound_take == other.bound_take
            && self.takes.len() == other.takes.len()
            && self
                .takes
                .iter()
                .zip(other.takes.iter())
                .all(|(a, b)| a.content_matches(b))
    }
}

impl UiTake {
    /// 规范内容哈希（blake3）—— "内容变了吗"的**主**判据。
    fn midi_content(&self) -> Option<&str> {
        self.midi
            .as_ref()
            .map(|snapshot| snapshot.data.content_hash.as_str())
    }

    /// 宿主变更令牌 —— **辅**判据。
    ///
    /// 【为什么两个都要比】规范哈希只覆盖我们建模的那部分内容（音符 / 表情 / 长度 /
    /// 速度映射…）。宿主里改一条 text/sysex 事件，规范哈希不变而宿主令牌会变 ——
    /// 那一类变更同样要放行发布，否则插件会一直拿着旧清单。
    fn midi_token(&self) -> Option<&str> {
        self.midi
            .as_ref()
            .and_then(|snapshot| snapshot.host_token.as_deref())
    }

    fn content_matches(&self, other: &Self) -> bool {
        self.geometry == other.geometry
            && self.name == other.name
            && self.active == other.active
            && self.reversed == other.reversed
            /*
             * 【为什么必须比 MIDI 内容】此前清单只比几何 / 名字 / active / reversed：
             * 用户在 REAPER 的 MIDI 编辑器里改了一个音符，`MIDI_GetHash` 变了，但
             * `inventory_content_matches` 仍然判"逐字相同" —— 于是不发布新清单、
             * 不推进 revision，前端也就永远不会重读 MIDI。用户看到的是"插件不反映
             * REAPER 的修改"。
             *
             * `midi.is_some()` 与 `degraded` 同理：快照从"没有"变成"有"（或反过来）
             * 也是内容变化。
             */
            && self.midi_content() == other.midi_content()
            && self.midi_token() == other.midi_token()
            && self.midi.is_some() == other.midi.is_some()
            && self.midi_is_midi == other.midi_is_midi
            && self.degraded == other.degraded
    }
}

/// 一次清单作用域枚举的结果：轨道表 + **这一轮是否完整**。
///
/// 【为什么把"完整"单独建模】清单是装配的输入之一。一份"少了 N 条"的清单会让装配
/// 少 N 条 clip、让 `clip_ids` 变一次、让文档代次前进一格 —— 于是 53 个实例各自重渲
/// 一轮，而用户什么都没做（现场 2026-12-12 18:29–18:30 三次）。I11：`ui_tracks` 的
/// 每一次替换都必须来自一次**完整**枚举；不完整时保留上一份。
pub(crate) struct UiScope {
    pub tracks: Vec<UiTrack>,
    /// `false` = 作用域内至少有一条轨道 / 一个 item 这一轮没读到。
    pub complete: bool,
    /// 第一条不完整的原因（诊断用）。
    pub reason: Option<String>,
}

impl UiScope {
    fn incomplete(reason: String) -> Self {
        Self {
            tracks: Vec::new(),
            complete: false,
            reason: Some(reason),
        }
    }

    /// 由一组轨道汇总出完整性：任何一条轨道有被跳过的 item 都算不完整。
    fn from_tracks(tracks: Vec<UiTrack>, reason: Option<String>) -> Self {
        let omitted: usize = tracks.iter().map(|track| track.omitted_items).sum();
        if omitted == 0 {
            return Self {
                tracks,
                complete: true,
                reason: None,
            };
        }
        Self {
            tracks,
            complete: false,
            reason: reason.or_else(|| Some(format!("{omitted} item(s) were not readable"))),
        }
    }
}

/// 两轮清单枚举的**内容**是否逐字相同。
///
/// 【为什么需要它】"宿主工程状态计数器推进了"（`GetProjectStateChangeCount`）只是
/// 一条**提示**：REAPER 里 item 的选中、视图缩放、光标移动都会推进它，而清单枚举
/// 出的内容可能一字未变。把提示当真相 ⇒ 点选任何 item（包括与本插件无关的）都会
/// 推进 `render_epoch` 并 rearm 渲染 —— 空闲工程也会被这条假变更通道搅出一轮又一轮
/// 全量 mixdown（2026-11-22 现场实测：81 次 mixdown / 7 分钟，全部 `cache_reused=0`）。
/// 枚举结果才是真相：与已发布清单逐字相同 ⇒ 这一轮只记令牌，渲染管线一概不动。
///
/// 【为什么手写字段清单而不是 derive】`target`（item/take/track 的宿主裸地址）与
/// `change`（无读取方的死字段）不参与比较 —— 前者是宿主内部实现细节，比较它会把
/// "内容没变"误判成"变了"。渲染与装配消费的一切都在其余字段里：几何全量
/// （`HostClipGeometry` 的 `PartialEq`）、take 结构、名称、轨道身份与顺序。新增
/// 渲染相关字段时**必须**同步加进来，否则真实变更会被这道闸门吞掉。
pub(crate) fn inventory_content_matches(
    published: &std::collections::BTreeMap<String, UiTrack>,
    enumerated: &std::collections::BTreeMap<String, UiTrack>,
) -> bool {
    published.len() == enumerated.len()
        && published.iter().zip(enumerated.iter()).all(
            |((published_guid, published_track), (enumerated_guid, enumerated_track))| {
                published_guid == enumerated_guid
                    && published_track.content_matches(enumerated_track)
            },
        )
}

impl NativeHost {
    /// 所有查询都在所属UI线程并逐调用授权；没有region也不代表轨道或item已被删除。
    pub(crate) fn ui_track(
        self: &Arc<Self>,
        authorized: &impl Fn() -> bool,
    ) -> Result<UiTrack, String> {
        // 宿主调用必须在宿主线程上执行；不在就投递过去并原地等它完成（见 `host::marshal`）。
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.ui_track(authorized))?;
        }
        if std::thread::current().id() != self.thread {
            return Err("UI inventory queried outside host thread".into());
        }
        let project = self.project(authorized)?;
        let pointer = self._interface.0 as *mut c_void;
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        let track = checked(authorized, || unsafe { (table.parent)(pointer, 1) })?;
        self.ui_track_at(project, track, None, None, authorized)
    }

    /// 本实例**绑定**在这个 item 上的那条 take（指针）；轨道 FX 或别的 item 都是 `None`。
    ///
    /// 【判据为什么只能是指针相等】take 的 GUID 要再问一次宿主才能拿到，而这里已经有
    /// `parent(2)` 那个指针（`HostPlacement::TakeFx` 记的就是它）。同一份 chunk 里
    /// 指针的归属由 `ValidatePtr2` 在探测时核实过。
    fn bound_take_for(&self, item: *mut c_void) -> Option<usize> {
        match self.placement() {
            HostPlacement::TakeFx {
                item: bound_item,
                take,
                ..
            } if bound_item == item as usize => Some(take),
            _ => None,
        }
    }

    /// 本实例的清单作用域。
    ///
    /// * 轨道 FX：本轨 + folder 全部后代 + 自己建出来的轨道（与改动前完全一致）；
    /// * take FX：**只有**自己绑定的那条 take 所属的 item —— 实例只渲染这一条 take，
    ///   把整轨（或整组 folder）列出来会让界面出现大量"看得见、改不了、也不会出声"的
    ///   片段；同一轨上两个 take 实例时，两份清单还会完全相同、互相争同一批 clip。
    ///
    /// 位置读不出来（`Unbound`）时退回轨道语义：那是改动前的行为，宁可多列也不丢。
    pub(crate) fn ui_scope(
        self: &Arc<Self>,
        authorized: &impl Fn() -> bool,
        adopted: &[String],
    ) -> Result<UiScope, String> {
        let placement = self.placement();
        if let HostPlacement::TakeFx { item, track, .. } = placement {
            if !self.on_host_thread() {
                return self.on_host(|| self.ui_scope(authorized, adopted))?;
            }
            let project = self.project(authorized)?;
            let track =
                self.ui_track_at(project, track as *mut c_void, None, Some(item), authorized)?;
            return Ok(UiScope::from_tracks(vec![track], None));
        }
        self.ui_folder_tracks(authorized, adopted)
    }

    /// FX 所在轨道 +（若它是 folder）其全部后代轨道。
    ///
    /// 【为什么要展开】ARA 的 region sequence 之间没有父子边，folder 语义只能从宿主
    /// 清单层取。FX 挂在 folder 轨上时，folder 轨自身通常没有 item —— 只枚举它会让
    /// 整组"看不见"，用户以为插件坏了。
    ///
    /// folder 结构读不出来时（旧宿主、畸形嵌套、未经核对的深度值）**退回单轨**，
    /// 与本次改动之前完全一致：可选增强不得拖垮整份清单。
    /// `adopted` 是**本实例自己建出来的**轨道 GUID（见 `DocumentSession::adopt_track`）。
    ///
    /// 【为什么需要它】"本轨 + 后代"覆盖不到 ∕create_host_track∕ 建出的**兄弟轨**
    /// —— 那条轨道在宿主里真实存在，但按上面的范围永远枚举不到。把"自己建的"显式
    /// 列进来，范围才是完整的：本轨 + 后代 + 自己建的。
    pub(crate) fn ui_folder_tracks(
        self: &Arc<Self>,
        authorized: &impl Fn() -> bool,
        adopted: &[String],
    ) -> Result<UiScope, String> {
        // 宿主调用必须在宿主线程上执行；不在就投递过去并原地等它完成（见 `host::marshal`）。
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.ui_folder_tracks(authorized, adopted))?;
        }
        let own = self.ui_track(authorized)?;
        let project = self.project(authorized)?;
        let own_guid = own.guid.clone();
        let tree = match self.folder_tree(authorized) {
            Ok(tree) => tree,
            Err(error) => {
                // 退回单轨：与本次改动之前的行为完全一致，不让可选增强拖垮整份清单。
                crate::log_line(&format!(
                    "[reaper-folder] track group unavailable ({error}); showing the FX track only"
                ));
                // 【退回单轨 = 这一轮不完整】"看不到 folder 结构"与"folder 里只有这一条轨"
                // 是两件事：把前者发布出去会让后代轨道上的 item 集体消失一次（装配随之
                // 少一批 clip），而用户什么都没做。整轮作废、下一轮再试。
                return Ok(UiScope::incomplete(format!(
                    "folder structure unavailable ({error})"
                )));
            }
        };
        let mut tracks = vec![own];
        // 【第一处不完整的原因】只要有一条轨道 / 一个 item 这一轮没读到，整轮就不能
        // 用来替换已发布的清单（I11）。原因只留第一条：诊断要的是"从哪开始坏的"。
        let mut incomplete: Option<String> = None;
        for node in tree.descendant_nodes(&own_guid) {
            // 父级取自重建出的树，而不是一律挂到 FX 轨上 —— 否则嵌套 folder 会被压平。
            let parent_guid = tree.parent_of(&node.guid).flatten();
            match self.ui_track_at(
                project,
                node.track as *mut c_void,
                parent_guid,
                None,
                authorized,
            ) {
                Ok(track) => tracks.push(track),
                // 单条后代读不到不该让整组消失；如实记账并继续。
                Err(error) => {
                    crate::log_line(&format!(
                        "[reaper-folder] descendant {} unavailable: {error}",
                        node.guid
                    ));
                    incomplete = Some(format!("descendant {} unavailable: {error}", node.guid));
                }
            }
        }
        // 自己建出来的轨道：不在 folder 后代里，必须单独补上。
        //
        // 【为什么查不到就跳过】用户可能已经把它删了。跳过是一行沉默的事实，
        // 而"因为一条陈旧 GUID 让整份清单失败"才是不可接受的。
        for guid in adopted {
            if tracks.iter().any(|track| &track.guid == guid) {
                continue;
            }
            let Some(node) = tree.node(guid) else {
                continue;
            };
            let parent_guid = tree.parent_of(guid).flatten();
            match self.ui_track_at(
                project,
                node.track as *mut c_void,
                parent_guid,
                None,
                authorized,
            ) {
                Ok(track) => tracks.push(track),
                Err(error) => {
                    crate::log_line(&format!(
                        "[reaper-folder] adopted track {guid} unavailable: {error}"
                    ));
                    incomplete = incomplete
                        .or_else(|| Some(format!("adopted track {guid} unavailable: {error}")));
                }
            }
        }
        Ok(UiScope::from_tracks(tracks, incomplete))
    }

    /// 本实例能看到的最下方宿主轨道的 `IP_TRACKNUMBER`；用作"新轨道插在它之后"的锚点。
    ///
    /// 【为什么取最大值而不是列表末元素】`ui_folder_tracks` 的顺序由 folder 树重建
    /// 决定，与工程里的实际上下顺序不必然一致。用户说的"最下方"是**工程顺序**上的
    /// 最下方，所以按 `IP_TRACKNUMBER` 取最大 —— 它就是这个顺序。
    ///
    /// 读不出来时返回 `None`，调用方退回工程末尾：锚点只是让插入位置更贴合直觉，
    /// 读不到不该让"添加轨道"失败。
    pub(crate) fn folder_anchor_order(
        self: &Arc<Self>,
        authorized: &impl Fn() -> bool,
        adopted: &[String],
    ) -> Option<i32> {
        if !self.on_host_thread() {
            return self
                .on_host(|| self.folder_anchor_order(authorized, adopted))
                .unwrap_or(None);
        }
        self.ui_folder_tracks(authorized, adopted)
            .ok()?
            .tracks
            .iter()
            .map(|track| track.order)
            .max()
    }

    /// 枚举一条轨道及其 item；project / track 由调用方取得（本函数不做线程与归属推断）。
    pub(crate) fn ui_track_at(
        self: &Arc<Self>,
        project: *mut c_void,
        track: *mut c_void,
        parent_guid: Option<String>,
        only_item: Option<usize>,
        authorized: &impl Fn() -> bool,
    ) -> Result<UiTrack, String> {
        // 宿主调用必须在宿主线程上执行；不在就投递过去并原地等它完成（见 `host::marshal`）。
        if std::thread::current().id() != self.thread {
            return self.on_host(|| {
                self.ui_track_at(project, track, parent_guid, only_item, authorized)
            })?;
        }
        let pointer = self._interface.0 as *mut c_void;
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        macro_rules! api {
            ($name:expr,$ty:ty) => {{
                let p = checked(authorized, || unsafe {
                    (table.api)(pointer, $name.as_ptr())
                })?;
                if p.is_null() {
                    return Err("REAPER UI inventory API unavailable".into());
                }
                unsafe { std::mem::transmute::<*mut c_void, $ty>(p) }
            }};
        }
        let item_count = api!(
            c"CountTrackMediaItems",
            unsafe extern "C" fn(*mut c_void) -> i32
        );
        let get_item = api!(
            c"GetTrackMediaItem",
            unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void
        );
        let active_take = api!(
            c"GetActiveTake",
            unsafe extern "C" fn(*mut c_void) -> *mut c_void
        );
        let take_name = api!(
            c"GetTakeName",
            unsafe extern "C" fn(*mut c_void) -> *const c_char
        );
        let track_value = api!(c"GetMediaTrackInfo_Value", Value);
        let track_string = api!(c"GetSetMediaTrackInfo_String", Guid);
        let geometry = self.geometry.as_ref().ok_or("host geometry unavailable")?;
        let valid = |p: *mut c_void, kind: &CStr| -> Result<(), String> {
            if p.is_null()
                || !checked(authorized, || unsafe {
                    (geometry.validate)(project, p, kind.as_ptr())
                })?
            {
                return Err("invalid UI inventory object".into());
            }
            Ok(())
        };
        valid(project, c"ReaProject*")?;
        valid(track, c"MediaTrack*")?;
        let change = checked(authorized, || unsafe { (geometry.change)(project) })?;
        let read = |field: &CStr| -> Result<String, String> {
            let mut bytes = vec![0_u8; 8192];
            valid(track, c"MediaTrack*")?;
            if !checked(authorized, || unsafe {
                track_string(track, field.as_ptr(), bytes.as_mut_ptr().cast(), false)
            })? {
                return Err("track identity/name unavailable".into());
            }
            let end = bytes
                .iter()
                .position(|b| *b == 0)
                .ok_or("host track text budget exceeded")?;
            String::from_utf8(bytes[..end].to_vec()).map_err(|_| "invalid host track UTF-8".into())
        };
        let guid = read(c"GUID")?;
        if guid.len() != 38 {
            return Err("invalid host track GUID".into());
        }
        let name = read(c"P_NAME")?;
        let number = checked(authorized, || unsafe {
            track_value(track, c"IP_TRACKNUMBER".as_ptr())
        })?;
        if !number.is_finite() || number.fract() != 0. || !(0.0..=10000.0).contains(&number) {
            return Err("invalid host track number".into());
        }
        let order = number as i32;
        let count = checked(authorized, || unsafe { item_count(track) })?;
        if !(0..=10000).contains(&count) {
            return Err("UI item inventory budget exceeded".into());
        }
        let mut items = Vec::new();
        // 【这一轮被跳过的 item 数】见 `UiTrack::omitted_items`：它让调用方能区分
        // "授权抖动导致少了一条"与"用户真的删了一条"。
        let mut omitted_items = 0_usize;
        for index in 0..count {
            valid(track, c"MediaTrack*")?;
            let item = checked(authorized, || unsafe { get_item(track, index) })?;
            valid(item, c"MediaItem*")?;
            // 【take FX 的作用域】只枚举本实例绑定的那个 item —— 这条过滤是本实例
            // "只渲染一条 take"在清单层的唯一体现。其余 item 连元数据都不读。
            if only_item.is_some_and(|only| only != item as usize) {
                continue;
            }
            // active take 是本实例唯一可能持有 ARA PCM 的那个；其余 take 只取元数据。
            let active = checked(authorized, || unsafe { active_take(item) })?;
            if active.is_null() {
                continue;
            }
            valid(active, c"MediaItem_Take*")?;
            let read_name = |take: *mut c_void| -> Result<String, String> {
                let p = checked(authorized, || unsafe { take_name(take) })?;
                if p.is_null() {
                    return Ok(String::new());
                }
                let value = unsafe { CStr::from_ptr(p) };
                if value.to_bytes().len() > 8192 {
                    return Err("take name budget exceeded".into());
                }
                Ok(value.to_str().map_err(|_| "invalid take UTF-8")?.to_owned())
            };
            /*
             * 【为什么不返回 Result】旧实现每个字段都 `?`：一个 MIDI take 的某个字段
             * 读不出来（空 take 的 D_LENGTH、宿主版本差异导致的 D_PLAYRATE=0…），
             * 整个 `read_take` 失败 ⇒ 整个 item 失败 ⇒ `ui_track_at` 失败 ⇒
             * `refresh_ui_inventory` 把整个 owner 都 `continue` 掉。用户看到的是
             * "一个 MIDI item 让同轨的音频 item 一起消失了"。
             *
             * 现在：几何读不出来 = 这条 take 不存在（跳过它，记一条日志，item 仍在）；
             * 名字读不出来 = 降级为空串 + degraded 原因（仍可编辑）。MIDI take 的几何
             * 另有宽松路径（`geometry_for_midi_take`），因此它不再是最常见的失败点。
             */
            let read_take = |take: *mut c_void, is_active: bool| -> Option<UiTake> {
                let geometry = match self.geometry_for_take(take, authorized) {
                    Ok(geometry) => geometry,
                    // 【为什么必须限流】这一行是「授权在枚举中途被撤销」的唯一指纹，
                    // 而撤销是**常态**：REAPER 按 region 建实例，一个实例的分配抖动会
                    // 让另一个实例正在进行的枚举整轮读不出任何 take。现场实测 136 秒
                    // 里这条会跟着每一次枚举重放一遍。限流之后「发生过」仍然可数，
                    // 而日志不再被它淹没。
                    Err(reason) => {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Warn,
                            "reaper.inventory.take-unreadable",
                            format_args!("[host] take skipped from UI inventory: {reason}"),
                        );
                        return None;
                    }
                };
                let midi_is_midi = self.midi.as_ref().is_some_and(|api| {
                    checked(authorized, || unsafe { (api.take_is_midi)(take) }).unwrap_or(false)
                });
                /*
                 * 【MIDI 读取失败也是"降级"，不是"不是 MIDI"】
                 *
                 * 旧实现把它压成 `None`，上游 `workspace` 据此保留上一轮内容 ——
                 * 用户删光音符后画布永远停在删除前，而且**界面上没有任何提示**。
                 * 现在：内容仍然保留上一轮（宁可不显示，也不拿空内容当真相去写回），
                 * 但原因进 `degraded`，清单比较看得到、界面能显示。
                 */
                let (midi, midi_degraded) = match self.read_midi_take(take, &geometry, authorized) {
                    Ok(snapshot) => (snapshot, None),
                    Err(reason) => {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Debug,
                            "reaper.inventory.take-midi-degraded",
                            format_args!("[host] take MIDI degraded in UI inventory: {reason}"),
                        );
                        (None, Some(format!("midi: {reason}")))
                    }
                };
                // 兜底读取（只有音符）也必须自报家门：控制器面在这一轮是只读的。
                if let Some(snapshot) = midi
                    .as_ref()
                    .filter(|snapshot| snapshot.read_path.write_is_lossy())
                {
                    log::debug!(
                        "[host] take MIDI read path={} (notes only): controller lanes are read-only",
                        snapshot.read_path.as_str()
                    );
                }
                let (name, name_degraded) = match read_name(take) {
                    Ok(name) => (name, None),
                    Err(reason) => {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Debug,
                            "reaper.inventory.take-name-degraded",
                            format_args!("[host] take name degraded in UI inventory: {reason}"),
                        );
                        (String::new(), Some(reason))
                    }
                };
                // 两个降级原因都要保留：一个是"名字读不出"，一个是"MIDI 读不出"，
                // 后者的处置（内容保持上一轮 + 显示提示）完全不同，不能被前者盖掉。
                let degraded = match (name_degraded, midi_degraded) {
                    (None, None) => None,
                    (Some(name), None) => Some(name),
                    (None, Some(midi)) => Some(midi),
                    (Some(name), Some(midi)) => Some(format!("{name}; {midi}")),
                };
                Some(UiTake {
                    name,
                    // 方向已经在 `geometry_for_take` 里连同 SECTION 边界一起读过一次；
                    // 这里复用，避免对同一个 take 重复调用宿主。
                    reversed: geometry.reversed,
                    geometry,
                    active: is_active,
                    midi,
                    midi_is_midi,
                    degraded,
                })
            };
            // 【为什么先枚举再补 active】宿主清单与 active 指针之间没有原子性保证
            // （用户在枚举期间切 take 会让 `GetActiveTake` 落空）。active 必须一定
            // 在集合里，否则 clip 的 `active_take_id` 会指向一个不存在的 take。
            let mut takes = match self.take_enum() {
                Some(api) => {
                    let total = checked(authorized, || unsafe { (api.count)(item) })?;
                    if !(0..=MAX_TAKES).contains(&total) {
                        return Err("take inventory budget exceeded".into());
                    }
                    let mut takes = Vec::with_capacity(total as usize);
                    for slot in 0..total {
                        valid(item, c"MediaItem*")?;
                        let take = checked(authorized, || unsafe { (api.at)(item, slot) })?;
                        if take.is_null() {
                            continue;
                        }
                        valid(take, c"MediaItem_Take*")?;
                        if let Some(entry) = read_take(take, take == active) {
                            takes.push((entry, take as usize));
                        }
                    }
                    takes
                }
                None => Vec::new(),
            };
            if !takes.iter().any(|(take, _)| take.active) {
                if let Some(entry) = read_take(active, true) {
                    takes.insert(0, (entry, active as usize));
                }
            }
            // 【本实例绑定的那条 take】take FX 下 `parent(2)` 就是它；轨道 FX 下没有
            // 绑定 take（写回沿用 active take，与改动前一致）。
            let bound = self.bound_take_for(item);
            let bound_index = match bound {
                Some(bound) => {
                    // 宿主没有枚举接口时绑定的 take 可能不在集合里 —— 直接读它，
                    // 而不是退回 active（退回就是把写回指到别人的 take 上）。
                    let position = takes.iter().position(|(_, pointer)| *pointer == bound);
                    match position {
                        Some(position) => position,
                        None => {
                            let Some(entry) = read_take(bound as *mut c_void, false) else {
                                continue;
                            };
                            takes.insert(0, (entry, bound));
                            0
                        }
                    }
                }
                None => takes.iter().position(|(take, _)| take.active).unwrap_or(0),
            };
            // 【为什么必须在这里再判一次空】read_take 的契约是「读不出就返回 None」，
            // 而它唯一的上游判据是**本实例的授权令牌**。REAPER 的 ARA 文档上同时挂着
            // 几十个实例（每个 playback region 一个），任何一个实例的 assignment 抖动
            // 都会让别处的授权在**一次枚举的中途**失效 —— 于是上面那个循环可以一条
            // take 都收不到。旧实现直接写下标访问：bound_index 在 bound 为 None 时取自
            // position(..).unwrap_or(0)，空表 + 0 就是一次
            // index out of bounds: the len is 0 but the index is 0 panic。
            //
            // 【为什么是「跳过这一条 item」而不是「整轮失败」】一条 take 读不出只说明
            // **这一条**这一轮看不到内容；让整份清单失败会把同一轨道上其余全部 item
            // 一起变成占位（用户看到「什么都没了」）。I4：枚举是全函数，任何一步读失败
            // 都只产出「这一条降级/跳过」，绝不产出 panic。
            if takes.is_empty() {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "reaper.inventory.no-take",
                    format_args!(
                        "[host] item #{index} produced no readable take this round; it is \
                         omitted from the UI inventory (host authorization changed mid-enumeration)"
                    ),
                );
                omitted_items += 1;
                continue;
            }
            // 空表已在上面被挡掉：这句是对「结构不变量」的可执行陈述，而不是一条
            // 可能被优化掉的注释。
            debug_assert!(!takes.is_empty(), "empty take table must be skipped above");
            let Some((take_entry, take_pointer)) = takes.get(bound_index) else {
                // bound_index 只可能来自本表（position 命中）或插入后的下标 0，
                // 越界即「本轮数据自相矛盾」。跳过而不是 panic —— 同上，I4。
                omitted_items += 1;
                continue;
            };
            let g = take_entry.geometry.clone();
            let name = take_entry.name.clone();
            let bound_take = (bound.is_some()).then(|| g.take_id.clone());
            let target = super::write::inventory_target(
                self.clone(),
                project as usize,
                track as usize,
                item as usize,
                *take_pointer,
                g.clone(),
                authorized,
            )?;
            items.push(UiItem {
                geometry: g,
                name,
                target,
                takes: takes.into_iter().map(|(take, _)| take).collect(),
                bound_take,
            });
        }
        if change != checked(authorized, || unsafe { (geometry.change)(project) })? {
            return Err("host changed during UI inventory".into());
        }
        // 【数量对不上 ⇒ 这一轮不完整】宿主此刻说这条轨有 `count` 条 item，而清单里
        // 只有 `items + omitted` 条 —— 差的那几条**没有留下任何痕迹**（授权抖动让
        // `get_item` 返回空、或者宿主在枚举途中换了集合）。把它们当成"用户删掉了"
        // 是这里最贵的误判：装配会少几条 clip ⇒ `clip_ids` 变 ⇒ 53 个实例全部重渲，
        // 而现场"粘贴 52 个 item 之后清单只剩 97 条"正是这么发生的。
        //
        // 【take FX 例外】那个作用域**有意**只枚举自己那条 take 的 item（见上面的
        // `only_item` 过滤），数量天然对不上。
        let readable = items.len() + omitted_items;
        // `count` 是宿主给的 i32（上面的预算检查已保证它在 0..=10000）。
        let expected = count.max(0) as usize;
        if only_item.is_none() && readable != expected {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "reaper.inventory.count-mismatch",
                format_args!(
                    "[host] track {guid} reported {count} item(s) but only {readable} were \
                     readable; this round is published as incomplete instead of as a deletion"
                ),
            );
            omitted_items += expected.saturating_sub(readable);
        }
        let target = self.track_target(project as usize, track as usize, authorized)?;
        let has_instrument = self.track_has_instrument(track, authorized);
        let name = if name.is_empty() {
            format!("Track {order}")
        } else {
            name
        };
        Ok(UiTrack {
            id: format!("host-track-{guid}"),
            guid,
            name,
            order,
            items,
            parent_guid,
            has_instrument,
            change,
            target,
            omitted_items,
        })
    }
}

#[cfg(test)]
mod tests;
