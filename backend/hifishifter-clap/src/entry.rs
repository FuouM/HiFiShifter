//! CLAP 模块入口：descriptor、工厂、实例生命周期与扩展分发。
//!
//! 【ARA 的两级入口】entry 级工厂表在 `crate::ara::entry_extension`，实例级扩展在
//! `crate::ara::get_extension`；两者背后是 VST3 那份共享 binder。descriptor 因此声明
//! `ara:supported`：按 ARACLAP.h 定稿协议发现的宿主据此才会在 entry 上要工厂、
//! 在实例上要扩展并 bind。
//!
//! 【为什么不声明 `ara:required`】本插件在没有 ARA 的宿主里仍是可用的普通效果器
//! （捕获形态）。`required` 会让那些宿主直接拒绝加载它 —— 那是把“支持 ARA”说成
//! “只会 ARA”。
//!
//! 【REAPER 的发现路径**不**被支持】REAPER 6.71+ 不查 entry 级 ARA 工厂、也不检查
//! `ara:supported`，而是在 `plugin->init` 后直接向实例查询 2022 私有草案 ID
//! `com.celemony.ara.plugin_extension.draft/1`。该草案的宿主实现在需要真正渲染时会
//! 崩在自己的代码里（`reaper.exe+0x5a677`，详见 `crate::ara` 的模块文档），所以
//! `crate::ara::get_extension` **不应答**它：REAPER 里的 CLAP 插件以 Capture 形态
//! 稳定运行，需要 ARA 时用 VST3 形态。`ara:supported` 只服务于按 ARACLAP.h 定稿
//! 协议发现的宿主。

use crate::abi::cstr;
use crate::abi::*;
use crate::{audio, state};
use hifishifter_plugin_core::sync::MutexExt;
/// 标准插件工厂 ID。
const CLAP_PLUGIN_FACTORY_ID: &str = "clap.plugin-factory";
use hifishifter_plugin_core::resource_root::{self, ResourceLayout};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// 产品版本（每个格式 cdylib 各自注入，但来自同一个 tauri.conf.json）。
pub const VERSION: &str = env!("HFS_PRODUCT_VERSION");
/// 阶段 2 定稿的 ARA 工厂 ID（带格式后缀，避免与 VST3 同进程配对歧义）。
pub const ARA_FACTORY_ID: &str = "com.hifishifter.ara.clap";
/// 阶段 2 定稿的 ARA 文档归档 ID。
pub const ARA_ARCHIVE_ID: &str = "com.hifishifter.ara.archive.clap";

static MODULE_PATH: OnceLock<String> = OnceLock::new();

static FEATURES: StaticPtrArray = StaticPtrArray([
    cstr(FEATURE_AUDIO_EFFECT),
    cstr(FEATURE_PITCH_CORRECTION),
    cstr(FEATURE_STEREO),
    // 【为什么这一条要保留】ARACLAP.h 规定按定稿协议发现的宿主先看 descriptor 的
    // `ara:supported`，再查 entry 级工厂与实例级扩展。REAPER 6.71+ 走的是更早的
    // 私有草案路径，它既不读这个 feature、也不查 entry 级工厂 —— 那条路径上的宿主
    // 缺陷让插件无法安全应答（见 `crate::ara`），因此这里声明的是"定稿协议下支持
    // ARA"，不是"REAPER 的 CLAP ARA 可用"。
    cstr(FEATURE_ARA_SUPPORTED),
    std::ptr::null(),
]);
static DESCRIPTOR: clap_plugin_descriptor_t = clap_plugin_descriptor_t {
    clap_version: CLAP_VERSION,
    id: cstr(PLUGIN_ID),
    name: cstr(PLUGIN_NAME),
    vendor: cstr(VENDOR),
    url: cstr(URL),
    manual_url: cstr(URL),
    support_url: cstr(URL),
    version: { cstr(PRODUCT_VERSION_CSTR) },
    description: cstr(DESCRIPTION),
    features: FEATURES.0.as_ptr(),
};

static FACTORY: clap_plugin_factory_t = clap_plugin_factory_t {
    get_plugin_count: Some(factory_count),
    get_plugin_descriptor: Some(factory_descriptor),
    create_plugin: Some(create_plugin),
};
static RENDER_EXT: crate::render_ext::RenderExt = crate::render_ext::RenderExt::new();
static PORTS_EXT: crate::ports::PortsExt = crate::ports::PortsExt::new();
static TIMER_EXT: crate::timer::TimerExt = crate::timer::TimerExt::new();

