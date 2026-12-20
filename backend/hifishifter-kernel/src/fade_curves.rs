//! REAPER 风格的 Clip 淡入淡出曲线数学核心。
//!
//! 与前端 `frontend/src/components/layout/timeline/reaperFade.ts` 保持公式级
//! 一致（双侧各有性质测试与同一组黄金值锚点），修改任一侧必须同步另一侧。
//!
//! ## 模型（依据 REAPER 实测反推）
//! 七个预设是**同一条连续弯曲轴上的命名锚点**：上升视角 g_in(t)=t^e，
//! e<1 凸（快起向）、e=1 直线、e>1 凹（快收向）；S 族为对称比值曲线
//! g(t)=t^a/(t^a+(1-t)^a)（a≥1）。曲率 dir∈[-1,1] 经方向镜像 σ
//! （淡入 +1 / 淡出 −1）归一到 u=σ·dir 驱动轴：
//! log2(e) = log2(p0) + k·(u − u0)。（详见 TS 侧模块文档。）
//!
//! ## 端点着陆（de-click landing）
//! 幂族曲线在端点斜率可能趋近无穷（e<1 时淡出末端 g(ε)=ε^e 下降极快），
//! 逐帧点采样会在 clip 末尾留下不可忽略的增益阶跃 → Click。为此对所有
//! 曲线施加 raised-cosine 着陆窗：淡出在末尾 `FADE_LANDING_FRAC` 区间
//! 内把增益平滑拉到 0、淡入在开头对称地从 0 平滑拉起（C¹ 衔接、端点
//! 零斜率）。内部采样点（黄金锚点 t≤0.75 / ≥0.25）不受影响。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// 指数安全范围（与 TS E_MIN/E_MAX 同步）。
const E_MIN: f64 = 0.01;
const E_MAX: f64 = 64.0;

/// 幂族预设世界轴参数：(p0, u0, k)。与 TS POWER_ANCHORS 同步。
fn power_anchor(base: i64) -> Option<(f64, f64, f64)> {
    match base {
        // linear：全量程视图
        0 => Some((1.0, 0.0, 2.4)),
        // fast_start：线性点 z≈0.33（用户实测目测）
        1 => Some((0.45, 0.0, 3.490_918_464_985)),
        // fast_end
        2 => Some((3.2, 1.0, 1.678_071_905_112_637_8)),
        // steep fast_start
        3 => Some((0.10, -1.0, std::f64::consts::LOG2_10)),
        // steep fast_end
        4 => Some((8.0, 1.0, 3.0)),
        _ => None,
    }
}

/// S 族预设参数 (a0, ks)。与 TS S_ANCHORS 同步（steep 明显更陡）。
fn s_anchor(base: i64) -> Option<(f64, f64)> {
    match base {
        5 => Some((2.2, 0.9)),
        6 => Some((7.0, 1.3)),
        _ => None,
    }
}

enum ShapeSpec {
    Power { p0: f64, u0: f64, k: f64 },
    SmoothS { a0: f64, ks: f64 },
    EqualPower,
    LinearPower,
}

fn resolve_shape(shape: f64) -> ShapeSpec {
    if !shape.is_finite() {
        return ShapeSpec::LinearPower;
    }
    let base = shape.trunc() as i64;
    let has_fraction = (shape - shape.trunc()).abs() > f64::EPSILON;
    if has_fraction {
        return match base {
            1 => ShapeSpec::EqualPower,
            5 | 6 => ShapeSpec::SmoothS { a0: 7.0, ks: 1.3 },
            _ => ShapeSpec::LinearPower,
        };
    }
    if let Some((p0, u0, k)) = power_anchor(base) {
        return ShapeSpec::Power { p0, u0, k };
    }
    if let Some((a0, ks)) = s_anchor(base) {
        return ShapeSpec::SmoothS { a0, ks };
    }
    ShapeSpec::LinearPower
}

/// 形状号是否被曲线族**真正**支持（整数 `0..=6`，或官方小数变体 `1.x` / `5.x` / `6.x`）。
///
/// `resolve_shape` 对**其它**输入静默退化为 `LinearPower` —— 那是"看起来能存、读回来
/// 却变样"的陷阱（例如 `0.5` 会渲染成线性）。持久化形状前用它拦一道，与
/// `resolve_shape` 的接受域逐字对齐。
pub fn is_supported_fade_shape(shape: f64) -> bool {
    if !shape.is_finite() {
        return false;
    }
    let base = shape.trunc();
    if (shape - base).abs() <= f64::EPSILON {
        return (0.0..=6.0).contains(&base);
    }
    matches!(base as i64, 1 | 5 | 6)
}