/// 已销毁实例的 `clap_plugin_t` **头部**（墓碑）。
///
/// 【为什么不能随实例一起释放】`clap_host.request_callback` 是**异步**的：宿主排进主线程
/// 队列的那一次 `on_main_thread` 可能在 `plugin.destroy` 之后才被投递（CLAP 没有"撤销
/// 请求"的接口）。回调带的是 `clap_plugin_t*` —— 头部若已释放，读 `plugin_data` 就是一次
/// use-after-free，而崩溃点在宿主里、看起来与我们无关。
///
/// 现在销毁时把 `plugin_data` 置空、把头部移到这里：迟到的回调读到空实例直接返回。
/// 代价是每个被销毁的实例多留一个头部（`size_of::<clap_plugin_t>()`，约 100 字节），
/// 直到模块卸载（`entry.deinit`）时统一释放 —— 那时宿主已按契约销毁全部实例。
///
/// 【为什么存地址而不是 `Box`】`Vec<Box<T>>` 会触发 `clippy::vec_box`（"已经在堆上"），
/// 而 `Vec<*mut T>` 不是 `Send`（进不了 `static`）。地址是这两者之间唯一既准确又
/// 能过 lint 的表示：所有权仍在 `Box` 里，只在 `entry.deinit` 按地址重建一次。
static RETIRED: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// CLAP 唯一必须导出的动态库入口符号。
#[no_mangle]
pub static clap_entry: clap_plugin_entry_t = clap_plugin_entry_t {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(entry_get_factory),
};

unsafe extern "C" fn entry_init(plugin_path: *const c_char) -> bool {
    // 【为什么第一件事就是登记标签】格式标签是共享层判断「我是谁」的唯一依据：日志
    // 行前缀、日志文件名（plugin-clap-<host>.log）与会话头全部由它派生。晚一步登记，
    // 最早那几行就会挂到默认的 VST3 文件名下 —— 那正是此前两种格式日志混在一起的成因。
    hifishifter_plugin::set_log_tag("clap");
    hifishifter_plugin_core::guard_ffi(false, || {
        // 【为什么资源根与进程状态排在日志初始化之前】`initialize_process_state` 会跑
        // 用户目录的一次性布局迁移，而迁移的判据是"新旧根同时存在就绝不合并"；
        // 日志初始化会先创建 `<本地根>\logs`，先装日志就等于把旧目录的日志永远留在原地。
        // VST3 的入口顺序（`ensure_layout_v2_once` → `diagnostics::init`）正是这个顺序，
        // CLAP 此前是反的 —— 两个格式在同一个宿主动作上得到不同的用户目录结果。
        if !plugin_path.is_null() {
            if let Ok(path) = unsafe { CStr::from_ptr(plugin_path) }.to_str() {
                let _ = MODULE_PATH.set(path.to_owned());
                resource_root::set_module_path(path).ok();
            }
        }
        resource_root::set_layout(ResourceLayout::for_clap()).ok();
        hifishifter_plugin::initialize_process_state();
        // 【为什么在共享层装日志器】文件日志只有一份实现（格式、会话头、轮转、级别、
        // panic hook）。CLAP 外壳只补一条可选的宿主转发 sink（见 log_host::install）。
        hifishifter_plugin::diagnostics::init();
        // 【为什么与 VST3 打同一行】"宿主只是扫描了我"与"宿主真的在用我"的唯一区分
        // 依据就是这一行；CLAP 会话此前一条模块级记录都没有，报障时无法确认版本与
        // 目标平台。行内容由共享层生成，两种格式逐字相同（格式前缀由 `set_log_tag` 定）。
        hifishifter_plugin::log_module_loaded();

        // 【为什么不再自己注册空钩子】`set_layout_migration_hook` 是进程级 OnceLock：
        // 空钩子会挡住 VST3 真正的那一份，而 CLAP-only 用户则永远不迁移。
        // 现在两个外壳登记同一个函数指针（见 `hifishifter_plugin::initialize_process_state`，
        // 它已在上面资源根就位之后调用）。
        // 模型登记与 VST3 的模块入口同一步：早调幂等，晚调会让"没开过窗口就导出"的
        // 会话先撞上 models unavailable。
        hifishifter_plugin::initialize_resources();

        // 【为什么也在这里建 ARA 运行时】VST3 的模块入口（`GetPluginFactory`）会建它；
        // 迟建只会把失败推后到第一次 `get_factory`，而那时宿主已经在等一张表。
        let _ = hifishifter_plugin::runtime::runtime();
        true
    })
}