/// 上升视角核心：x ∈ (0,1)、世界轴坐标 u → 增益。
fn core_ascending(spec: &ShapeSpec, u: f64, x: f64) -> f64 {
    match spec {
        ShapeSpec::EqualPower => {
            let s = (x * std::f64::consts::FRAC_PI_2).sin();
            s * s
        }
        ShapeSpec::SmoothS { a0, ks } => {
            let a = (*a0 * (ks * u).exp2()).max(1.0);
            let xa = x.powf(a);
            xa / (xa + (1.0 - x).powf(a))
        }
        ShapeSpec::Power { p0, u0, k } => {
            let mut e = (p0.log2() + k * (u - *u0)).exp2();
            e = e.clamp(E_MIN, E_MAX);
            x.powf(e)
        }
        ShapeSpec::LinearPower => {
            let e = (2.4 * u).exp2().clamp(E_MIN, E_MAX);
            x.powf(e)
        }
    }
}

/// 计算淡化增益（方向感知入口；与 TS fadeGainSigned 同语义）。
///
/// - `mode_out=false` 淡入（上升）；`true` 淡出（下降；内部做时间镜像与 σ 归一）。
/// - 端点精确：淡入 g(0)=0/g(1)=1；淡出反向。
/// - 端点着陆：淡出在末尾 `FADE_LANDING_FRAC` 区间、淡入在开头同长度区间
///   乘 raised-cosine 着陆窗，保证端部零斜率、逐帧增益步长有界（防 Click）。
pub fn fade_gain_signed(shape: f64, dir: f64, mode_out: bool, t: f64) -> f64 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dir = if dir.is_finite() {
        dir.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    if mode_out {
        if t <= 0.0 {
            return 1.0;
        }
        if t >= 1.0 {
            return 0.0;
        }
    } else if t <= 0.0 {
        return 0.0;
    } else if t >= 1.0 {
        return 1.0;
    }
    let sigma: f64 = if mode_out { -1.0 } else { 1.0 };
    let u = sigma * dir;
    let x = if mode_out { 1.0 - t } else { t };
    let spec = resolve_shape(shape);
    let gain = core_ascending(&spec, u, x) * landing_window(t, mode_out);
    if gain.is_finite() {
        gain
    } else {
        x
    }
}

/// 兼容旧调用形态的淡入求值（当前消费端均走 signed/LUT 路径，保留 API）。
pub fn fade_gain(shape: f64, dir: f64, t: f64) -> f64 {
    fade_gain_signed(shape, dir, false, t)
}

// ── 宿主连续两轴（curvature, S）→ 曲线 ────────────────────────────────────────
//
// 与前端 `reaperFade.fadeGainAxes` **公式级一致**（两侧各有一组黄金值测试钉住同一
// 组采样点）。改任一侧必须同步另一侧。
//
// 【为什么单独一套】REAPER ≥7.81 的淡变由 `D_FADE*DIR_NEW`（curvature）与
// `D_FADE*DIR2_NEW`（S）**两个正交轴**共同决定（见 `fade_axes`）。宿主轴上没有形状号
// 可用，必须直接从两根轴求值。
//
// 【模型】两轴各自驱动一个变换并**复合**：`g(x) = S_a(x^e)`，其中
// `e = E(curvature)`（幂族指数）、`a = A(S)`（S 族陡度）。
// `S_a(y) = y^a / (y^a + (1-y)^a)` 在 `a = 1` 时恰为恒等 —— 两族在 `(0, 0)` 处自然
// 相接。复合保持单调、端点精确，且两轴**正交**（`curvature` 只进 `e`、`S` 只进 `a`）。
//
// 【锚点来源】五个曲率锚点就是各幂族预设的 `p0`，两个 S 锚点就是 `S_ANCHORS` 的
// `a0` —— 不是新造的数，因此表与曲线不会分家。

/// 单调三次插值的一段（Hermite 系数已预乘步长）。
#[derive(Clone, Copy)]
struct HermiteSegment {
    x0: f64,
    h: f64,
    y0: f64,
    y1: f64,
    m0h: f64,
    m1h: f64,
}

/// 把 `(坐标, 值)` 结点表编译成**保单调**的 C¹ 分段三次（Fritsch–Carlson）。
fn compile_monotone_cubic(knots: &[(f64, f64)]) -> Vec<HermiteSegment> {
    let n = knots.len();
    let mut h = Vec::with_capacity(n - 1);
    let mut delta = Vec::with_capacity(n - 1);
    for i in 0..n - 1 {
        let dx = knots[i + 1].0 - knots[i].0;
        h.push(dx);
        delta.push((knots[i + 1].1 - knots[i].1) / dx);
    }
    let mut m = vec![0.0_f64; n];
    for i in 1..n - 1 {
        if delta[i - 1] * delta[i] <= 0.0 {
            continue;
        }
        let w1 = 2.0 * h[i] + h[i - 1];
        let w2 = h[i] + 2.0 * h[i - 1];
        m[i] = (w1 + w2) / (w1 / delta[i - 1] + w2 / delta[i]);
    }
    for (i, d) in [(0usize, delta[0]), (n - 1, delta[n - 2])] {
        if d == 0.0 || m[i] * d < 0.0 {
            m[i] = 0.0;
        } else if m[i].abs() > (3.0 * d).abs() {
            m[i] = 3.0 * d;
        }
    }
    (0..n - 1)
        .map(|i| HermiteSegment {
            x0: knots[i].0,
            h: h[i],
            y0: knots[i].1,
            y1: knots[i + 1].1,
            m0h: h[i] * m[i],
            m1h: h[i] * m[i + 1],
        })
        .collect()
}

/// 在编译好的分段上求值；结点处返回**结点原值**（保证预设逐点精确）。
fn sample_monotone_cubic(segments: &[HermiteSegment], x: f64) -> f64 {
    let first = segments[0];
    if x <= first.x0 {
        return first.y0;
    }
    let last = segments[segments.len() - 1];
    if x >= last.x0 + last.h {
        return last.y1;
    }
    let (mut lo, mut hi) = (0usize, segments.len() - 1);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if x < segments[mid].x0 + segments[mid].h {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let s = segments[lo];
    let u = (x - s.x0) / s.h;
    let u2 = u * u;
    let u3 = u2 * u;
    (2.0 * u3 - 3.0 * u2 + 1.0) * s.y0
        + (u3 - 2.0 * u2 + u) * s.m0h
        + (-2.0 * u3 + 3.0 * u2) * s.y1
        + (u3 - u2) * s.m1h
}

/// 曲率 → 幂族指数锚点：就是各幂族预设的 `p0`（该预设默认方向上的指数）。
fn curvature_exponent_knots() -> Vec<(f64, f64)> {
    let p = |base: i64| power_anchor(base).map(|a| a.0).unwrap_or(1.0);
    vec![
        (-1.0, p(4)),
        (-0.5, p(2)),
        (0.0, p(0)),
        (0.5, p(1)),
        (1.0, p(3)),
    ]
}

/// S → S 族陡度锚点：两个 S 预设的 `a0`，负半轴按 `a(-S) = 1/a(S)` 取镜像。
///
/// `S_{1/a}` 恰是 `S_a` 的函数反演，所以负 S 是正 S 的"反向 S"。**负半轴没有实测
/// 数据**（实测表只有 `S ∈ {0, 0.5, 1}`），此镜像是一个待取证的有界外推。
fn s_steepness_knots() -> Vec<(f64, f64)> {
    let a = |base: i64| s_anchor(base).map(|a| a.0).unwrap_or(1.0);
    vec![
        (-1.0, 1.0 / a(6)),
        (-0.5, 1.0 / a(5)),
        (0.0, 1.0),
        (0.5, a(5)),
        (1.0, a(6)),
    ]
}

fn curvature_log2_segments() -> &'static [HermiteSegment] {
    static CELL: std::sync::OnceLock<Vec<HermiteSegment>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| {
        let knots = curvature_exponent_knots()
            .into_iter()
            .map(|(c, e)| (c, e.log2()))
            .collect::<Vec<_>>();
        compile_monotone_cubic(&knots)
    })
}

fn s_log2_segments() -> &'static [HermiteSegment] {
    static CELL: std::sync::OnceLock<Vec<HermiteSegment>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| {
        let knots = s_steepness_knots()
            .into_iter()
            .map(|(s, a)| (s, a.log2()))
            .collect::<Vec<_>>();
        compile_monotone_cubic(&knots)
    })
}

/// S 族对称比值曲线：`a = 1` 为恒等，`a > 1` 慢起慢收，`a < 1` 为其反向。
fn s_warp(y: f64, a: f64) -> f64 {
    if y <= 0.0 {
        return 0.0;
    }
    if y >= 1.0 {
        return 1.0;
    }
    let ya = y.powf(a);
    ya / (ya + (1.0 - y).powf(a))
}