unsafe extern "C" fn entry_deinit() {
    hifishifter_plugin_core::guard_ffi((), || {
        // 【为什么调共享的卸载序列】窗口类与 WebView2 回调都指向本模块的代码页；宿主
        // 随后的 `FreeLibrary` 若真的卸载它，下一条窗口消息就是野跳转。共享序列还负责
        // 等慢车道任务清空 —— 它们同样持有本模块的代码页。VST3 的 `ExitDll` 调的是
        // 同一个函数。
        if !hifishifter_plugin::shutdown_module() {
            log::warn!("[clap] module deinit with live editor windows; the module stays resident");
        }
        crate::log_host::clear();
        // 释放墓碑：CLAP 契约要求宿主在 deinit 之前销毁全部实例，因此这里之后不会
        // 再有 `on_main_thread` 投递到它们（见 `RETIRED` 的说明）。
        let retired = std::mem::take(&mut *RETIRED.lock_or_recover());
        for address in retired {
            // SAFETY: 每个地址都由 `plugin_destroy` 的 `Box::into_raw` 写入，且只出队一次。
            drop(unsafe { Box::from_raw(address as *mut clap_plugin_t) });
        }
        log::info!("[clap] module shutdown");
        // 把宽限期内仍攒在缓冲里的早期日志行落盘：缓冲只在「下一条记录到达」时落地，
        // 宿主不再打日志就退出的会话会把它整段丢掉。
        hifishifter_plugin::diagnostics::flush_pending();
        hifishifter_plugin::diagnostics::write_session_footer("shutdown");
    })
}

unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        if factory_id.is_null() {
            return std::ptr::null();
        }
        let Ok(id) = unsafe { CStr::from_ptr(factory_id) }.to_str() else {
            return std::ptr::null();
        };
        if id == CLAP_PLUGIN_FACTORY_ID {
            return (&raw const FACTORY).cast::<c_void>();
        }
        // ARA 工厂表（entry 级）：与 VST3 共用同一个 ARAFactory，只是关联名不同。
        crate::ara::entry_extension(id)
    })
}

unsafe extern "C" fn factory_count(_factory: *const clap_plugin_factory_t) -> u32 {
    hifishifter_plugin_core::guard_ffi(0, || 1)
}
unsafe extern "C" fn factory_descriptor(
    _f: *const clap_plugin_factory_t,
    index: u32,
) -> *const clap_plugin_descriptor_t {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        if index == 0 {
            &raw const DESCRIPTOR
        } else {
            std::ptr::null()
        }
    })
}

/// 一个 CLAP 实例的全部可变状态。
pub struct Instance {
    /// 本实例的音频时间状态（采样率 / render 模式 / transport 观察值）。
    /// 绝不放到进程级 static：同一宿主进程里多实例会互相覆盖。
    pub audio: audio::AudioState,
    pub host: *const clap_host_t,
    pub plugin: *const clap_plugin_t,
    /// 本实例的扩展所有权：文档绑定、renderer 分配、捕获存储与编辑器会话都挂在这里。
    ///
    /// 【为什么每个实例都有，而不只是 ARA 实例】它是**共享语义**的唯一载体：捕获
    /// 观察、输出仲裁、编辑会话、参数与时间线都在 `ExtensionOwner` 上。此前 CLAP 只有
    /// ARA 实例才建它，于是 Capture 形态只能另起一套（`CaptureHost` + `RenderEngine`）
    /// —— 同一个命令在两种形态下有两种行为。
    pub owner: std::sync::Arc<hifishifter_plugin::render::extension::ExtensionOwner>,
    /// 实例级 ARA 绑定器；运行时不可用时为 None（实例退回 Capture 形态）。
    pub ara: Option<std::sync::Arc<hifishifter_plugin::ara::binder::AraBinder>>,
    /// `plugin->init` 是否已成功。CLAP 规定每个实例只调一次。
    pub initialized: AtomicBool,
    /// `plugin->activate` 是否已成功；`process` 必须在此之后。
    pub active: AtomicBool,
    /// `start_processing` / `stop_processing` 之间。
    pub processing: AtomicBool,
    /// `process` 是否正在执行（防同一实例并发进入音频回调）。
    pub in_process: AtomicBool,
    /// 本实例在进程内的租约。
    ///
    /// 【为什么必须持有它】`live_owners()` 只看这张表：没有租约的实例对宿主侧心跳、
    /// 编辑器链路与诊断读数都不存在。VST3 由组件的 `route` 字段持有同一份东西。
    pub route: hifishifter_plugin::editor::RouteLease,
    /// `clap.timer-support` 注册到的定时器 id；`u32::MAX` = 没挂上。
    ///
    /// 【为什么每个实例一个】宿主按实例回调 `on_timer`；共用 id 会让一个实例的节拍
    /// 去驱动另一个实例的心跳，而它们可能在不同线程/不同文档上。
    pub timer_id: std::sync::atomic::AtomicU32,
}

unsafe extern "C" fn create_plugin(
    _factory: *const clap_plugin_factory_t,
    host: *const clap_host_t,
    plugin_id: *const c_char,
) -> *const clap_plugin_t {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        if plugin_id.is_null() || host.is_null() {
            return std::ptr::null();
        }
        let requested = unsafe { CStr::from_ptr(plugin_id) }
            .to_string_lossy()
            .into_owned();
        // 【为什么宿主身份要在第一行日志之前解析】日志文件名里的宿主段由它决定；
        // 晚一步解析，最早那几行会写进 `plugin-clap-unknown.log`，随后日志系统
        // 换名重建 —— 一次会话留下两个文件、两个会话头。VST3 在组件构造里就解析，
        // 这里与它对齐（判据本身是共享的 `resolve_host_identity`）。
        hifishifter_plugin::resolve_host_identity();

        // 【为什么每个实例建一次就记一行】"宿主为一份 ARA 文档建了几个实例"是判断
        // 宿主 ARA 实现是否完整的**唯一**外部读数：ARACLAP.h 规定一个 clap_plugin
        // 实例只承担一组角色，多角色必须多实例。宿主只建一个却要求多个角色时，
        // 现场就只剩"没有 clip"或"宿主崩溃"两种结局，而这一行是唯一能区分的证据。
        log::info!("[clap] create_plugin id={requested}");
        if requested.as_bytes() != b"com.hifishifter.clap" {
            log::warn!("[clap] create_plugin rejected unknown id={requested}");
            return std::ptr::null();
        }
        if !unsafe { clap_version_is_compatible((*host).clap_version) } {
            log::warn!("[clap] create_plugin rejected incompatible clap version from host");
            return std::ptr::null();
        }
        // 宿主在 `clap_host_t` 里自报名字与版本（CLAP 契约要求这两个字段非空）。
        // 这是 CLAP 侧唯一诚实的宿主身份来源：VST3 用 IHostApplication，两者最终都进
        // `ExtensionOwner::host_app_name`，读者与分支判据完全一致（且绝不按名字分支）。
        let host_name = unsafe { clap_host_string((*host).name) };
        let host_version = unsafe { clap_host_string((*host).version) };

        let owner = std::sync::Arc::new({
            let owner = hifishifter_plugin::render::extension::ExtensionOwner::default();
            owner.note_host_self_report(host_name.as_deref(), host_version.as_deref());
            owner
        });
        // 与 VST3 的组件构造同一步：把音频线程首块会读的一次性开关预热掉。
        owner.warm_audio_caches();
        let route = hifishifter_plugin::editor::RouteLease::new(&owner);
        let instance = Box::new(Instance {
            audio: audio::AudioState::default(),
            host,
            plugin: std::ptr::null(),
            owner,
            ara: None,
            initialized: AtomicBool::new(false),
            active: AtomicBool::new(false),
            processing: AtomicBool::new(false),
            in_process: AtomicBool::new(false),
            route,
            timer_id: std::sync::atomic::AtomicU32::new(u32::MAX),
        });
        let plugin = Box::new(clap_plugin_t {
            desc: &raw const DESCRIPTOR,
            plugin_data: Box::into_raw(instance).cast(),
            init: Some(plugin_init),
            destroy: Some(plugin_destroy),
            activate: Some(plugin_activate),
            deactivate: Some(plugin_deactivate),
            start_processing: Some(start_processing),
            stop_processing: Some(stop_processing),
            reset: Some(reset_processing),
            process: Some(plugin_process),
            get_extension: Some(plugin_get_extension),
            on_main_thread: Some(on_main_thread),
        });
        let ptr: *const clap_plugin_t = Box::into_raw(plugin);
        unsafe { crate::instance_mut(ptr) }.plugin = ptr;
        ptr
    })
}