/// 宿主连续两轴求值（与前端 `reaperFade.fadeGainAxes` 公式级一致）。
///
/// 单一连续函数：无分支跳变，两轴正交，七个实测预设坐标上逐点等于各自的预设曲线。
pub fn fade_gain_axes(curvature: f64, s: f64, mode_out: bool, t: f64) -> f64 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if mode_out {
        if t <= 0.0 {
            return 1.0;
        }
        if t >= 1.0 {
            return 0.0;
        }
    } else if t <= 0.0 {
        return 0.0;
    } else if t >= 1.0 {
        return 1.0;
    }
    let c = if curvature.is_finite() {
        curvature.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let sv = if s.is_finite() {
        s.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let x = if mode_out { 1.0 - t } else { t };
    let e = (2.0_f64)
        .powf(sample_monotone_cubic(curvature_log2_segments(), c))
        .clamp(E_MIN, E_MAX);
    let inner = if e == 1.0 { x } else { x.powf(e) };
    let a = (2.0_f64).powf(sample_monotone_cubic(s_log2_segments(), sv));
    let gain = (if a == 1.0 { inner } else { s_warp(inner, a) }) * landing_window(t, mode_out);
    if gain.is_finite() {
        gain
    } else {
        x
    }
}

/// 构建一条宿主两轴的完整淡化查表（含两端点，共 N+1 项）。
pub fn build_fade_lut_axes(curvature: f64, s: f64, mode_out: bool) -> Vec<f32> {
    (0..=FADE_LUT_SIZE)
        .map(|i| fade_gain_axes(curvature, s, mode_out, i as f64 / FADE_LUT_SIZE as f64) as f32)
        .collect()
}

/// LUT 尺寸：音频混音用。
pub const FADE_LUT_SIZE: usize = 1024;

/// 端点着陆窗长度（归一化进度比例）。
///
/// 淡出的末尾这段 / 淡入的开头这段被 raised-cosine 窗覆盖，把曲线平滑
/// 拉回/拉离 0。取 1/8：在最恶劣的“先慢后快”组合（e≈0.04）下，10ms 级
/// 淡化（N≈480）的逐帧增益步长仍 ≤ ~2.4%，人耳不可闻；再小的 τ 会把
/// 残余阶跃压回一个采样点内。曲线中部形态（黄金锚点区间）完全不受影响。
pub const FADE_LANDING_FRAC: f64 = 0.125;

/// raised-cosine 着陆窗：淡出在 (1-τ, 1]、淡入在 [0, τ) 内取值。
///
/// - 淡出：t=1-τ 处窗值为 1（且导数 0，与原始曲线 C¹ 衔接），t=1 处为 0；
/// - 淡入：t=τ 处窗值为 1（且导数 0），t=0 处为 0；
/// - 窗外恒为 1。
#[inline]
fn landing_window(t: f64, mode_out: bool) -> f64 {
    let tau = FADE_LANDING_FRAC;
    let u = if mode_out {
        let lo = 1.0 - tau;
        if t <= lo {
            return 1.0;
        }
        (t - lo) / tau
    } else {
        if t >= tau {
            return 1.0;
        }
        (tau - t) / tau
    };
    let x = u * std::f64::consts::FRAC_PI_2;
    let c = x.cos();
    c * c
}

/// 构建一条完整淡化查表（含两端点，共 N+1 项）。
///
/// `mode_out` 决定 σ 方向镜像；表内仍按"进度升序"采样 —— 淡出消费端以
/// 剩余比例作为索引进度即可得到正确的时间镜像轨迹（见 mix.rs/mixdown.rs）。
pub fn build_fade_lut(shape: f64, dir: f64, mode_out: bool) -> Vec<f32> {
    (0..=FADE_LUT_SIZE)
        .map(|i| fade_gain_signed(shape, dir, mode_out, i as f64 / FADE_LUT_SIZE as f64) as f32)
        .collect()
}

/// 进程内 LUT 缓存：按键为 (shape bits, dir bits, mode_out)。
/// 条目以 `Arc` 共享：命中路径只做引用计数，不克隆整表。
pub struct FadeLutCache {
    entries: Mutex<HashMap<(u64, u64, bool), Arc<Vec<f32>>>>,
}

impl FadeLutCache {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn lut(&self, shape: f64, dir: f64, mode_out: bool) -> Arc<Vec<f32>> {
        let key = (shape.to_bits(), dir.to_bits(), mode_out);
        if let Ok(map) = self.entries.lock() {
            if let Some(hit) = map.get(&key) {
                return hit.clone();
            }
        }
        let table = Arc::new(build_fade_lut(shape, dir, mode_out));
        if let Ok(mut map) = self.entries.lock() {
            if map.len() > 256 {
                map.clear();
            }
            map.insert(key, Arc::clone(&table));
        }
        table
    }
}

impl Default for FadeLutCache {
    fn default() -> Self {
        Self::new()
    }
}

/// 进程级共享 LUT 缓存（混音/导出共用）。
///
/// `mode_out=true` 生成"淡出侧 σ 镜像"后的表；消费端：
/// - 淡入：索引 = 进度 × N；
/// - 淡出：索引 = **剩余比例** × N（表的第 x 项对应"还剩 x 比例"时刻），
///   从而时间上从 g(x=1) 衰减到 g(x=0)，完成镜像而无需反转表。
pub fn global_fade_lut(shape: f64, dir: f64, mode_out: bool) -> Arc<Vec<f32>> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<FadeLutCache> = OnceLock::new();
    CACHE
        .get_or_init(FadeLutCache::new)
        .lut(shape, dir, mode_out)
}