/// 读一个宿主提供的 CLAP 字符串；空指针或非 UTF-8 一律 `None`。
///
/// 【为什么不 `unwrap`】这些字段由宿主进程写入。一个坏指针不该让插件在扫描阶段崩掉
/// —— 身份只是诊断事实，缺了它插件照常工作。
/// # Safety
/// `text` 必须是宿主在本次调用期间仍然有效的 NUL 结尾字符串，或空指针。
unsafe fn clap_host_string(text: *const c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    let bytes = unsafe { CStr::from_ptr(text) }.to_str().ok()?.trim();
    (!bytes.is_empty()).then(|| bytes.to_owned())
}

fn clap_version_is_compatible(v: clap_version_t) -> bool {
    v.major >= 1
}

/// 从 `clap_plugin_t` 取实例；空指针或已销毁返回 None。
/// # Safety
/// `plugin` 必须指向本模块创建的、尚未 destroy 的 `clap_plugin_t`。
pub unsafe fn instance(plugin: *const clap_plugin_t) -> Option<&'static Instance> {
    if plugin.is_null() {
        return None;
    }
    let data = unsafe { (*plugin).plugin_data };
    if data.is_null() {
        return None;
    }
    Some(unsafe { &*data.cast::<Instance>() })
}
/// 可变版本；只在本模块生命周期回调里使用。
/// # Safety
/// 仅允许在本 crate 的生命周期回调里调用；不得同时持有另一个可变引用。
pub unsafe fn instance_mut(plugin: *const clap_plugin_t) -> &'static mut Instance {
    unsafe { &mut *(*plugin).plugin_data.cast::<Instance>() }
}