/// 一个 clip 的淡化参数（逐帧不变）：淡入/淡出帧数与形状 LUT、淡出区间起点、
/// clip 总长。App 的预览路径（`audio_engine/mix.rs`）与导出路径（`mixdown.rs`）
/// **共用**这一份 —— 此前是两份逐行复制的应用循环，改一处漏一处的症状正是
/// "预览 ≠ 导出"，而且只能靠人耳发现。
///
/// 【为什么是结构体而不是 7 个位置参数】这些参数的类型几乎全同（`u64` /
/// `Option<&[f32]>`），传反了照样编译，只在听感上暴露 —— 正是本类型要消灭的
/// 那一类 bug。收进具名字段后调用点自解释，也便于在循环外构造一次。
#[derive(Clone, Copy)]
pub struct ClipFade<'a> {
    pub fade_in_frames: u64,
    pub fade_in_lut: Option<&'a [f32]>,
    /// 淡出区间起点（局部帧）。内容耗尽收缩后由调用方给出。
    pub fade_zone_start: u64,
    pub fade_out_frames: u64,
    pub fade_out_lut: Option<&'a [f32]>,
    pub clip_total_frames: u64,
}

impl ClipFade<'_> {
    /// 局部帧 `local_in_clip` 处的淡化增益（淡入 × 淡出），乘在基础增益上；
    /// 返回 `0.0` = 该帧静音（淡出已走完）。
    ///
    /// 语义要点（两侧注释原本各自抄了一遍，现收口在这里）：
    /// - 淡入按**帧中心**采样（首帧用 `1/N` 而不是 0），第一帧不被硬归零；
    /// - 淡出表按【区间内已消耗进度】下降采样（t=0 处 1 → t=1 处 0），必须用
    ///   进度而非剩余比例做索引 —— 用反会把淡出整体变成淡入（历史 bug）；
    /// - 进度起点 `1/N`、终点 1（端点锁定：N 帧区间的最后一帧增益精确为 0，
    ///   避免曲线尾部的增益阶跃 Click）；区间起点由调用方给（内容耗尽时收缩）；
    /// - 进度 > 1（收缩后的淡出在这帧之前已走完）→ 该帧静音。
    #[inline]
    pub fn gain_at(&self, local_in_clip: u64) -> f32 {
        let mut g = 1.0_f32;
        if self.fade_in_frames > 0 && local_in_clip < self.fade_in_frames {
            g *= match self.fade_in_lut {
                Some(lut) => sample_fade_lut(
                    lut,
                    ((local_in_clip + 1) as f64 / self.fade_in_frames as f64)
                        * FADE_LUT_SIZE as f64,
                ),
                None => ((local_in_clip + 1) as f32 / self.fade_in_frames as f32).clamp(0.0, 1.0),
            };
        }
        if self.fade_out_frames > 0
            && local_in_clip >= self.fade_zone_start
            && local_in_clip < self.clip_total_frames
        {
            let progress = (local_in_clip - self.fade_zone_start + 1) as f64
                / self.fade_out_frames.max(1) as f64;
            if progress <= 1.0 {
                g *= match self.fade_out_lut {
                    Some(lut) => sample_fade_lut(lut, progress * FADE_LUT_SIZE as f64),
                    None => (progress as f32).clamp(0.0, 1.0),
                };
            } else {
                g = 0.0;
            }
        }
        g
    }
}

/// 从 LUT 取增益（index 为浮点帧位置，线性插值；越界返回边界值）。
pub fn sample_fade_lut(table: &[f32], index: f64) -> f32 {
    if table.is_empty() {
        return 1.0;
    }
    if index <= 0.0 {
        return table[0];
    }
    let last = table.len() - 1;
    if index >= last as f64 {
        return table[last];
    }
    let i = index.floor() as usize;
    let frac = (index - i as f64) as f32;
    table[i] * (1.0 - frac) + table[i + 1] * frac
}

#[cfg(test)]
mod tests;