unsafe extern "C" fn plugin_init(plugin: *const clap_plugin_t) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return false;
        };
        // CLAP: init() is called exactly once per instance, on the main thread.
        // A second call is a host bug; returning false is safer than re-running
        // side effects (logger registration, ARA attach) twice.
        if instance.initialized.swap(true, Ordering::AcqRel) {
            log::warn!("[clap] duplicate plugin.init rejected");
            return false;
        }
        if instance.host.is_null() {
            return false;
        }
        crate::log_host::install(instance.host);
        // 【为什么只走这一条】宿主身份（以及日志文件名里的宿主段）由共享层
        // `resolve_host_identity` 的进程证据链唯一决定，与 VST3 完全同一判据。
        // CLAP 的 `clap_host_t.name` 已经在 `create_plugin` 里交给
        // `ExtensionOwner::note_host_self_report` 作为诊断事实；如果在这里再直调
        // `note_host_application`，就会与证据链形成两个改名源 —— 一个报 "probe"、
        // 一个报 "unknown"，日志文件被反复重建、会话头叠成一串。
        hifishifter_plugin::resolve_host_identity();
        // SAFETY: 本函数就是宿主调用的 plugin.init，plugin 是本实例的记录。
        unsafe { crate::ara::attach(plugin) };
        // 【为什么节拍挂在 init 而不是 activate】它是"编辑器命令要回到宿主主线程"的
        // 唯一驱动（`host::marshal` 的泵），而编辑器可以在**未激活**的实例上打开
        // （宿主停播时打开 FX 窗口是常态）。VST3 的 REAPER 定时器同样挂在宿主适配器
        // 建立时，而不是 `setActive` 时。
        //
        // 【没有 timer-support 时】改走 `request_callback` 自挂：先要一次，之后每次
        // `on_main_thread` 结束再要下一次。没有这一条，那种宿主上 `on_main_thread`
        // 永远不会被调用（宿主只在被请求后回调）。
        if !unsafe { crate::timer::acquire(plugin) } {
            unsafe { crate::timer::request_main_thread(instance.host) };
        }
        log::info!("[clap] instance initialized");
        true
    })
}
unsafe extern "C" fn plugin_destroy(plugin: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        if plugin.is_null() {
            return;
        }
        let data = unsafe { (*plugin).plugin_data };
        if data.is_null() {
            // 【为什么必须早退】头部现在是墓碑（见 `RETIRED`）。重复 destroy 时再
            // `Box::from_raw` 一次会把同一块内存入两次队 —— 释放时就是 double free。
            log::warn!("[clap] duplicate destroy ignored");
            return;
        }
        if let Some(instance) = unsafe { crate::instance(plugin) } {
            // destroy() requires !active. Refuse to free a live audio instance.
            if instance.active.load(Ordering::Acquire) {
                log::error!("[clap] destroy called while active; leaking instead of crashing");
                return;
            }
            // 宿主没按契约先调 `gui.destroy` 时，窗口与链路必须随实例一起消失：
            // 窗口类留在已卸载的模块里，下一条窗口消息就是野跳转。
            unsafe { crate::gui::forget(plugin) };
            unsafe { crate::timer::release(plugin) };

            // 组件终止：停掉会话 actor 与准备 worker（它们持有指向 owner 的强引用，
            // 不先关闭邮箱线程就不会退出）。与 VST3 的 terminate 同一个方法。
            instance.owner.component_terminated();
        }
        unsafe { drop(Box::from_raw(data.cast::<Instance>())) };
        // 【为什么只释放实例、保留头部】见 `RETIRED`：迟到的 `on_main_thread` 必须能
        // 安全地读到"这个实例已经没了"，而不是踩到已释放的内存。
        let mut header = unsafe { Box::from_raw(plugin.cast_mut()) };
        header.plugin_data = std::ptr::null_mut();
        RETIRED
            .lock_or_recover()
            .push(Box::into_raw(header) as usize);
    })
}
unsafe extern "C" fn plugin_activate(
    plugin: *const clap_plugin_t,
    sample_rate: f64,
    min: u32,
    max: u32,
) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return false;
        };
        if !instance.initialized.load(Ordering::Acquire) {
            log::error!("[clap] activate before init rejected");
            return false;
        }
        if instance.active.swap(true, Ordering::AcqRel) {
            log::error!("[clap] duplicate activate rejected");
            return false;
        }
        if !sample_rate.is_finite() || sample_rate <= 0.0 || min == 0 || max < min {
            instance.active.store(false, Ordering::Release);
            return false;
        }
        // 【为什么接受域与 VST3 完全相同】它是共享常量（SUPPORTED_SAMPLE_RATE）：
        // 同一个工程在两种格式下必须得到同一个结论。此前 CLAP 只查"有限且大于 0"，
        // 于是 4 kHz / 400 kHz 在 CLAP 里被接受、在 VST3 里被拒绝。
        if !hifishifter_plugin::render::extension::SUPPORTED_SAMPLE_RATE.contains(&sample_rate) {
            log::warn!(
                "[clap] activate refused: sampleRate={sample_rate} is outside {}..={}",
                hifishifter_plugin::render::extension::SUPPORTED_SAMPLE_RATE.start(),
                hifishifter_plugin::render::extension::SUPPORTED_SAMPLE_RATE.end()
            );
            instance.active.store(false, Ordering::Release);
            return false;
        }
        instance.audio.set_sample_rate(sample_rate);
        // 【为什么单块上限也要记】它是诊断包里的 maxSamplesPerBlock（"宿主声明的
        // 块上限"），VST3 在 setupProcessing 里记同一个读数。不记的话 CLAP 会话里
        // 它恒为 0，排查"块长异常"时读不到宿主到底声明了什么。
        instance
            .owner
            .note_max_samples_per_block(i32::try_from(max).unwrap_or(i32::MAX));
        // 采样率、捕获渲染基础设施与离线意图：与 VST3 的 setupProcessing 同一条共享
        // 序列（见 `ExtensionOwner::setup_processing`）。CLAP 没有单独的 setup 回调，
        // 所以这三件事都由 activate 承担。
        if let Err(error) = instance
            .owner
            .setup_processing(sample_rate, instance.audio.is_offline())
        {
            log::warn!("[clap] offline preparation at activate failed: {error}");
        }
        // 激活序列（恢复挂起预览 / 清上一遍几何 / 主动重同步）：与 VST3 的
        // setActive(true) 是同一个方法。ARA 的绑定窗口也在这里关闭。
        instance.owner.component_activated();
        // 宿主侧节拍已在 `plugin.init` 挂上（见那里的说明）；激活不需要再动它。
        log::info!("[clap] activated at {sample_rate} Hz, block {min}..={max}");
        true
    })
}
unsafe extern "C" fn plugin_deactivate(plugin: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return;
        };
        if instance.processing.load(Ordering::Acquire) {
            log::error!("[clap] deactivate while processing rejected");
            return;
        }
        if !instance.active.swap(false, Ordering::AcqRel) {
            log::warn!("[clap] deactivate on an inactive instance");
            return;
        }
        instance.audio.set_render_mode(CLAP_RENDER_REALTIME);
        // 节拍与实例同生共死（`plugin.destroy` 才注销）：宿主可能只是暂时失活，
        // 而编辑器窗口仍然开着。
        instance.owner.component_deactivated();
    })
}
unsafe extern "C" fn start_processing(plugin: *const clap_plugin_t) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return false;
        };
        if !instance.active.load(Ordering::Acquire)
            || instance.processing.swap(true, Ordering::AcqRel)
        {
            log::error!("[clap] start_processing in an invalid state rejected");
            return false;
        }
        instance
            .owner
            .processing_started(instance.audio.is_offline());
        true
    })
}
unsafe extern "C" fn stop_processing(plugin: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        if let Some(instance) = unsafe { crate::instance(plugin) } {
            instance.processing.store(false, Ordering::Release);
            // 处理停止序列（收尾 pass、冻结宿主时钟、清流几何）：与 VST3 的
            // setProcessing(false) 是同一个方法。
            instance.owner.processing_stopped();
        }
    })
}
unsafe extern "C" fn reset_processing(plugin: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        // `clap/plugin.h` 的 reset 是"丢掉会跨 process 调用残留的状态"，宿主在定位、
        // 循环回卷与离线分段之间调它。本插件跨块残留的只有会话边界（流几何 / 每流播放位 /
        // rung latch / 捕获时钟）—— 与 `processing_stopped` 走同一个原子量序列。
        if let Some(instance) = unsafe { crate::instance(plugin) } {
            instance.owner.processing_reset();
        }
    })
}

#[cfg(test)]
mod panic_injection {
    use std::cell::Cell;

    // 仅测试构建存在：让 `plugin_process_body` 在 audio-thread 路径上主动 panic，
    // 用来验证外层的 `catch_unwind` → `audio_stats::note_panic` 分层。
    // 【为什么是 thread_local】cargo test 的用例在不同线程并行跑；进程级
    // AtomicBool 会把 panic 注入到同进程里所有其它 process 用例上。
    std::thread_local! {
        static FORCE_PANIC: Cell<bool> = const { Cell::new(false) };
    }

    pub fn arm() {
        FORCE_PANIC.with(|flag| flag.set(true));
    }

    pub fn disarm() {
        FORCE_PANIC.with(|flag| flag.set(false));
    }

    pub fn maybe_panic() {
        if FORCE_PANIC.with(Cell::get) {
            panic!("clap audio callback panic injection (test only)");
        }
    }
}

/// 宿主音频回调：**只**做 panic 遏制、慢块计量与结果码映射。
///
/// 【为什么守卫必须在这一层】本回调由**宿主音频线程**调用，panic 越过 `extern`
/// 边界是 UB 且会带走整个 DAW 会话；`check-ffi-guards.py` 按入口强制这一点。
/// 与 VST3 的 `audio_process` 同一分层：外层 `catch_unwind` 拦下后只写共享原子量
/// （`audio_stats::note_panic`），**不打日志**——音频线程不能写文件、不能抢日志锁
/// （`realtime_callbacks_do_not_enter_the_file_logger`）。内层 body 不再包
/// `guard_ffi`：它内部自己 catch，外面这一层就永远看不到 panic，计数会恒为 0。
/// `in_process` 重入标志的 RAII 守卫。
///
/// 【为什么必须 RAII】内层 body 的 panic 会越过这里向外层 `catch_unwind`
/// 传播（这是设计：`audio_stats::note_panic` 的计数依赖它）。旧实现只在
/// 正常路径 `store(false)` —— 一次 panic 就让标志永远停在 true，之后每一块
/// 都被当成"并发调用"拒绝，实例静音到销毁重建，且没有任何诊断能区分
/// "panic 过一次"和"真的在并发"。Drop 在 unwind 时也会执行，把这条路径
/// 堵死。
struct InProcessGuard<'a> {
    flag: &'a std::sync::atomic::AtomicBool,
}

impl Drop for InProcessGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn plugin_process(
    plugin: *const clap_plugin_t,
    process: *const clap_process_t,
) -> i32 {
    let started = std::time::Instant::now();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        plugin_process_body(plugin, process)
    }));
    hifishifter_plugin::audio_stats::note_block_elapsed(started.elapsed());
    match outcome {
        Ok(code) => code,
        Err(_) => {
            // 计数 + 错误码，不留日志：与 VST3 的 `audio_process` 逐字对齐。
            hifishifter_plugin::audio_stats::note_panic();
            // CLAP 的语义：返回错误 ⇒ 宿主必须丢弃本块输出。
            CLAP_PROCESS_ERROR
        }
    }
}

unsafe fn plugin_process_body(plugin: *const clap_plugin_t, process: *const clap_process_t) -> i32 {
    if process.is_null() {
        return CLAP_PROCESS_ERROR;
    }
    let Some(instance) = (unsafe { crate::instance(plugin) }) else {
        return CLAP_PROCESS_ERROR;
    };
    // [audio-thread & active_state & processing_state]: refuse any other
    // combination instead of silently reading a half-initialised state.
    if !instance.active.load(Ordering::Acquire) || !instance.processing.load(Ordering::Acquire) {
        // 逐块可触发的路径：只写原子计数，绝不能在音频线程取文件日志锁。
        hifishifter_plugin::audio_stats::note_invalid_state_rejection();
        return CLAP_PROCESS_ERROR;
    }
    if instance.in_process.swap(true, Ordering::AcqRel) {
        hifishifter_plugin::audio_stats::note_concurrent_process_rejection();
        return CLAP_PROCESS_ERROR;
    }
    // 守卫从 swap 之后接管：正常返回与 panic 都会清标志。
    let _in_process_guard = InProcessGuard {
        flag: &instance.in_process,
    };
    // 测试注入点必须在 swap(true) 之后：panic 才会穿过守卫的 Drop 向外传播，
    // 回归测试才能真正覆盖"panic 后标志被清"这条路径。
    #[cfg(test)]
    panic_injection::maybe_panic();
    let result = (|| {
        let Some(process) = (unsafe { process.as_ref() }) else {
            return CLAP_PROCESS_ERROR;
        };
        // 【为什么整条通路只有一处】捕获观察、相位判定、门控与快照输出都在
        // `ExtensionOwner::process_audio` 里（VST3 调的是同一个方法）。外壳只翻译
        // 缓冲与 transport，再把结局映射成 CLAP 的返回码 —— 于是两种格式不可能在
        // “这一块该出什么声”上分叉，两种**形态**（ARA / Capture）也不会。
        use hifishifter_plugin::render::extension::RenderOutcome;
        let _ = instance;
        match unsafe { crate::process::process_audio(plugin, process) } {
            // 宿主给的数据不可用 / 形状不受支持：如实上报。
            RenderOutcome::Invalid | RenderOutcome::Unsupported => CLAP_PROCESS_ERROR,
            // 写满整块 / 清零 / 直通：本块已按语义处理完。
            RenderOutcome::Done => CLAP_PROCESS_CONTINUE,
            // 【为什么 NotReady 也算失败】它只出现在离线流上（快照还没就绪）。
            // VST3 对同一结局回 `kResultFalse`，让宿主知道这一帧不可用；CLAP 的
            // 错误码语义正是"输出必须丢弃"。回成功会让宿主把静音**当成产物**
            // 烘焙进去 —— 那是数据正确性失败，不是可诊断的降级。
            RenderOutcome::NotReady => CLAP_PROCESS_ERROR,
        }
    })();
    result
}

unsafe extern "C" fn plugin_get_extension(
    plugin: *const clap_plugin_t,
    id: *const c_char,
) -> *const c_void {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        if id.is_null() {
            return std::ptr::null();
        }
        let Ok(id) = unsafe { CStr::from_ptr(id) }.to_str() else {
            return std::ptr::null();
        };
        match id {
            "clap.state" => return (&raw const state::STATE_EXT).cast(),
            "clap.render" => return (&raw const RENDER_EXT).cast(),
            "clap.audio-ports" => return (&raw const PORTS_EXT).cast(),
            "clap.timer-support" => return (&raw const TIMER_EXT).cast(),
            "clap.latency" => return (&raw const crate::latency_tail::LATENCY_EXT).cast(),
            "clap.tail" => return (&raw const crate::latency_tail::TAIL_EXT).cast(),
            "clap.gui" => return (&raw const crate::gui::GUI_EXT).cast(),
            _ => {}
        }
        crate::ara::get_extension(plugin, id)
    })
}

unsafe extern "C" fn on_main_thread(plugin: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        // 宿主按 `clap_host.request_callback` 把控制权交回主线程：这正是"投递泵 +
        // 宿主侧周期工作"要的那条线程。内容与 VST3 的宿主节拍**同一份实现**。
        hifishifter_plugin::editor::host_main_thread_tick();
        // 【为什么这里要再请求一次】没有 `clap.timer-support` 的宿主不会自己再来；
        // 每次回调结束时补一次请求，就把"宿主主线程上的周期工作"接了起来。有 timer
        // 时不再请求（那条路更稳定，也不需要每次重新排队）。
        if let Some(instance) = unsafe { crate::instance(plugin) } {
            if instance.timer_id.load(Ordering::Acquire) == u32::MAX {
                unsafe { crate::timer::request_main_thread(instance.host) };
            }
        }
    })
}

#[cfg(test)]
mod tests;
