//! 额度悬浮窗：桌面上的常驻小卡片，玻璃质感，列出各应用在用 / 有缓存额度供应商的
//! 用量和重置时间。数据与托盘面板同源（`tray::collect_panel_model`），刷新走托盘的
//! 同一条防抖管线，并订阅后端状态变更事件实时同步；窗口只做展示，不提供切换等写操作。
//!
//! - 托盘开关持久化；窗口与卡片同尺寸，无外围画布。关闭只隐藏，轻量模式下隐藏后释放。
//! - 位置记在前端 localStorage（物理像素），按显示器工作区校验，打开时先摆好位置和尺寸
//!   再显示，避免闪跳；首次打开默认落在主屏右上角工作区。
//! - macOS 26 使用 NSGlassEffectView，旧 macOS 使用 Popover 材质（含全屏空间辅助属性）；
//!   Windows 11 22H2+ 剥离非客户区标题栏样式后使用原生 DWM Acrylic（DWMSBT_TRANSIENTWINDOW），
//!   旧版 Windows 回退圆角区域裁剪 + 高可读半透明底色。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::sync_utils::MutexExt;

/// 悬浮窗的窗口 label（能力文件 `capabilities/quota-widget.json` 按它授权）。
pub const WIDGET_LABEL: &str = "quota-widget";
/// 托盘菜单里「额度悬浮窗」开关的事件 id。
pub const WIDGET_TOGGLE_ID: &str = "widget:toggle";
/// 后端状态（切换供应商、刷新额度、切换语言等）变化后推送给悬浮窗的事件。
const CHANGED_EVENT: &str = "quota-widget-changed";
/// 悬浮窗可见性变化时推送给前端（隐藏时暂停轮询，重新显示时立即恢复并同步最新文案）。
const VISIBILITY_EVENT: &str = "quota-widget-visibility";
/// 拖动过程中贴近外边缘（吸附预览）或胶囊拖离边缘（脱离就绪）时推送给前端。
const DOCK_HINT_EVENT: &str = "quota-widget-dock-hint";
/// 悬浮窗形态在自由悬浮 / 贴边胶囊 / 贴边预览之间切换后同步给前端。
const MODE_CHANGED_EVENT: &str = "quota-widget-mode-changed";

const MIN_WIDTH: f64 = 220.0;
const MAX_WIDTH: f64 = 480.0;
const MIN_HEIGHT: f64 = 32.0;
const MAX_HEIGHT: f64 = 380.0;
const DEFAULT_WIDTH: f64 = 268.0;
const DEFAULT_HEIGHT: f64 = 84.0;
const DEFAULT_MARGIN: f64 = 16.0;

/// 贴边微胶囊尺寸（逻辑像素）：左右 `20×108` 竖排半椭圆胶囊与顶部 `108×20` 横向灵动岛胶囊互为 90° 镜像。
const PILL_SIDE_WIDTH: f64 = 20.0;
const PILL_SIDE_HEIGHT: f64 = 108.0;
const PILL_TOP_WIDTH: f64 = 108.0;
const PILL_TOP_HEIGHT: f64 = 20.0;
/// 悬浮窗自定义悬停 Tip 窗口的 label（无焦点、鼠标穿透，复用 `quota-widget.html#tip`）。
pub const WIDGET_TIP_LABEL: &str = "quota-widget-tip";
/// 向自定义 Tip 窗口推送最新内容的事件。
const TIP_DATA_EVENT: &str = "quota-widget-tip-data";
/// 后端兜底自动隐藏自定义 Tip 时通知主悬浮窗同步重置悬停与打开状态。
const TIP_HIDDEN_EVENT: &str = "quota-widget-tip-hidden";
const TIP_MIN_WIDTH: f64 = 96.0;
const TIP_MAX_WIDTH: f64 = 320.0;
const TIP_MIN_HEIGHT: f64 = 28.0;
const TIP_MAX_HEIGHT: f64 = 420.0;
/// Tip 外壳已自带 4px 透明阴影留白，这里补 2px 让视觉间距保持 6px。
const TIP_GAP_PX: f64 = 2.0;
const TIP_MARGIN_PX: f64 = 4.0;
const TIP_CURSOR_POLL: Duration = Duration::from_millis(120);
/// 贴边预览卡片离屏幕边缘的呼吸间距（逻辑像素）。
const PEEK_EDGE_GAP: f64 = 6.0;
/// 拖动触发吸附的边缘距离阈值（逻辑像素；远小于默认边距 16px，避免角落正常摆放误吸）。
const DOCK_TRIGGER_PX: f64 = 4.0;
/// 胶囊拖离屏幕边缘超过该距离后松手即还原为自由悬浮窗（逻辑像素）。
const UNDOCK_THRESHOLD_PX: f64 = 36.0;
/// 贴边预览态拖离边缘超过该距离后直接脱离贴边恢复自由悬浮（逻辑像素）。
const PEEK_DETACH_THRESHOLD_PX: f64 = 20.0;
/// 多屏接缝判定容差（物理像素）：两屏在此范围内紧贴视为内接缝，不触发吸附。
const MONITOR_SEAM_TOLERANCE: i32 = 16;
/// 展开贴边预览后的短暂失焦宽限，避免窗口改尺寸/切玻璃瞬间的焦点抖动把预览直接收掉。
const PEEK_BLUR_GRACE: Duration = Duration::from_millis(220);
/// 非 Windows 平台缺少 `WM_EXITSIZEMOVE` 时，拖动停顿超过该时长即判定松手。
#[cfg(not(target_os = "windows"))]
const DRAG_SETTLE_DELAY: Duration = Duration::from_millis(220);
/// 非 Windows 平台程序主动 `set_position` 后的短暂窗口内忽略回抛的 `Moved` 事件。
#[cfg(not(target_os = "windows"))]
const PROGRAMMATIC_MOVE_GUARD: Duration = Duration::from_millis(120);

/// 合并高频状态变更通知（批量刷新多个供应商额度时只触发一两次重取）。
const CHANGED_THROTTLE: Duration = Duration::from_millis(250);
/// 前端初始化失败或卡住时的兜底亮相超时，避免 `PENDING_REVEAL` 永久锁死窗口。
const REVEAL_FALLBACK: Duration = Duration::from_millis(1500);
/// Antigravity 额度刷新防抖间隔（与托盘其它应用 10 秒防抖保持一致）。
const AGY_REFRESH_DEBOUNCE: Duration = Duration::from_secs(10);

/// 吸附边缘：仅支持显示器外边缘的左 / 右 / 上，避开底部任务栏。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockEdge {
    Left,
    Right,
    Top,
}

/// 窗口展示形态：自由悬浮卡片 / 贴边微胶囊 / 贴边原地预览卡片。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WidgetMode {
    Floating,
    Docked,
    Peeking,
}

/// 贴边胶囊的方位与停靠物理坐标（既记住边缘方向，也自然定位多屏中的具体显示器）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetDock {
    pub edge: DockEdge,
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WidgetDockHint {
    preview_edge: Option<DockEdge>,
    undock_ready: bool,
}

impl WidgetDockHint {
    const fn none() -> Self {
        Self {
            preview_edge: None,
            undock_ready: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WidgetModeChanged {
    mode: WidgetMode,
    dock: Option<WidgetDock>,
    position: Option<WidgetPosition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SurfaceMode {
    Card,
    Capsule(DockEdge),
}

#[derive(Debug, Clone, Copy)]
struct WidgetRuntimeState {
    mode: WidgetMode,
    dock: Option<WidgetDock>,
    last_card_size: (f64, f64),
    peek_started_at: Option<Instant>,
}

impl WidgetRuntimeState {
    const fn initial() -> Self {
        Self {
            mode: WidgetMode::Floating,
            dock: None,
            last_card_size: (DEFAULT_WIDTH, DEFAULT_HEIGHT),
            peek_started_at: None,
        }
    }

    fn surface_mode(&self) -> SurfaceMode {
        match (self.mode, self.dock) {
            (WidgetMode::Docked, Some(dock)) => SurfaceMode::Capsule(dock.edge),
            _ => SurfaceMode::Card,
        }
    }
}

#[derive(Debug, Default)]
struct DragSession {
    active: bool,
    moved: bool,
    start_pos: Option<(i32, i32)>,
    monitors: Vec<MonitorWorkArea>,
    primary: Option<MonitorWorkArea>,
    last_hint: Option<WidgetDockHint>,
}

/// 窗口建好后还没显示：等前端回报位置和尺寸（`quota_widget_ready`）再亮相。
static PENDING_REVEAL: AtomicBool = AtomicBool::new(false);
/// 每次创建或隐藏递增，防止过期的兜底定时器在隐藏后错误拉起窗口。
static REVEAL_SEQ: AtomicU64 = AtomicU64::new(0);
/// 当前是否置顶（默认 true，可通过右键菜单或底部图钉按钮切换）。
static ALWAYS_ON_TOP: AtomicBool = AtomicBool::new(true);
/// 当前位置是否锁定（锁定状态下忽略所有贴边/脱离判定）。
static POSITION_LOCKED: AtomicBool = AtomicBool::new(false);
/// 非 Windows 平台拖动停顿判定递增序号。
#[cfg(not(target_os = "windows"))]
static DRAG_SETTLE_SEQ: AtomicU64 = AtomicU64::new(0);
/// 上次套给窗口的 `(逻辑宽, 逻辑高, 缩放百分比, 材质形态)`，跨 DPI 或切形态时重新套尺寸。
static APPLIED_FRAME: Mutex<Option<(f64, f64, u32, SurfaceMode)>> = Mutex::new(None);
/// 窗口当前的悬浮 / 贴边 / 预览运行时状态。
static RUNTIME_STATE: Mutex<WidgetRuntimeState> = Mutex::new(WidgetRuntimeState::initial());
/// 拖动期间的显示器快照与提示去重状态。
static DRAG_SESSION: Mutex<DragSession> = Mutex::new(DragSession {
    active: false,
    moved: false,
    start_pos: None,
    monitors: Vec::new(),
    primary: None,
    last_hint: None,
});
/// 非 Windows 平台程序主动定位窗口后的保护截止时间（避免把代码调用 `set_position` 误判为用户拖动）。
#[cfg(not(target_os = "windows"))]
static PROGRAMMATIC_MOVE_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);
/// Windows 子类回调访问 `AppHandle` 的全局引用。
#[cfg(target_os = "windows")]
static SUBCLASS_APP: Mutex<Option<AppHandle>> = Mutex::new(None);
/// 上次推送变更事件的时间与是否已排期补发。
static CHANGED_STATE: Mutex<(Option<Instant>, bool)> = Mutex::new((None, false));
/// 上次向 Antigravity 实查额度的时间（非强制请求在 10 秒内直接复用 `UsageCache`）。
static LAST_AGY_REFRESH: Mutex<Option<Instant>> = Mutex::new(None);
/// 独立悬停 Tip 窗口的运行时状态。
static TIP_STATE: Mutex<TipRuntimeState> = Mutex::new(TipRuntimeState::initial());
/// 串行化悬浮窗冷启动创建，避免设置页与托盘并发创建同一窗口 label。
static WIDGET_CREATE_LOCK: Mutex<()> = Mutex::new(());
/// 串行化自定义 Tip 窗口冷启动创建，避免 `async quota_widget_tip_show` 并发建窗撞 label。
static TIP_CREATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 当天总用量汇总（复用 `Database::get_usage_summary`，与主界面统计页、托盘用量 Tab 同源）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetTodayUsage {
    pub real_total_tokens: u64,
    pub total_requests: u64,
    pub total_cost: String,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_cache_creation_tokens: u64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TipAnchor {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TipPlacement {
    Auto,
    Below,
    Left,
    Right,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TipRenderPacket {
    pub seq: u64,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone)]
struct TipRuntimeState {
    seq: u64,
    last_client_seq: u64,
    visible: bool,
    packet: Option<TipRenderPacket>,
    anchor_phys: Option<(i32, i32, i32, i32)>,
    placement: TipPlacement,
    dock_edge: Option<DockEdge>,
    watcher_active: bool,
}

impl TipRuntimeState {
    const fn initial() -> Self {
        Self {
            seq: 0,
            last_client_seq: 0,
            visible: false,
            packet: None,
            anchor_phys: None,
            placement: TipPlacement::Auto,
            dock_edge: None,
            watcher_active: false,
        }
    }

    /// 登记一次前端 Tip 展示请求；若乱序晚于更新的显示/隐藏请求则直接丢弃。
    fn apply_show_request(
        &mut self,
        client_seq: Option<u64>,
        payload: serde_json::Value,
        anchor_phys: (i32, i32, i32, i32),
        placement: TipPlacement,
        dock_edge: Option<DockEdge>,
    ) -> Option<TipRenderPacket> {
        if let Some(cs) = client_seq {
            if cs <= self.last_client_seq {
                return None;
            }
            self.last_client_seq = cs;
        }
        self.seq = self.seq.wrapping_add(1);
        let packet = TipRenderPacket {
            seq: self.seq,
            payload,
        };
        self.visible = true;
        self.packet = Some(packet.clone());
        self.anchor_phys = Some(anchor_phys);
        self.placement = placement;
        self.dock_edge = dock_edge;
        Some(packet)
    }

    /// 登记一次隐藏请求；前端乱序旧隐藏请求不覆盖更新的显示请求，后端主动隐藏始终生效。
    fn apply_hide_request(&mut self, client_seq: Option<u64>) -> bool {
        if let Some(cs) = client_seq {
            if cs < self.last_client_seq {
                return false;
            }
            self.last_client_seq = cs;
        }
        self.seq = self.seq.wrapping_add(1);
        self.visible = false;
        self.packet = None;
        self.anchor_phys = None;
        true
    }
}

// ─── 窗口 ────────────────────────────────────────────────────────────────────

fn widget_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(WIDGET_LABEL)
}

fn tip_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(WIDGET_TIP_LABEL)
}

fn create_tip_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let window = WebviewWindowBuilder::new(
        app,
        WIDGET_TIP_LABEL,
        WebviewUrl::App("quota-widget.html#tip".into()),
    )
    .title("")
    .inner_size(228.0, 100.0)
    .resizable(false)
    .maximizable(false)
    .minimizable(false)
    .decorations(false)
    .transparent(!cfg!(target_os = "linux"))
    .background_color(tauri::window::Color(0, 0, 0, 0))
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .visible_on_all_workspaces(true)
    .visible(false)
    .focused(false)
    .focusable(false)
    .build()?;
    let _ = window.set_ignore_cursor_events(true);
    platform::init_tip(&window);

    let handle = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            hide_tip_window(handle.app_handle());
        }
    });
    Ok(window)
}

async fn ensure_tip_window_async(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(window) = tip_window(app) {
        return Some(window);
    }
    let _guard = TIP_CREATE_LOCK.lock().await;
    if let Some(window) = tip_window(app) {
        return Some(window);
    }
    let handle = app.clone();
    match tauri::async_runtime::spawn_blocking(move || create_tip_window(&handle)).await {
        Ok(Ok(window)) => Some(window),
        Ok(Err(e)) => {
            log::error!("[QuotaWidget] 创建自定义 Tip 窗口失败: {e}");
            None
        }
        Err(e) => {
            log::error!("[QuotaWidget] 自定义 Tip 窗口创建任务异常: {e}");
            None
        }
    }
}

fn hide_tip_window_with_seq(app: &AppHandle, client_seq: Option<u64>) {
    let should_hide = TIP_STATE.lock_recover().apply_hide_request(client_seq);
    if !should_hide {
        return;
    }
    if let Some(tip) = tip_window(app) {
        platform::hide_tip(&tip);
    }
}

pub(crate) fn hide_tip_window(app: &AppHandle) {
    hide_tip_window_with_seq(app, None);
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct WidgetVisibility {
    visible: bool,
    texts: crate::tray_panel::PanelTexts,
}

fn emit_visibility(window: &WebviewWindow, visible: bool) {
    let payload = WidgetVisibility {
        visible,
        texts: crate::tray_panel::PanelTexts::current(),
    };
    let _ = window.emit_to(WIDGET_LABEL, VISIBILITY_EVENT, payload);
}

fn emit_dock_hint(window: &WebviewWindow, hint: WidgetDockHint) {
    let _ = window.emit_to(WIDGET_LABEL, DOCK_HINT_EVENT, hint);
}

fn emit_mode_changed(window: &WebviewWindow, payload: WidgetModeChanged) {
    let _ = window.emit_to(WIDGET_LABEL, MODE_CHANGED_EVENT, payload);
}

fn mark_programmatic_move() {
    #[cfg(not(target_os = "windows"))]
    {
        *PROGRAMMATIC_MOVE_UNTIL.lock_recover() = Some(Instant::now() + PROGRAMMATIC_MOVE_GUARD);
    }
}

#[cfg(not(target_os = "windows"))]
fn is_in_programmatic_move() -> bool {
    PROGRAMMATIC_MOVE_UNTIL
        .lock_recover()
        .is_some_and(|until| Instant::now() < until)
}

fn pill_size(edge: DockEdge) -> (f64, f64) {
    match edge {
        DockEdge::Left | DockEdge::Right => (PILL_SIDE_WIDTH, PILL_SIDE_HEIGHT),
        DockEdge::Top => (PILL_TOP_WIDTH, PILL_TOP_HEIGHT),
    }
}

fn clamp_card_size(width: f64, height: f64) -> (f64, f64) {
    (
        width.clamp(MIN_WIDTH, MAX_WIDTH),
        height.clamp(MIN_HEIGHT, MAX_HEIGHT),
    )
}

/// 显示悬浮窗并立即在主线程清理平台残留的非客户区样式（Windows 上 `tao::set_visible(true)`
/// 会写回 `WS_CAPTION | WS_SYSMENU`，需在其后剥离以去掉右上角关闭按钮鬼影）。
fn show_window_clean(window: &WebviewWindow) {
    let _ = window.show();
    platform::after_show(window);
}

fn create_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let always_on_top = ALWAYS_ON_TOP.load(Ordering::Acquire);
    let window = WebviewWindowBuilder::new(
        app,
        WIDGET_LABEL,
        WebviewUrl::App("quota-widget.html".into()),
    )
    // 无任务栏常驻小组件不设标题，避免 Windows DWM/GDI 在任何过渡帧里绘出标题文字。
    .title("")
    .inner_size(DEFAULT_WIDTH, DEFAULT_HEIGHT)
    .resizable(false)
    .maximizable(false)
    .minimizable(false)
    .decorations(false)
    // Linux 使用不透明画布避开 WebKitGTK 透明表面缺块问题（#9216）。
    .transparent(!cfg!(target_os = "linux"))
    .background_color(tauri::window::Color(0, 0, 0, 0))
    // 与卡片同尺寸，不为阴影扩画布，避免系统材质出现第二层外框。
    .shadow(!cfg!(target_os = "windows"))
    .always_on_top(always_on_top)
    .skip_taskbar(true)
    .visible_on_all_workspaces(true)
    .visible(false)
    .focused(false)
    .build()?;
    let seq = REVEAL_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    PENDING_REVEAL.store(true, Ordering::Release);
    *APPLIED_FRAME.lock_recover() = None;
    *RUNTIME_STATE.lock_recover() = WidgetRuntimeState::initial();
    *DRAG_SESSION.lock_recover() = DragSession::default();
    #[cfg(target_os = "windows")]
    {
        *SUBCLASS_APP.lock_recover() = Some(app.clone());
    }
    platform::init(&window);

    let fallback_app = app.clone();
    let fallback_window = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(REVEAL_FALLBACK).await;
        if REVEAL_SEQ.load(Ordering::Acquire) == seq && PENDING_REVEAL.swap(false, Ordering::AcqRel)
        {
            log::debug!("[QuotaWidget] 前端未在超时内回报就绪，按默认尺寸亮相");
            let (monitors, primary) = collect_monitors(&fallback_app);
            let pos = default_position(primary, &monitors, DEFAULT_WIDTH, DEFAULT_HEIGHT);
            apply_frame(
                &fallback_window,
                pos,
                DEFAULT_WIDTH,
                DEFAULT_HEIGHT,
                SurfaceMode::Card,
            );
            show_window_clean(&fallback_window);
            emit_visibility(&fallback_window, true);
        }
    });

    let handle = window.clone();
    window.on_window_event(move |event| match event {
        // 常驻悬浮窗：失焦不收起（贴边预览态除外），只有关闭请求时才隐藏并同步状态。
        tauri::WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            set_enabled(handle.app_handle(), false);
        }
        // 跨 DPI 显示器拖动时清空缓存并按当前形态与逻辑尺寸重套平台裁剪 / 玻璃效果。
        tauri::WindowEvent::ScaleFactorChanged {
            scale_factor,
            new_inner_size,
            ..
        } => {
            let prev = APPLIED_FRAME.lock_recover().take();
            let state = *RUNTIME_STATE.lock_recover();
            let surface = state.surface_mode();
            let (width, height) = prev.map(|(w, h, _, _)| (w, h)).unwrap_or_else(|| {
                if let SurfaceMode::Capsule(edge) = surface {
                    pill_size(edge)
                } else {
                    let scale = (*scale_factor).max(0.5);
                    clamp_card_size(
                        new_inner_size.width as f64 / scale,
                        new_inner_size.height as f64 / scale,
                    )
                }
            });
            platform::apply(&handle, width, height, surface);
        }
        tauri::WindowEvent::Moved(pos) => {
            handle_window_moved(&handle, (pos.x, pos.y));
        }
        // 聚焦变化时做一次轻量非客户区样式守卫（Windows 上样式已干净时直接跳过）。
        tauri::WindowEvent::Focused(_) => {
            platform::on_focus(&handle);
        }
        _ => {}
    });
    Ok(window)
}

fn ensure_window(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(window) = widget_window(app) {
        return Some(window);
    }
    let _guard = WIDGET_CREATE_LOCK.lock_recover();
    if let Some(window) = widget_window(app) {
        return Some(window);
    }
    match create_window(app) {
        Ok(window) => Some(window),
        Err(e) => {
            log::error!("[QuotaWidget] 创建悬浮窗失败: {e}");
            None
        }
    }
}

fn hide_window(window: &WebviewWindow) {
    REVEAL_SEQ.fetch_add(1, Ordering::AcqRel);
    PENDING_REVEAL.store(false, Ordering::Release);
    hide_tip_window(window.app_handle());
    emit_visibility(window, false);
    let _ = window.hide();
    release_if_lightweight(window.app_handle());
}

pub fn is_enabled() -> bool {
    crate::settings::get_settings().enable_quota_widget
}

pub fn show_widget(app: &AppHandle) {
    if let Some(window) = widget_window(app) {
        if PENDING_REVEAL.load(Ordering::Acquire) {
            return;
        }
        let mut state = *RUNTIME_STATE.lock_recover();
        let (monitors, primary) = collect_monitors(app);
        // 隐藏前若处于贴边预览，重新显示时干净回到贴边胶囊态。
        if state.mode == WidgetMode::Peeking {
            state.mode = WidgetMode::Docked;
            state.peek_started_at = None;
            *RUNTIME_STATE.lock_recover() = state;
        }
        if state.mode == WidgetMode::Docked {
            if let Some(saved_dock) = state.dock {
                if let Some((resolved_dock, _)) = resolve_saved_dock(saved_dock, &monitors, primary)
                {
                    let (pw, ph) = pill_size(resolved_dock.edge);
                    let surface = SurfaceMode::Capsule(resolved_dock.edge);
                    state.dock = Some(resolved_dock);
                    *RUNTIME_STATE.lock_recover() = state;
                    *APPLIED_FRAME.lock_recover() = None;
                    apply_frame(
                        &window,
                        Some((resolved_dock.x, resolved_dock.y)),
                        pw,
                        ph,
                        surface,
                    );
                    show_window_clean(&window);
                    emit_visibility(&window, true);
                    emit_mode_changed(
                        &window,
                        WidgetModeChanged {
                            mode: WidgetMode::Docked,
                            dock: Some(resolved_dock),
                            position: None,
                        },
                    );
                    return;
                }
            }
            // 原贴边已失效（如右侧新增显示器）：降级回自由悬浮态。
            state.mode = WidgetMode::Floating;
            state.dock = None;
            *RUNTIME_STATE.lock_recover() = state;
        }
        let (clamped_w, clamped_h) =
            clamp_card_size(state.last_card_size.0, state.last_card_size.1);
        let current_pos = window.outer_position().ok().map(|p| (p.x, p.y));
        if let Some(resolved) =
            resolve_position(current_pos, clamped_w, clamped_h, &monitors, primary)
        {
            if current_pos != Some(resolved) {
                // 隐藏期间显示器拔插或布局变更导致窗口脱离工作区：拉回有效屏并重套尺寸与裁剪。
                *APPLIED_FRAME.lock_recover() = None;
                apply_frame(
                    &window,
                    Some(resolved),
                    clamped_w,
                    clamped_h,
                    SurfaceMode::Card,
                );
            }
        }
        show_window_clean(&window);
        emit_visibility(&window, true);
        return;
    }
    let _ = ensure_window(app);
}

fn try_set_enabled(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = crate::settings::get_settings();
    if settings.enable_quota_widget != enabled {
        settings.enable_quota_widget = enabled;
        if let Err(e) = crate::settings::update_settings(settings) {
            log::error!("[QuotaWidget] 设置未保存，保留原来的悬浮窗状态: {e}");
            crate::tray::refresh_tray_menu(app);
            return Err(e.to_string());
        }
    }
    if enabled {
        show_widget(app);
    } else {
        hide_widget(app);
    }
    crate::tray::refresh_tray_menu(app);
    Ok(())
}

pub fn set_enabled(app: &AppHandle, enabled: bool) {
    let _ = try_set_enabled(app, enabled);
}

pub fn hide_widget(app: &AppHandle) {
    if let Some(window) = widget_window(app) {
        hide_window(&window);
    }
}

/// 托盘开关：同步设置状态并记忆，关闭时隐藏、开启时显示或创建。
pub fn toggle(app: &AppHandle) {
    set_enabled(app, !is_enabled());
}

/// 通知开着的悬浮窗数据或语言已变更（250ms 节流，隐藏期间跳过）。
pub fn notify_changed(app: &AppHandle) {
    let Some(window) = widget_window(app) else {
        return;
    };
    if !PENDING_REVEAL.load(Ordering::Acquire) && !window.is_visible().unwrap_or(false) {
        return;
    }
    let wait = {
        let mut state = CHANGED_STATE.lock_recover();
        if state.1 {
            return;
        }
        let now = Instant::now();
        match state.0.map(|last| now.duration_since(last)) {
            Some(elapsed) if elapsed < CHANGED_THROTTLE => {
                state.1 = true;
                CHANGED_THROTTLE - elapsed
            }
            _ => {
                state.0 = Some(now);
                Duration::ZERO
            }
        }
    };
    if wait.is_zero() {
        let _ = app.emit_to(
            WIDGET_LABEL,
            CHANGED_EVENT,
            crate::tray_panel::PanelTexts::current(),
        );
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(wait).await;
        *CHANGED_STATE.lock_recover() = (Some(Instant::now()), false);
        let visible = widget_window(&app).is_some_and(|w| w.is_visible().unwrap_or(false));
        if visible || PENDING_REVEAL.load(Ordering::Acquire) {
            let _ = app.emit_to(
                WIDGET_LABEL,
                CHANGED_EVENT,
                crate::tray_panel::PanelTexts::current(),
            );
        }
    });
}

/// 轻量模式要释放全部 WebView：悬浮窗隐藏（或此刻被收起）时销毁，下次打开重建。
/// 开着的留着——用户正看着，和托盘面板同一待遇。
pub fn release_if_lightweight(app: &AppHandle) {
    if !crate::lightweight::is_lightweight_mode() || widget_window(app).is_none() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let Some(window) = widget_window(&handle) else {
                return;
            };
            if !crate::lightweight::is_lightweight_mode()
                || PENDING_REVEAL.load(Ordering::Acquire)
                || window.is_visible().unwrap_or(false)
            {
                return;
            }
            if let Some(tip) = tip_window(&handle) {
                {
                    let mut state = TIP_STATE.lock_recover();
                    state.seq = state.seq.wrapping_add(1);
                    state.visible = false;
                    state.packet = None;
                    state.anchor_phys = None;
                }
                if let Err(e) = tip.destroy() {
                    log::warn!("[QuotaWidget] 轻量模式下销毁 Tip 窗口失败: {e}");
                }
            }
            if let Err(e) = window.destroy() {
                log::warn!("[QuotaWidget] 轻量模式下销毁悬浮窗失败: {e}");
            }
        });
    });
}

// ─── 摆放 ────────────────────────────────────────────────────────────────────

/// 单个显示器的工作区（物理像素，排除任务栏 / 菜单栏）及缩放倍率。
#[derive(Debug, Clone, Copy, PartialEq)]
struct MonitorWorkArea {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    scale: f64,
}

impl MonitorWorkArea {
    fn from_monitor(monitor: &tauri::Monitor) -> Self {
        let work = monitor.work_area();
        Self {
            left: work.position.x,
            top: work.position.y,
            right: work.position.x + work.size.width as i32,
            bottom: work.position.y + work.size.height as i32,
            scale: monitor.scale_factor().max(0.5),
        }
    }
}

fn collect_monitors(app: &AppHandle) -> (Vec<MonitorWorkArea>, Option<MonitorWorkArea>) {
    let monitors = app
        .available_monitors()
        .map(|list| list.iter().map(MonitorWorkArea::from_monitor).collect())
        .unwrap_or_default();
    let primary = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| MonitorWorkArea::from_monitor(&m));
    (monitors, primary)
}

/// 首次打开或旧坐标已脱离所有显示器时的默认位置：主屏工作区右上角留边距。
fn default_position(
    primary: Option<MonitorWorkArea>,
    monitors: &[MonitorWorkArea],
    width: f64,
    height: f64,
) -> Option<(i32, i32)> {
    let m = primary.or_else(|| monitors.first().copied())?;
    let margin = (DEFAULT_MARGIN * m.scale).round() as i32;
    let win_w = (width * m.scale).round().max(1.0) as i32;
    let win_h = (height * m.scale).round().max(1.0) as i32;
    let x = (m.right - win_w - margin).max(m.left);
    let max_y = (m.bottom - win_h).max(m.top);
    let y = (m.top + margin).min(max_y);
    Some((x, y))
}

/// 按单个显示器的工作区和缩放倍率把坐标收紧到可抓回的范围内，防止越界或 `clamp` panic。
fn clamp_to_monitor(x: i32, y: i32, width: f64, height: f64, m: MonitorWorkArea) -> (i32, i32) {
    let win_w = (width * m.scale).round().max(1.0) as i32;
    let win_h = (height * m.scale).round().max(1.0) as i32;
    let min_vis_x = ((96.0 * m.scale).round().max(1.0) as i32).min(win_w);
    let min_vis_y = ((32.0 * m.scale).round().max(1.0) as i32).min(win_h);
    let min_x = m.left - (win_w - min_vis_x).max(0);
    let max_x = (m.right - min_vis_x).max(min_x);
    let min_y = m.top;
    let max_y = (m.bottom - min_vis_y).max(min_y);
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

/// 逐显示器检查存下的坐标是否仍在某块真实工作区内（避免错位多屏的空洞死区），
/// 命中就收紧回该屏内，否则回退到主屏默认位置。
fn resolve_position(
    saved: Option<(i32, i32)>,
    width: f64,
    height: f64,
    monitors: &[MonitorWorkArea],
    primary: Option<MonitorWorkArea>,
) -> Option<(i32, i32)> {
    if let Some((x, y)) = saved {
        // 过滤 Windows 最小化 / 桌面切换时可能写入的异常哨兵坐标。
        if x > -10_000 && y > -10_000 {
            let mut best: Option<(MonitorWorkArea, i64)> = None;
            for &m in monitors {
                let win_w = (width * m.scale).round().max(1.0) as i32;
                let win_h = (height * m.scale).round().max(1.0) as i32;
                let slack = (48.0 * m.scale).round() as i32;
                let exp_left = m.left - slack;
                let exp_top = m.top - slack;
                let exp_right = m.right + slack;
                let exp_bottom = m.bottom + slack;
                let overlap_w = (x + win_w).min(exp_right) - x.max(exp_left);
                let overlap_h = (y + win_h).min(exp_bottom) - y.max(exp_top);
                if overlap_w > 0 && overlap_h > 0 {
                    let cx = x + win_w / 2;
                    let cy = y + win_h / 2;
                    let center_inside =
                        cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom;
                    let score = (overlap_w as i64) * (overlap_h as i64)
                        + if center_inside { 1_000_000_000 } else { 0 };
                    if best.is_none_or(|(_, best_score)| score > best_score) {
                        best = Some((m, score));
                    }
                }
            }
            if let Some((monitor, _)) = best {
                return Some(clamp_to_monitor(x, y, width, height, monitor));
            }
        }
    }
    default_position(primary, monitors, width, height)
}

/// 内容增高（展开详情或菜单）导致底部越过显示器工作区下沿（任务栏）时，向上推回。
fn nudge_y_within_monitor(y: i32, height: f64, monitor: MonitorWorkArea) -> Option<i32> {
    let new_phys_h = (height * monitor.scale).round().max(1.0) as i32;
    if y.saturating_add(new_phys_h) > monitor.bottom {
        let nudged = (monitor.bottom - new_phys_h).max(monitor.top);
        if nudged != y {
            return Some(nudged);
        }
    }
    None
}

/// 选出窗口当前所在显示器（优先中心落入的显示器，其次重叠面积最大者）。
fn monitor_for_rect(
    x: i32,
    y: i32,
    width: f64,
    height: f64,
    monitors: &[MonitorWorkArea],
) -> Option<MonitorWorkArea> {
    let mut best: Option<(MonitorWorkArea, i64)> = None;
    for &m in monitors {
        let win_w = (width * m.scale).round().max(1.0) as i32;
        let win_h = (height * m.scale).round().max(1.0) as i32;
        let slack = (48.0 * m.scale).round() as i32;
        let overlap_w = (x + win_w).min(m.right + slack) - x.max(m.left - slack);
        let overlap_h = (y + win_h).min(m.bottom + slack) - y.max(m.top - slack);
        if overlap_w > 0 && overlap_h > 0 {
            let cx = x + win_w / 2;
            let cy = y + win_h / 2;
            let center_inside = cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom;
            let score = (overlap_w as i64) * (overlap_h as i64)
                + if center_inside { 1_000_000_000 } else { 0 };
            if best.is_none_or(|(_, best_score)| score > best_score) {
                best = Some((m, score));
            }
        }
    }
    best.map(|(m, _)| m)
}

/// 判断某块显示器的指定边缘在窗口跨度 `[span_start, span_end]` 内是否为真正的桌面外边缘
/// （即没有另一块显示器紧挨着该边缘拼接，避免跨多屏拖动时在接缝处误吸附）。
fn is_outer_edge(
    edge: DockEdge,
    monitor: MonitorWorkArea,
    span_start: i32,
    span_end: i32,
    monitors: &[MonitorWorkArea],
) -> bool {
    for &other in monitors {
        if other.left == monitor.left
            && other.top == monitor.top
            && other.right == monitor.right
            && other.bottom == monitor.bottom
        {
            continue;
        }
        let adjacent = match edge {
            DockEdge::Left => {
                (other.right - monitor.left).abs() <= MONITOR_SEAM_TOLERANCE
                    && other.bottom > span_start
                    && other.top < span_end
            }
            DockEdge::Right => {
                (other.left - monitor.right).abs() <= MONITOR_SEAM_TOLERANCE
                    && other.bottom > span_start
                    && other.top < span_end
            }
            DockEdge::Top => {
                (other.bottom - monitor.top).abs() <= MONITOR_SEAM_TOLERANCE
                    && other.right > span_start
                    && other.left < span_end
            }
        };
        if adjacent {
            return false;
        }
    }
    true
}

/// 拖动时检测窗口是否已贴近或推入某个可吸附的外边缘（左 / 右 / 上）。
/// 若同时推入角落（如右上角），优先选择深入更深者，深度相同时左右边缘优先于顶部。
fn detect_dock_edge(
    x: i32,
    y: i32,
    width: f64,
    height: f64,
    monitors: &[MonitorWorkArea],
) -> Option<(DockEdge, MonitorWorkArea)> {
    let m = monitor_for_rect(x, y, width, height, monitors)?;
    let win_w = (width * m.scale).round().max(1.0) as i32;
    let win_h = (height * m.scale).round().max(1.0) as i32;
    let trigger = (DOCK_TRIGGER_PX * m.scale).round() as i32;

    let mut best: Option<(DockEdge, i32, u8)> = None;
    let candidates = [
        (DockEdge::Left, x - m.left, y, y + win_h, 0u8),
        (DockEdge::Right, m.right - (x + win_w), y, y + win_h, 0u8),
        (DockEdge::Top, y - m.top, x, x + win_w, 1u8),
    ];
    for (edge, dist, span_start, span_end, priority) in candidates {
        if dist <= trigger && is_outer_edge(edge, m, span_start, span_end, monitors) {
            let better = match best {
                None => true,
                Some((_, best_dist, best_pri)) => {
                    dist < best_dist || (dist == best_dist && priority < best_pri)
                }
            };
            if better {
                best = Some((edge, dist, priority));
            }
        }
    }
    best.map(|(edge, _, _)| (edge, m))
}

/// 右键「贴边收起」自动挑选离当前窗口最近的可吸附外边缘。
fn nearest_outer_edge(
    x: i32,
    y: i32,
    width: f64,
    height: f64,
    monitors: &[MonitorWorkArea],
    primary: Option<MonitorWorkArea>,
) -> Option<(DockEdge, MonitorWorkArea)> {
    let m = monitor_for_rect(x, y, width, height, monitors)
        .or(primary)
        .or_else(|| monitors.first().copied())?;
    let win_w = (width * m.scale).round().max(1.0) as i32;
    let win_h = (height * m.scale).round().max(1.0) as i32;

    let mut best: Option<(DockEdge, i32)> = None;
    let candidates = [
        (
            DockEdge::Right,
            (m.right - (x + win_w)).max(0),
            y,
            y + win_h,
        ),
        (DockEdge::Left, (x - m.left).max(0), y, y + win_h),
        // 顶部距离略加权，卡片偏居中靠上时仍优先自然收入左右耳标，除非左右均为多屏内接缝或更贴顶
        (
            DockEdge::Top,
            (y - m.top).max(0).saturating_add((24.0 * m.scale) as i32),
            x,
            x + win_w,
        ),
    ];
    for (edge, dist, span_start, span_end) in candidates {
        if is_outer_edge(edge, m, span_start, span_end, monitors)
            && best.is_none_or(|(_, best_dist)| dist < best_dist)
        {
            best = Some((edge, dist));
        }
    }
    best.map(|(edge, _)| (edge, m))
}

/// 计算贴边胶囊的停靠坐标与逻辑尺寸：按原卡片中心对齐，严丝合缝贴紧外边缘。
fn docked_frame(
    edge: DockEdge,
    center_x: i32,
    center_y: i32,
    m: MonitorWorkArea,
) -> (WidgetDock, f64, f64) {
    let (pw, ph) = pill_size(edge);
    let phys_w = (pw * m.scale).round().max(1.0) as i32;
    let phys_h = (ph * m.scale).round().max(1.0) as i32;
    let (x, y) = match edge {
        DockEdge::Left => {
            let max_y = (m.bottom - phys_h).max(m.top);
            (m.left, (center_y - phys_h / 2).clamp(m.top, max_y))
        }
        DockEdge::Right => {
            let max_y = (m.bottom - phys_h).max(m.top);
            (
                (m.right - phys_w).max(m.left),
                (center_y - phys_h / 2).clamp(m.top, max_y),
            )
        }
        DockEdge::Top => {
            let max_x = (m.right - phys_w).max(m.left);
            ((center_x - phys_w / 2).clamp(m.left, max_x), m.top)
        }
    };
    (WidgetDock { edge, x, y }, pw, ph)
}

/// 贴边预览卡片摆放：紧靠胶囊所在边缘留出呼吸间距，并按胶囊中心对齐后夹紧在工作区内。
fn peeking_frame(dock: WidgetDock, card_w: f64, card_h: f64, m: MonitorWorkArea) -> (i32, i32) {
    let (pw, ph) = pill_size(dock.edge);
    let pill_w = (pw * m.scale).round().max(1.0) as i32;
    let pill_h = (ph * m.scale).round().max(1.0) as i32;
    let cw = (card_w * m.scale).round().max(1.0) as i32;
    let ch = (card_h * m.scale).round().max(1.0) as i32;
    let gap = (PEEK_EDGE_GAP * m.scale).round() as i32;

    let cx = dock.x + pill_w / 2;
    let cy = dock.y + pill_h / 2;
    let min_x = m.left + gap;
    let max_x = (m.right - cw - gap).max(min_x);
    let min_y = m.top + gap;
    let max_y = (m.bottom - ch - gap).max(min_y);

    match dock.edge {
        DockEdge::Left => (min_x, (cy - ch / 2).clamp(min_y, max_y)),
        DockEdge::Right => (max_x, (cy - ch / 2).clamp(min_y, max_y)),
        DockEdge::Top => ((cx - cw / 2).clamp(min_x, max_x), min_y),
    }
}

/// 从胶囊拖出或手动展开为自由悬浮卡片时，把卡片放到落点中心并保留安全边距，避免立刻再次贴边。
fn undock_frame(
    drop_x: i32,
    drop_y: i32,
    pill_edge: DockEdge,
    card_w: f64,
    card_h: f64,
    monitors: &[MonitorWorkArea],
    primary: Option<MonitorWorkArea>,
) -> Option<(i32, i32)> {
    let (pw, ph) = pill_size(pill_edge);
    let m = monitor_for_rect(drop_x, drop_y, pw, ph, monitors)
        .or(primary)
        .or_else(|| monitors.first().copied())?;
    let pill_w = (pw * m.scale).round().max(1.0) as i32;
    let pill_h = (ph * m.scale).round().max(1.0) as i32;
    let cw = (card_w * m.scale).round().max(1.0) as i32;
    let ch = (card_h * m.scale).round().max(1.0) as i32;
    let margin = (DEFAULT_MARGIN * m.scale).round() as i32;

    let cx = drop_x + pill_w / 2;
    let cy = drop_y + pill_h / 2;
    let min_x = (m.left + margin).min((m.right - cw).max(m.left));
    let max_x = (m.right - cw - margin).max(min_x);
    let min_y = (m.top + margin).min((m.bottom - ch).max(m.top));
    let max_y = (m.bottom - ch - margin).max(min_y);
    Some((
        (cx - cw / 2).clamp(min_x, max_x),
        (cy - ch / 2).clamp(min_y, max_y),
    ))
}

/// 判断窗口是否已从当前贴边拖离超过指定逻辑距离。
fn is_pulled_past_undock(
    x: i32,
    y: i32,
    width: f64,
    height: f64,
    edge: DockEdge,
    m: MonitorWorkArea,
    threshold_logical: f64,
) -> bool {
    let threshold = (threshold_logical * m.scale).round() as i32;
    let win_w = (width * m.scale).round().max(1.0) as i32;
    let _win_h = (height * m.scale).round().max(1.0) as i32;
    match edge {
        DockEdge::Left => x - m.left > threshold,
        DockEdge::Right => m.right - (x + win_w) > threshold,
        DockEdge::Top => y - m.top > threshold,
    }
}

/// 恢复持久化的贴边状态：优先落回原显示器，显示器拔插后退到主屏同侧；若该侧不再是外边缘则返回 None。
fn resolve_saved_dock(
    saved: WidgetDock,
    monitors: &[MonitorWorkArea],
    primary: Option<MonitorWorkArea>,
) -> Option<(WidgetDock, MonitorWorkArea)> {
    let (pw, ph) = pill_size(saved.edge);
    let m = if saved.x > -10_000 && saved.y > -10_000 {
        monitor_for_rect(saved.x, saved.y, pw, ph, monitors)
    } else {
        None
    }
    .or(primary)
    .or_else(|| monitors.first().copied())?;
    let pill_w = (pw * m.scale).round().max(1.0) as i32;
    let pill_h = (ph * m.scale).round().max(1.0) as i32;
    let cx = saved.x.saturating_add(pill_w / 2);
    let cy = saved.y.saturating_add(pill_h / 2);
    let (resolved, _, _) = docked_frame(saved.edge, cx, cy, m);
    let (span_start, span_end) = match resolved.edge {
        DockEdge::Left | DockEdge::Right => (resolved.y, resolved.y + pill_h),
        DockEdge::Top => (resolved.x, resolved.x + pill_w),
    };
    if !is_outer_edge(resolved.edge, m, span_start, span_end, monitors) {
        return None;
    }
    Some((resolved, m))
}

/// 摆一次窗口：先落位置（跨 DPI 显示器时先切到目标屏）、再按当前屏缩放套尺寸和玻璃/裁剪区域。
/// 无显式 `position` 且卡片高度变化时，若底部越过所在屏工作区下沿，先向上推回避免被任务栏遮挡。
fn apply_frame(
    window: &WebviewWindow,
    position: Option<(i32, i32)>,
    width: f64,
    height: f64,
    surface: SurfaceMode,
) {
    let (width, height) = match surface {
        SurfaceMode::Card => clamp_card_size(width, height),
        SurfaceMode::Capsule(edge) => pill_size(edge),
    };
    if let Some((x, y)) = position {
        mark_programmatic_move();
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    }
    let scale_bps = (window.scale_factor().unwrap_or(1.0) * 100.0).round() as u32;
    let next = (width, height, scale_bps, surface);
    let prev = *APPLIED_FRAME.lock_recover();
    let changed = prev != Some(next);
    if changed {
        if position.is_none() && surface == SurfaceMode::Card {
            let height_changed =
                prev.is_none_or(|(_, prev_h, _, _)| (prev_h - height).abs() > f64::EPSILON);
            if height_changed {
                if let (Ok(pos), Ok(Some(monitor))) =
                    (window.outer_position(), window.current_monitor())
                {
                    let work = MonitorWorkArea::from_monitor(&monitor);
                    if let Some(nudged_y) = nudge_y_within_monitor(pos.y, height, work) {
                        mark_programmatic_move();
                        let _ = window.set_position(tauri::PhysicalPosition::new(pos.x, nudged_y));
                    }
                }
            }
        }
        *APPLIED_FRAME.lock_recover() = Some(next);
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
        platform::apply(window, width, height, surface);
    }
}

/// 选出包含指定物理矩形（`[left, top, right, bottom)`）的显示器。
fn monitor_for_phys_rect(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    monitors: &[MonitorWorkArea],
) -> Option<MonitorWorkArea> {
    let cx = left.saturating_add(right.saturating_sub(left) / 2);
    let cy = top.saturating_add(bottom.saturating_sub(top) / 2);
    if let Some(&m) = monitors
        .iter()
        .find(|m| cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom)
    {
        return Some(m);
    }
    let mut best: Option<(MonitorWorkArea, i64)> = None;
    for &m in monitors {
        let overlap_w = right.min(m.right) - left.max(m.left);
        let overlap_h = bottom.min(m.bottom) - top.max(m.top);
        if overlap_w > 0 && overlap_h > 0 {
            let area = (overlap_w as i64) * (overlap_h as i64);
            if best.is_none_or(|(_, best_area)| area > best_area) {
                best = Some((m, area));
            }
        }
    }
    best.map(|(m, _)| m)
}

/// 计算自定义 Tip 窗口的物理像素左上角坐标（保持在所在显示器工作区内且自动翻转避障）。
fn tip_frame(
    anchor: (i32, i32, i32, i32),
    placement: TipPlacement,
    dock_edge: Option<DockEdge>,
    tip_w: f64,
    tip_h: f64,
    m: MonitorWorkArea,
) -> (i32, i32) {
    let clamped_w = tip_w.clamp(TIP_MIN_WIDTH, TIP_MAX_WIDTH);
    let clamped_h = tip_h.clamp(TIP_MIN_HEIGHT, TIP_MAX_HEIGHT);
    let w = (clamped_w * m.scale).round().max(1.0) as i32;
    let h = (clamped_h * m.scale).round().max(1.0) as i32;
    let gap = (TIP_GAP_PX * m.scale).round() as i32;
    let margin = (TIP_MARGIN_PX * m.scale).round() as i32;

    let min_x = m.left + margin;
    let max_x = (m.right - w - margin).max(min_x);
    let min_y = m.top + margin;
    let max_y = (m.bottom - h - margin).max(min_y);

    let anchor_cx = anchor
        .0
        .saturating_add(anchor.2.saturating_sub(anchor.0) / 2);
    let anchor_cy = anchor
        .1
        .saturating_add(anchor.3.saturating_sub(anchor.1) / 2);

    let effective = match placement {
        TipPlacement::Auto => match dock_edge {
            Some(DockEdge::Top) => TipPlacement::Below,
            Some(DockEdge::Right) => TipPlacement::Left,
            Some(DockEdge::Left) => TipPlacement::Right,
            None => {
                let space_left = anchor.0 - m.left - margin;
                let space_right = m.right - anchor.2 - margin;
                let mid_x = m.left.saturating_add(m.right.saturating_sub(m.left) / 2);
                if anchor_cx >= mid_x && space_left >= w + gap {
                    TipPlacement::Left
                } else if space_right >= w + gap {
                    TipPlacement::Right
                } else if space_left >= w + gap {
                    TipPlacement::Left
                } else {
                    TipPlacement::Below
                }
            }
        },
        explicit => explicit,
    };

    match effective {
        TipPlacement::Left => (
            (anchor.0 - gap - w).clamp(min_x, max_x),
            (anchor_cy - h / 2).clamp(min_y, max_y),
        ),
        TipPlacement::Right => (
            (anchor.2 + gap).clamp(min_x, max_x),
            (anchor_cy - h / 2).clamp(min_y, max_y),
        ),
        TipPlacement::Below | TipPlacement::Auto => {
            let x = (anchor_cx - w / 2).clamp(min_x, max_x);
            let y = if anchor.3 + gap + h <= m.bottom - margin {
                anchor.3 + gap
            } else if anchor.1 - gap - h >= m.top + margin {
                anchor.1 - gap - h
            } else {
                (anchor.3 + gap).clamp(min_y, max_y)
            };
            (x, y)
        }
    }
}

/// 检查当前光标是否仍在主悬浮窗及其 8px 宽容边界内；系统无法提供光标坐标时返回 `None`。
fn cursor_is_near_widget(app: &AppHandle, widget: &WebviewWindow) -> Option<bool> {
    let cursor = app.cursor_position().ok()?;
    let pos = widget.outer_position().ok()?;
    let size = widget.outer_size().ok()?;
    let scale = widget.scale_factor().unwrap_or(1.0).max(0.5);
    let pad = 8.0 * scale;
    let left = pos.x as f64 - pad;
    let top = pos.y as f64 - pad;
    let right = pos.x as f64 + size.width as f64 + pad;
    let bottom = pos.y as f64 + size.height as f64 + pad;
    Some(cursor.x >= left && cursor.x <= right && cursor.y >= top && cursor.y <= bottom)
}

/// 光标移出主悬浮窗保护定时器：兜底处理 WebView2 偶发丢失 `mouseleave` 导致 Tip 常驻。
fn spawn_tip_cursor_watcher(app: &AppHandle) {
    {
        let mut state = TIP_STATE.lock_recover();
        if state.watcher_active || !state.visible {
            return;
        }
        state.watcher_active = true;
    }
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(TIP_CURSOR_POLL).await;
            if !TIP_STATE.lock_recover().visible {
                break;
            }
            let Some(widget) = widget_window(&handle) else {
                hide_tip_window(&handle);
                break;
            };
            if !widget.is_visible().unwrap_or(false) || DRAG_SESSION.lock_recover().active {
                hide_tip_window(&handle);
                let _ = handle.emit_to(WIDGET_LABEL, TIP_HIDDEN_EVENT, ());
                break;
            }
            if cursor_is_near_widget(&handle, &widget) == Some(false) {
                hide_tip_window(&handle);
                let _ = handle.emit_to(WIDGET_LABEL, TIP_HIDDEN_EVENT, ());
                break;
            }
        }
        TIP_STATE.lock_recover().watcher_active = false;
    });
}

// ─── 拖动与边缘吸附状态机 ────────────────────────────────────────────────────

fn update_dock_hint(window: &WebviewWindow, hint: WidgetDockHint) {
    let mut session = DRAG_SESSION.lock_recover();
    if session.last_hint != Some(hint) {
        session.last_hint = Some(hint);
        drop(session);
        emit_dock_hint(window, hint);
    }
}

fn begin_user_drag(app: &AppHandle) {
    hide_tip_window(app);
    if POSITION_LOCKED.load(Ordering::Acquire) {
        return;
    }
    let Some(window) = widget_window(app) else {
        return;
    };
    let start_pos = window.outer_position().ok().map(|p| (p.x, p.y));
    let (monitors, primary) = collect_monitors(app);
    let mut session = DRAG_SESSION.lock_recover();
    session.active = true;
    session.moved = false;
    session.start_pos = start_pos;
    session.monitors = monitors;
    session.primary = primary;
    session.last_hint = None;
}

fn current_logical_size(state: WidgetRuntimeState) -> (f64, f64) {
    match (state.mode, state.dock) {
        (WidgetMode::Docked, Some(dock)) => pill_size(dock.edge),
        _ => clamp_card_size(state.last_card_size.0, state.last_card_size.1),
    }
}

fn handle_window_moved(window: &WebviewWindow, pos: (i32, i32)) {
    if PENDING_REVEAL.load(Ordering::Acquire)
        || POSITION_LOCKED.load(Ordering::Acquire)
        || pos.0 <= -10_000
        || pos.1 <= -10_000
    {
        return;
    }

    #[cfg(target_os = "windows")]
    {
        let mut session = DRAG_SESSION.lock_recover();
        if !session.active {
            return;
        }
        if let Some((sx, sy)) = session.start_pos {
            if (pos.0 - sx).abs() >= 2 || (pos.1 - sy).abs() >= 2 {
                session.moved = true;
            }
        } else {
            session.moved = true;
        }
        if !session.moved {
            return;
        }
        let monitors = session.monitors.clone();
        drop(session);
        evaluate_drag_hint(window, pos, &monitors);
    }

    #[cfg(not(target_os = "windows"))]
    {
        if is_in_programmatic_move() {
            return;
        }
        let app = window.app_handle().clone();
        let monitors = {
            let mut session = DRAG_SESSION.lock_recover();
            if !session.active {
                let (mons, primary) = collect_monitors(&app);
                session.active = true;
                session.moved = true;
                session.start_pos = Some(pos);
                session.monitors = mons;
                session.primary = primary;
                session.last_hint = None;
            } else {
                session.moved = true;
            }
            session.monitors.clone()
        };
        evaluate_drag_hint(window, pos, &monitors);

        let seq = DRAG_SETTLE_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(DRAG_SETTLE_DELAY).await;
            if DRAG_SETTLE_SEQ.load(Ordering::Acquire) == seq {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || {
                    finish_user_drag(&handle);
                });
            }
        });
    }
}

fn evaluate_drag_hint(window: &WebviewWindow, pos: (i32, i32), monitors: &[MonitorWorkArea]) {
    let state = *RUNTIME_STATE.lock_recover();
    let (w, h) = current_logical_size(state);
    let hint = match state.mode {
        WidgetMode::Floating => {
            let preview_edge = detect_dock_edge(pos.0, pos.1, w, h, monitors).map(|(e, _)| e);
            WidgetDockHint {
                preview_edge,
                undock_ready: false,
            }
        }
        WidgetMode::Peeking => {
            let preview_edge = detect_dock_edge(pos.0, pos.1, w, h, monitors).map(|(e, _)| e);
            WidgetDockHint {
                preview_edge,
                undock_ready: false,
            }
        }
        WidgetMode::Docked => {
            let current_edge = state.dock.map(|d| d.edge);
            let other_edge = detect_dock_edge(pos.0, pos.1, w, h, monitors)
                .map(|(e, _)| e)
                .filter(|&e| Some(e) != current_edge);
            let undock_ready = other_edge.is_none()
                && current_edge.is_some_and(|edge| {
                    monitor_for_rect(pos.0, pos.1, w, h, monitors).is_some_and(|m| {
                        is_pulled_past_undock(pos.0, pos.1, w, h, edge, m, UNDOCK_THRESHOLD_PX)
                    })
                });
            WidgetDockHint {
                preview_edge: other_edge,
                undock_ready,
            }
        }
    };
    update_dock_hint(window, hint);
}

fn transition_to_docked(
    window: &WebviewWindow,
    edge: DockEdge,
    center_x: i32,
    center_y: i32,
    monitor: MonitorWorkArea,
) {
    hide_tip_window(window.app_handle());
    let (dock, pw, ph) = docked_frame(edge, center_x, center_y, monitor);
    {
        let mut state = RUNTIME_STATE.lock_recover();
        state.mode = WidgetMode::Docked;
        state.dock = Some(dock);
        state.peek_started_at = None;
    }
    *APPLIED_FRAME.lock_recover() = None;
    apply_frame(
        window,
        Some((dock.x, dock.y)),
        pw,
        ph,
        SurfaceMode::Capsule(edge),
    );
    emit_mode_changed(
        window,
        WidgetModeChanged {
            mode: WidgetMode::Docked,
            dock: Some(dock),
            position: None,
        },
    );
}

fn transition_to_floating(window: &WebviewWindow, pos: (i32, i32), card_w: f64, card_h: f64) {
    hide_tip_window(window.app_handle());
    let (cw, ch) = clamp_card_size(card_w, card_h);
    {
        let mut state = RUNTIME_STATE.lock_recover();
        state.mode = WidgetMode::Floating;
        state.dock = None;
        state.peek_started_at = None;
        state.last_card_size = (cw, ch);
    }
    *APPLIED_FRAME.lock_recover() = None;
    apply_frame(window, Some(pos), cw, ch, SurfaceMode::Card);
    emit_mode_changed(
        window,
        WidgetModeChanged {
            mode: WidgetMode::Floating,
            dock: None,
            position: Some(WidgetPosition { x: pos.0, y: pos.1 }),
        },
    );
}

fn finish_user_drag(app: &AppHandle) {
    let (was_active, was_moved, monitors, primary) = {
        let mut session = DRAG_SESSION.lock_recover();
        let active = session.active;
        let moved = session.moved;
        let monitors = if session.monitors.is_empty() {
            collect_monitors(app).0
        } else {
            std::mem::take(&mut session.monitors)
        };
        let primary = session.primary.take().or_else(|| collect_monitors(app).1);
        session.active = false;
        session.moved = false;
        session.start_pos = None;
        session.last_hint = None;
        (active, moved, monitors, primary)
    };
    let Some(window) = widget_window(app) else {
        return;
    };
    emit_dock_hint(&window, WidgetDockHint::none());
    if !was_active || !was_moved || POSITION_LOCKED.load(Ordering::Acquire) {
        return;
    }
    let Ok(raw_pos) = window.outer_position() else {
        return;
    };
    let pos = (raw_pos.x, raw_pos.y);
    if pos.0 <= -10_000 || pos.1 <= -10_000 {
        return;
    }

    let state = *RUNTIME_STATE.lock_recover();
    let (w, h) = current_logical_size(state);
    match state.mode {
        WidgetMode::Floating => {
            if let Some((edge, m)) = detect_dock_edge(pos.0, pos.1, w, h, &monitors) {
                let win_w = (w * m.scale).round().max(1.0) as i32;
                let win_h = (h * m.scale).round().max(1.0) as i32;
                transition_to_docked(&window, edge, pos.0 + win_w / 2, pos.1 + win_h / 2, m);
            }
        }
        WidgetMode::Peeking => {
            if let Some((edge, m)) = detect_dock_edge(pos.0, pos.1, w, h, &monitors) {
                let win_w = (w * m.scale).round().max(1.0) as i32;
                let win_h = (h * m.scale).round().max(1.0) as i32;
                transition_to_docked(&window, edge, pos.0 + win_w / 2, pos.1 + win_h / 2, m);
                return;
            }
            let detached = state.dock.is_none_or(|dock| {
                monitor_for_rect(pos.0, pos.1, w, h, &monitors).is_none_or(|m| {
                    is_pulled_past_undock(
                        pos.0,
                        pos.1,
                        w,
                        h,
                        dock.edge,
                        m,
                        PEEK_DETACH_THRESHOLD_PX,
                    )
                })
            });
            if detached {
                let resolved = resolve_position(Some((pos.0, pos.1)), w, h, &monitors, primary)
                    .unwrap_or((pos.0, pos.1));
                transition_to_floating(&window, resolved, w, h);
            } else if let Some(dock) = state.dock {
                if let Some(m) = monitor_for_rect(pos.0, pos.1, w, h, &monitors) {
                    let win_w = (w * m.scale).round().max(1.0) as i32;
                    let win_h = (h * m.scale).round().max(1.0) as i32;
                    let (updated_dock, _, _) =
                        docked_frame(dock.edge, pos.0 + win_w / 2, pos.1 + win_h / 2, m);
                    let peek_pos = peeking_frame(updated_dock, w, h, m);
                    {
                        let mut st = RUNTIME_STATE.lock_recover();
                        st.dock = Some(updated_dock);
                    }
                    apply_frame(&window, Some(peek_pos), w, h, SurfaceMode::Card);
                    emit_mode_changed(
                        &window,
                        WidgetModeChanged {
                            mode: WidgetMode::Peeking,
                            dock: Some(updated_dock),
                            position: None,
                        },
                    );
                }
            }
        }
        WidgetMode::Docked => {
            let Some(current_dock) = state.dock else {
                return;
            };
            let (pw, ph) = pill_size(current_dock.edge);
            // 1. 跨到另一侧外边缘松手：直接切到新边缘吸附
            if let Some((other_edge, m)) = detect_dock_edge(pos.0, pos.1, pw, ph, &monitors) {
                if other_edge != current_dock.edge {
                    let pill_w = (pw * m.scale).round().max(1.0) as i32;
                    let pill_h = (ph * m.scale).round().max(1.0) as i32;
                    transition_to_docked(
                        &window,
                        other_edge,
                        pos.0 + pill_w / 2,
                        pos.1 + pill_h / 2,
                        m,
                    );
                    return;
                }
            }
            // 2. 拖离当前边缘超过阈值：在落点展开还原为正常悬浮卡片
            let target_monitor = monitor_for_rect(pos.0, pos.1, pw, ph, &monitors)
                .or(primary)
                .or_else(|| monitors.first().copied());
            let pulled_out = target_monitor.is_none_or(|m| {
                is_pulled_past_undock(
                    pos.0,
                    pos.1,
                    pw,
                    ph,
                    current_dock.edge,
                    m,
                    UNDOCK_THRESHOLD_PX,
                )
            });
            if pulled_out {
                let (cw, ch) = state.last_card_size;
                if let Some(card_pos) =
                    undock_frame(pos.0, pos.1, current_dock.edge, cw, ch, &monitors, primary)
                {
                    transition_to_floating(&window, card_pos, cw, ch);
                }
                return;
            }
            // 3. 沿同一条边缘微调：保持贴边并更新停靠锚点
            if let Some(m) = target_monitor {
                let pill_w = (pw * m.scale).round().max(1.0) as i32;
                let pill_h = (ph * m.scale).round().max(1.0) as i32;
                transition_to_docked(
                    &window,
                    current_dock.edge,
                    pos.0 + pill_w / 2,
                    pos.1 + pill_h / 2,
                    m,
                );
            }
        }
    }
}

// ─── 命令 ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetGlass {
    /// 背后有没有系统玻璃、是哪种；前端据此选卡片的画法。
    pub glass: &'static str,
    pub platform: &'static str,
}

/// `quota_widget_bootstrap` / `quota_widget_ready` 的回执：玻璃模式、平台、文案与窗口态。
///
/// 悬浮窗不加载界面的 i18n（和托盘面板一样，文案由后端下发），而
/// `tray_panel_state` 里没有文案，首帧随 `bootstrap` / `ready` 下发，后续语言变化经 `CHANGED_EVENT` 同步。
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetReady {
    pub glass: &'static str,
    pub platform: &'static str,
    pub texts: crate::tray_panel::PanelTexts,
    pub always_on_top: bool,
    pub mode: WidgetMode,
    pub dock: Option<WidgetDock>,
}

fn current_widget_ready() -> WidgetReady {
    let state = *RUNTIME_STATE.lock_recover();
    WidgetReady {
        glass: platform::glass(),
        platform: std::env::consts::OS,
        texts: crate::tray_panel::PanelTexts::current(),
        always_on_top: ALWAYS_ON_TOP.load(Ordering::Acquire),
        mode: state.mode,
        dock: state.dock,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetPosition {
    pub x: i32,
    pub y: i32,
}

/// 零跳动冷启动第一步：返回玻璃模式、平台与文案但不显示窗口，等前端拿到真实数据
/// 渲染完 DOM 后再调 `quota_widget_ready` 一次性按最终高度亮相。
#[tauri::command]
pub fn quota_widget_bootstrap() -> WidgetReady {
    current_widget_ready()
}

/// 前端加载完成：应用置顶/锁定/贴边态，摆好校验后的位置和实测的尺寸，然后显示。
#[tauri::command]
pub fn quota_widget_ready(
    app: AppHandle,
    position: Option<WidgetPosition>,
    width: f64,
    height: f64,
    always_on_top: Option<bool>,
    locked: Option<bool>,
    dock: Option<WidgetDock>,
) -> WidgetReady {
    let Some(window) = widget_window(&app) else {
        return current_widget_ready();
    };
    let on_top = always_on_top.unwrap_or(true);
    ALWAYS_ON_TOP.store(on_top, Ordering::Release);
    let _ = window.set_always_on_top(on_top);
    if let Some(is_locked) = locked {
        POSITION_LOCKED.store(is_locked, Ordering::Release);
    }

    let (clamped_w, clamped_h) = clamp_card_size(width, height);
    let (monitors, primary) = collect_monitors(&app);
    let mut restored_dock = None;
    if let Some(saved_dock) = dock {
        if let Some((resolved_dock, _)) = resolve_saved_dock(saved_dock, &monitors, primary) {
            let (pw, ph) = pill_size(resolved_dock.edge);
            {
                let mut state = RUNTIME_STATE.lock_recover();
                state.mode = WidgetMode::Docked;
                state.dock = Some(resolved_dock);
                state.peek_started_at = None;
                state.last_card_size = (clamped_w, clamped_h);
            }
            *APPLIED_FRAME.lock_recover() = None;
            apply_frame(
                &window,
                Some((resolved_dock.x, resolved_dock.y)),
                pw,
                ph,
                SurfaceMode::Capsule(resolved_dock.edge),
            );
            restored_dock = Some(resolved_dock);
        }
    }

    if restored_dock.is_none() {
        {
            let mut state = RUNTIME_STATE.lock_recover();
            state.mode = WidgetMode::Floating;
            state.dock = None;
            state.peek_started_at = None;
            state.last_card_size = (clamped_w, clamped_h);
        }
        let resolved = resolve_position(
            position.map(|p| (p.x, p.y)),
            clamped_w,
            clamped_h,
            &monitors,
            primary,
        );
        apply_frame(&window, resolved, clamped_w, clamped_h, SurfaceMode::Card);
    }

    if PENDING_REVEAL.swap(false, Ordering::AcqRel) {
        show_window_clean(&window);
    }
    current_widget_ready()
}

/// 只更新这个窗口的材质外观，主窗口和用户主题设置不受影响。
#[tauri::command]
pub fn quota_widget_appearance(app: AppHandle, dark: bool) -> WidgetGlass {
    if let Some(window) = widget_window(&app) {
        platform::appearance(&window, dark);
    }
    WidgetGlass {
        glass: platform::glass(),
        platform: std::env::consts::OS,
    }
}

/// 内容变了（数据到货、深浅色切换）：窗口跟着内容改尺寸（胶囊态下忽略卡片尺寸回报）。
#[tauri::command]
pub fn quota_widget_layout(app: AppHandle, width: f64, height: f64) {
    let Some(window) = widget_window(&app) else {
        return;
    };
    let (cw, ch) = clamp_card_size(width, height);
    let state = {
        let mut st = RUNTIME_STATE.lock_recover();
        if width >= MIN_WIDTH {
            st.last_card_size = (cw, ch);
        }
        *st
    };
    match state.mode {
        WidgetMode::Docked => {}
        WidgetMode::Floating => {
            apply_frame(&window, None, cw, ch, SurfaceMode::Card);
        }
        WidgetMode::Peeking => {
            if let Some(dock) = state.dock {
                let (monitors, primary) = collect_monitors(&app);
                let (pw, ph) = pill_size(dock.edge);
                if let Some(m) = monitor_for_rect(dock.x, dock.y, pw, ph, &monitors).or(primary) {
                    let pos = peeking_frame(dock, cw, ch, m);
                    apply_frame(&window, Some(pos), cw, ch, SurfaceMode::Card);
                    return;
                }
            }
            apply_frame(&window, None, cw, ch, SurfaceMode::Card);
        }
    }
}

/// 切换悬浮窗是否始终置顶显示。
#[tauri::command]
pub fn quota_widget_set_always_on_top(app: AppHandle, always_on_top: bool) {
    ALWAYS_ON_TOP.store(always_on_top, Ordering::Release);
    if let Some(window) = widget_window(&app) {
        let _ = window.set_always_on_top(always_on_top);
    }
}

/// 同步位置锁定状态（锁定时后端禁用边缘自动吸附与脱离判定）。
#[tauri::command]
pub fn quota_widget_set_locked(locked: bool) {
    POSITION_LOCKED.store(locked, Ordering::Release);
}

/// 主动将悬浮窗吸附收起到指定边缘（未传则自动选择最近的可吸附外边缘）。
#[tauri::command]
pub fn quota_widget_dock(app: AppHandle, edge: Option<DockEdge>) {
    let Some(window) = widget_window(&app) else {
        return;
    };
    let state = *RUNTIME_STATE.lock_recover();
    let (w, h) = current_logical_size(state);
    let (monitors, primary) = collect_monitors(&app);
    let pos = window.outer_position().ok().map(|p| (p.x, p.y));
    let target = match edge {
        Some(explicit) => {
            let m = pos
                .and_then(|(x, y)| monitor_for_rect(x, y, w, h, &monitors))
                .or(primary)
                .or_else(|| monitors.first().copied());
            m.map(|mon| (explicit, mon))
        }
        None => {
            let (x, y) = pos
                .or_else(|| default_position(primary, &monitors, w, h))
                .unwrap_or((0, 0));
            nearest_outer_edge(x, y, w, h, &monitors, primary)
        }
    };
    let Some((dock_edge, m)) = target else {
        return;
    };
    let win_w = (w * m.scale).round().max(1.0) as i32;
    let win_h = (h * m.scale).round().max(1.0) as i32;
    let (cx, cy) = pos
        .map(|(x, y)| (x + win_w / 2, y + win_h / 2))
        .unwrap_or(((m.left + m.right) / 2, m.top + (m.bottom - m.top) / 4));
    transition_to_docked(&window, dock_edge, cx, cy, m);
}

/// 取消贴边，将胶囊或贴边预览展开为自由悬浮卡片。
#[tauri::command]
pub fn quota_widget_undock(app: AppHandle) {
    let Some(window) = widget_window(&app) else {
        return;
    };
    let state = *RUNTIME_STATE.lock_recover();
    if state.mode == WidgetMode::Floating {
        return;
    }
    let (monitors, primary) = collect_monitors(&app);
    let (cw, ch) = state.last_card_size;
    let pos = if let Some(dock) = state.dock {
        undock_frame(dock.x, dock.y, dock.edge, cw, ch, &monitors, primary)
    } else {
        default_position(primary, &monitors, cw, ch)
    };
    if let Some(card_pos) = pos {
        transition_to_floating(&window, card_pos, cw, ch);
    }
}

/// 单击贴边胶囊：在边缘原地展开完整卡片预览，并获取焦点以便失焦时自动缩回。
#[tauri::command]
pub fn quota_widget_peek(app: AppHandle) {
    hide_tip_window(&app);
    let Some(window) = widget_window(&app) else {
        return;
    };
    let state = *RUNTIME_STATE.lock_recover();
    if state.mode != WidgetMode::Docked {
        return;
    }
    let Some(dock) = state.dock else {
        return;
    };
    let (monitors, primary) = collect_monitors(&app);
    let (pw, ph) = pill_size(dock.edge);
    let Some(m) = monitor_for_rect(dock.x, dock.y, pw, ph, &monitors)
        .or(primary)
        .or_else(|| monitors.first().copied())
    else {
        return;
    };
    let (cw, ch) = clamp_card_size(state.last_card_size.0, state.last_card_size.1);
    let peek_pos = peeking_frame(dock, cw, ch, m);
    {
        let mut st = RUNTIME_STATE.lock_recover();
        st.mode = WidgetMode::Peeking;
        st.peek_started_at = Some(Instant::now());
    }
    *APPLIED_FRAME.lock_recover() = None;
    apply_frame(&window, Some(peek_pos), cw, ch, SurfaceMode::Card);
    let _ = window.set_focus();
    emit_mode_changed(
        &window,
        WidgetModeChanged {
            mode: WidgetMode::Peeking,
            dock: Some(dock),
            position: None,
        },
    );
}

/// 贴边预览失焦 / 按 Esc / 点击收起：折回原贴边胶囊（拖动中与展开瞬间宽限期内忽略）。
#[tauri::command]
pub fn quota_widget_collapse_peek(app: AppHandle, force: Option<bool>) {
    hide_tip_window(&app);
    if DRAG_SESSION.lock_recover().active {
        return;
    }
    let Some(window) = widget_window(&app) else {
        return;
    };
    let state = *RUNTIME_STATE.lock_recover();
    if state.mode != WidgetMode::Peeking {
        return;
    }
    if !force.unwrap_or(false)
        && state
            .peek_started_at
            .is_some_and(|at| at.elapsed() < PEEK_BLUR_GRACE)
    {
        return;
    }
    let Some(dock) = state.dock else {
        return;
    };
    let (pw, ph) = pill_size(dock.edge);
    {
        let mut st = RUNTIME_STATE.lock_recover();
        st.mode = WidgetMode::Docked;
        st.peek_started_at = None;
    }
    *APPLIED_FRAME.lock_recover() = None;
    apply_frame(
        &window,
        Some((dock.x, dock.y)),
        pw,
        ph,
        SurfaceMode::Capsule(dock.edge),
    );
    emit_mode_changed(
        &window,
        WidgetModeChanged {
            mode: WidgetMode::Docked,
            dock: Some(dock),
            position: None,
        },
    );
}

/// 将悬浮窗移回主屏右上角默认工作区并按当前尺寸套用布局（若处于贴边态会同步还原为自由悬浮）。
#[tauri::command]
pub fn quota_widget_reset_position(app: AppHandle, width: f64, height: f64) {
    hide_tip_window(&app);
    let Some(window) = widget_window(&app) else {
        return;
    };
    let prev_card = RUNTIME_STATE.lock_recover().last_card_size;
    let (clamped_w, clamped_h) = if width >= MIN_WIDTH {
        clamp_card_size(width, height)
    } else {
        clamp_card_size(prev_card.0, prev_card.1)
    };
    let (monitors, primary) = collect_monitors(&app);
    let pos = default_position(primary, &monitors, clamped_w, clamped_h);
    {
        let mut st = RUNTIME_STATE.lock_recover();
        st.mode = WidgetMode::Floating;
        st.dock = None;
        st.peek_started_at = None;
        st.last_card_size = (clamped_w, clamped_h);
    }
    *APPLIED_FRAME.lock_recover() = None;
    apply_frame(&window, pos, clamped_w, clamped_h, SurfaceMode::Card);
    emit_mode_changed(
        &window,
        WidgetModeChanged {
            mode: WidgetMode::Floating,
            dock: None,
            position: pos.map(|(x, y)| WidgetPosition { x, y }),
        },
    );
}

/// 刷新各家额度（在用的 + 开了自动查询的脚本供应商），写进缓存；前端随后取状态。
#[tauri::command]
pub async fn quota_widget_refresh(app: AppHandle) {
    crate::tray::refresh_all_usage_in_tray(&app).await;
    crate::tray::refresh_panel_provider_usage(&app).await;
}

/// 双击悬浮窗打开主窗口（和左键点托盘图标同一条路径）。
///
/// 必须是 async 命令：轻量模式下打开主窗口要重建 WebView，Windows 上在同步命令里
/// `WebviewWindowBuilder::build()` 会触发 WebView2 死锁（同 `tray_panel_action`）。
#[tauri::command]
pub async fn quota_widget_show_main(app: AppHandle) {
    crate::tray::show_main_window(&app);
}

/// 悬浮窗右键菜单隐藏自己并同步托盘开关状态。
#[tauri::command]
pub async fn quota_widget_hide(app: AppHandle) {
    let _ = tauri::async_runtime::spawn_blocking(move || set_enabled(&app, false)).await;
}

/// 主设置页切换用量悬浮窗开关：持久化设置、显示/隐藏窗口并同步托盘菜单。
///
/// 必须是 async 命令：首次开启（或轻量模式销毁后重开）悬浮窗会调用
/// `WebviewWindowBuilder::build()`，Windows 上在同步命令里建窗会触发 WebView2 主线程死锁。
#[tauri::command]
pub async fn quota_widget_set_enabled(app: AppHandle, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || try_set_enabled(&app, enabled))
        .await
        .map_err(|e| format!("切换悬浮窗开关失败: {e}"))?
}

fn cached_agy_quota_if_fresh(
    usage_cache: &crate::services::usage_cache::UsageCache,
    last_refresh: Option<Instant>,
    now: Instant,
    force: bool,
) -> Option<crate::services::subscription::SubscriptionQuota> {
    if force {
        return None;
    }
    let last = last_refresh?;
    if now.saturating_duration_since(last) >= AGY_REFRESH_DEBOUNCE {
        return None;
    }
    usage_cache.with_subscription(&crate::app_config::AppType::Agy, Clone::clone)
}

async fn cached_agy_quota_local(
    usage_cache: &crate::services::usage_cache::UsageCache,
    manager: &crate::services::agy_account::AgyAccountManager,
) -> Option<crate::services::subscription::SubscriptionQuota> {
    if let Some(quota) =
        usage_cache.with_subscription(&crate::app_config::AppType::Agy, Clone::clone)
    {
        return Some(quota);
    }
    let account_id = manager.current_account_id().await?;
    if let Some(quota) = usage_cache.with_agy_account(&account_id, Clone::clone) {
        return Some(quota);
    }
    manager.last_quota(&account_id).await
}

/// Antigravity 当前登录号的额度：悬浮窗要按 Claude / Gemini 拆成两行双轨展示，
/// 仍经此命令取原始分档并写穿到 `AppState.usage_cache`（与主界面 / 托盘共享）。
/// 非强制请求 10 秒内直接复用缓存；若用户在可见应用设置中隐藏了 AGY，直接返回 not_found；
/// 若开启了「仅手动查询官方额度」（`official_quota_manual_only`），非强制请求不触发实查，
/// 仅返回本地已有缓存或 not_found。
#[tauri::command]
pub async fn quota_widget_agy_quota(
    force: Option<bool>,
    app_state: tauri::State<'_, crate::store::AppState>,
    state: tauri::State<'_, crate::commands::AgyAccountState>,
) -> Result<crate::services::subscription::SubscriptionQuota, String> {
    let settings = crate::settings::get_settings();
    let visible_apps = settings.visible_apps.unwrap_or_default();
    if !visible_apps.is_visible(&crate::app_config::AppType::Agy) {
        return Ok(crate::services::subscription::SubscriptionQuota::not_found(
            "agy",
        ));
    }
    let forced = force.unwrap_or(false);
    if settings.official_quota_manual_only && !forced {
        return Ok(cached_agy_quota_local(&app_state.usage_cache, &state.0)
            .await
            .unwrap_or_else(|| {
                crate::services::subscription::SubscriptionQuota::not_found("agy")
            }));
    }
    let last = *LAST_AGY_REFRESH.lock_recover();
    if let Some(cached) =
        cached_agy_quota_if_fresh(&app_state.usage_cache, last, Instant::now(), forced)
    {
        return Ok(cached);
    }
    // 上游把 agy 额度查询的交互复用窗口统一到 5 分钟并预留 2 秒边界抖动余量
    //（`effective_interactive_reuse(None)`），与悬浮窗 5 分钟轮询周期对齐；
    // 手动刷新（`forced = true`）会跳过该复用窗口强制实查。
    let result = crate::commands::agy_account::agy_quota(
        &state.0,
        None,
        crate::commands::agy_account::effective_interactive_reuse(None),
        forced,
    )
    .await;
    if let Ok(quota) = &result {
        if quota.success {
            app_state
                .usage_cache
                .put_subscription(crate::app_config::AppType::Agy, quota.clone());
            *LAST_AGY_REFRESH.lock_recover() = Some(Instant::now());
        }
    }
    result
}

/// 本地今日零点至当前时刻的 Unix 秒区间（兼容夏令时跳变）。
fn local_today_range_secs() -> (i64, i64) {
    use chrono::{Local, TimeZone};
    let now = Local::now();
    let naive_midnight = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .expect("valid midnight");
    let start = match Local.from_local_datetime(&naive_midnight) {
        chrono::LocalResult::Single(dt) => dt.timestamp(),
        chrono::LocalResult::Ambiguous(earliest, _) => earliest.timestamp(),
        chrono::LocalResult::None => now.timestamp(),
    };
    let end = now.timestamp().max(start);
    (start, end)
}

/// 查询当天总用量汇总（复用 `Database::get_usage_summary`）。
#[tauri::command]
pub async fn quota_widget_today_usage(
    app_state: tauri::State<'_, crate::store::AppState>,
) -> Result<WidgetTodayUsage, String> {
    let db = app_state.db.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (start, end) = local_today_range_secs();
        let summary = db
            .get_usage_summary(Some(start), Some(end), None, None, None)
            .map_err(|e| e.to_string())?;
        Ok(WidgetTodayUsage {
            real_total_tokens: summary.real_total_tokens,
            total_requests: summary.total_requests,
            total_cost: summary.total_cost,
            total_input_tokens: summary.total_input_tokens,
            total_output_tokens: summary.total_output_tokens,
            total_cache_read_tokens: summary.total_cache_read_tokens,
            total_cache_creation_tokens: summary.total_cache_creation_tokens,
        })
    })
    .await
    .map_err(|e| format!("今日用量查询任务失败: {e}"))?
}

/// 请求显示或更新独立穿透式 Tip 窗口。
///
/// 必须是 async 命令：首次悬停懒创建 `quota-widget-tip` 窗口会调用
/// `WebviewWindowBuilder::build()`，Windows 上在同步命令里建窗会触发 WebView2 主线程死锁
/// （导致悬浮窗与主窗口全部无响应）。
#[tauri::command]
pub async fn quota_widget_tip_show(
    app: AppHandle,
    payload: serde_json::Value,
    anchor: Option<TipAnchor>,
    placement: Option<TipPlacement>,
    client_seq: Option<u64>,
) {
    if DRAG_SESSION.lock_recover().active {
        return;
    }
    let Some(widget) = widget_window(&app) else {
        return;
    };
    if !widget.is_visible().unwrap_or(false) {
        return;
    }
    if cursor_is_near_widget(&app, &widget) == Some(false) {
        hide_tip_window(&app);
        let _ = app.emit_to(WIDGET_LABEL, TIP_HIDDEN_EVENT, ());
        return;
    }
    let (Ok(widget_pos), Ok(widget_size)) = (widget.outer_position(), widget.outer_size()) else {
        return;
    };
    let scale = widget.scale_factor().unwrap_or(1.0).max(0.5);
    let anchor_phys = if let Some(a) = anchor {
        let left = widget_pos.x + (a.x * scale).round() as i32;
        let top = widget_pos.y + (a.y * scale).round() as i32;
        let right = widget_pos.x + ((a.x + a.width.max(1.0)) * scale).round() as i32;
        let bottom = widget_pos.y + ((a.y + a.height.max(1.0)) * scale).round() as i32;
        (left, top, right, bottom)
    } else {
        (
            widget_pos.x,
            widget_pos.y,
            widget_pos.x + widget_size.width as i32,
            widget_pos.y + widget_size.height as i32,
        )
    };
    let dock_edge = {
        let state = *RUNTIME_STATE.lock_recover();
        if state.mode == WidgetMode::Docked {
            state.dock.map(|d| d.edge)
        } else {
            None
        }
    };
    let Some(packet) = TIP_STATE.lock_recover().apply_show_request(
        client_seq,
        payload,
        anchor_phys,
        placement.unwrap_or(TipPlacement::Auto),
        dock_edge,
    ) else {
        return;
    };
    if ensure_tip_window_async(&app).await.is_none() {
        return;
    }
    let still_current = {
        let state = TIP_STATE.lock_recover();
        state.visible && state.seq == packet.seq
    };
    if !still_current {
        return;
    }
    let _ = app.emit_to(WIDGET_TIP_LABEL, TIP_DATA_EVENT, packet);
}

/// 隐藏自定义 Tip 窗口。
#[tauri::command]
pub fn quota_widget_tip_hide(app: AppHandle, client_seq: Option<u64>) {
    hide_tip_window_with_seq(&app, client_seq);
}

/// 自定义 Tip 窗口冷启动首帧拉取最新数据包。
#[tauri::command]
pub fn quota_widget_tip_bootstrap() -> Option<TipRenderPacket> {
    let state = TIP_STATE.lock_recover();
    if state.visible {
        state.packet.clone()
    } else {
        None
    }
}

/// 自定义 Tip 窗口回报真实尺寸后精确定位并无焦点显现。
#[tauri::command]
pub fn quota_widget_tip_layout(app: AppHandle, seq: u64, width: f64, height: f64) {
    if DRAG_SESSION.lock_recover().active {
        hide_tip_window(&app);
        return;
    }
    let (anchor_phys, placement, dock_edge) = {
        let state = TIP_STATE.lock_recover();
        if !state.visible || state.seq != seq {
            return;
        }
        let Some(anchor) = state.anchor_phys else {
            return;
        };
        (anchor, state.placement, state.dock_edge)
    };
    let Some(tip) = tip_window(&app) else {
        return;
    };
    let (monitors, primary) = collect_monitors(&app);
    let Some(m) = monitor_for_phys_rect(
        anchor_phys.0,
        anchor_phys.1,
        anchor_phys.2,
        anchor_phys.3,
        &monitors,
    )
    .or(primary)
    .or_else(|| monitors.first().copied()) else {
        return;
    };
    let clamped_w = width.clamp(TIP_MIN_WIDTH, TIP_MAX_WIDTH);
    let clamped_h = height.clamp(TIP_MIN_HEIGHT, TIP_MAX_HEIGHT);
    let (tx, ty) = tip_frame(anchor_phys, placement, dock_edge, clamped_w, clamped_h, m);
    platform::show_tip(&tip, seq, tx, ty, clamped_w, clamped_h, m.scale);
    spawn_tip_cursor_watcher(&app);
}

// ─── 平台：玻璃 ──────────────────────────────────────────────────────────────

#[cfg(target_os = "macos")]
mod platform {
    use std::cell::RefCell;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, NSObjectProtocol};
    use objc2::{msg_send, sel, MainThreadMarker};
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        NSGlassEffectView, NSGlassEffectViewStyle, NSView, NSVisualEffectBlendingMode,
        NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow,
        NSWindowCollectionBehavior, NSWindowOrderingMode,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use tauri::WebviewWindow;

    /// 和卡片 CSS 的圆角一致（Apple Liquid Glass 圆角 14px）。
    const RADIUS: f64 = 14.0;

    pub fn glass() -> &'static str {
        "native"
    }

    thread_local! {
        /// 垫在网页下面的一块玻璃，铺满整个内容区（只在主线程上碰）。
        static GLASS: RefCell<Option<Retained<NSView>>> = const { RefCell::new(None) };
    }

    fn ns_window(window: &WebviewWindow) -> Option<&NSWindow> {
        let ptr = window.ns_window().ok()?;
        // SAFETY: 指针来自 tao，窗口存活期间有效；只在主线程上借用，不持有。
        Some(unsafe { &*ptr.cast::<NSWindow>() })
    }

    /// 网页透明，玻璃铺在网页下面：系统有 `NSGlassEffectView`（macOS 26+）就用它，否则用
    /// Popover 材质的毛玻璃（和托盘面板同一套做法）。
    fn make_glass(mtm: MainThreadMarker) -> Retained<NSView> {
        if AnyClass::get(c"NSGlassEffectView").is_some() {
            let glass = NSGlassEffectView::initWithFrame(mtm.alloc(), NSRect::ZERO);
            glass.setStyle(NSGlassEffectViewStyle::Regular);
            glass.setCornerRadius(RADIUS);
            return Retained::into_super(glass);
        }
        let effect = NSVisualEffectView::initWithFrame(mtm.alloc(), NSRect::ZERO);
        effect.setMaterial(NSVisualEffectMaterial::Popover);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::Active);
        if effect.respondsToSelector(sel!(setCornerRadius:)) {
            // SAFETY: 上面确认过能响应，参数是 CGFloat。
            unsafe {
                let _: () = msg_send![&*effect, setCornerRadius: RADIUS];
            }
        } else {
            effect.setWantsLayer(true);
            // SAFETY: setWantsLayer 之后 layer 是 CALayer；只设圆角和裁切。
            unsafe {
                let layer: *mut AnyObject = msg_send![&*effect, layer];
                if !layer.is_null() {
                    let _: () = msg_send![layer, setCornerRadius: RADIUS];
                    let _: () = msg_send![layer, setMasksToBounds: true];
                }
            }
        }
        Retained::into_super(effect)
    }

    pub fn init(window: &WebviewWindow) {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            GLASS.with(|slot| *slot.borrow_mut() = None);
            // `visible_on_all_workspaces` 不含 FullScreenAuxiliary，切到全屏应用时悬浮窗会留在普通桌面。
            if let Some(ns_window) = ns_window(&target) {
                ns_window.setCollectionBehavior(
                    ns_window.collectionBehavior()
                        | NSWindowCollectionBehavior::FullScreenAuxiliary,
                );
            }
        });
    }

    pub fn after_show(_window: &WebviewWindow) {}

    pub fn on_focus(_window: &WebviewWindow) {}

    pub fn appearance(window: &WebviewWindow, dark: bool) {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Some(window) = ns_window(&target) else {
                return;
            };
            // SAFETY: AppKit 提供的常量，进程存活期间一直有效。
            let name = unsafe {
                if dark {
                    NSAppearanceNameDarkAqua
                } else {
                    NSAppearanceNameAqua
                }
            };
            let appearance = NSAppearance::appearanceNamed(name);
            window.setAppearance(appearance.as_deref());
        });
    }

    /// 窗口改了尺寸或切换卡片/胶囊形态：玻璃跟着铺满内容区并更新圆角。
    pub fn apply(window: &WebviewWindow, width: f64, height: f64, surface: super::SurfaceMode) {
        let radius = match surface {
            super::SurfaceMode::Card => RADIUS,
            super::SurfaceMode::Capsule(_) => (width.min(height) / 2.0).max(RADIUS),
        };
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let Some(ns_window) = ns_window(&target) else {
                return;
            };
            let Some(content) = ns_window.contentView() else {
                return;
            };
            GLASS.with(|slot| {
                let mut glass = slot.borrow_mut();
                if glass.is_none() {
                    let view = make_glass(mtm);
                    // 放在所有子视图（WKWebView）下面
                    content.addSubview_positioned_relativeTo(
                        &view,
                        NSWindowOrderingMode::Below,
                        None,
                    );
                    *glass = Some(view);
                }
                if let Some(view) = glass.as_ref() {
                    let bounds = content.bounds();
                    view.setFrame(NSRect::new(
                        NSPoint::new(0.0, 0.0),
                        NSSize::new(bounds.size.width, bounds.size.height),
                    ));
                    if view.respondsToSelector(sel!(setCornerRadius:)) {
                        // SAFETY: 已确认响应 `setCornerRadius:`，参数类型为 CGFloat。
                        unsafe {
                            let _: () = msg_send![&**view, setCornerRadius: radius];
                        }
                    } else {
                        // SAFETY: 退回 CALayer 圆角更新。
                        unsafe {
                            let layer: *mut AnyObject = msg_send![&**view, layer];
                            if !layer.is_null() {
                                let _: () = msg_send![layer, setCornerRadius: radius];
                                let _: () = msg_send![layer, setMasksToBounds: true];
                            }
                        }
                    }
                }
            });
        });
    }

    pub fn init_tip(window: &WebviewWindow) {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            if let Some(ns_window) = ns_window(&target) {
                ns_window.setCollectionBehavior(
                    ns_window.collectionBehavior()
                        | NSWindowCollectionBehavior::FullScreenAuxiliary,
                );
            }
        });
    }

    pub fn show_tip(
        window: &WebviewWindow,
        seq: u64,
        x: i32,
        y: i32,
        width: f64,
        height: f64,
        _scale: f64,
    ) {
        let state = super::TIP_STATE.lock_recover();
        if !state.visible || state.seq != seq {
            return;
        }
        drop(state);
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
        let _ = window.show();
    }

    pub fn hide_tip(window: &WebviewWindow) {
        let _ = window.hide();
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use tauri::WebviewWindow;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW,
        DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_TEXT_COLOR,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
        DWMWCP_ROUND,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, CreateRoundRectRgn, DeleteObject, SetWindowRgn,
    };
    use windows_sys::Win32::UI::Controls::MARGINS;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, GetWindowLongW, GetWindowRect, SetWindowLongW, SetWindowPos, ShowWindow,
        GWL_EXSTYLE, GWL_STYLE, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE, STYLESTRUCT,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
        SW_HIDE, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_MOUSEACTIVATE, WM_NCACTIVATE, WM_NCDESTROY,
        WM_NCHITTEST, WM_NCPAINT, WM_STYLECHANGING, WS_CAPTION, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_EX_WINDOWEDGE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
        WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    };

    use super::{DockEdge, SurfaceMode};
    use crate::sync_utils::MutexExt;

    const RADIUS: f64 = 8.0;
    /// 悬浮窗专用 Win32 子类 ID（"CSQW"），仅挂在 `quota-widget` 窗口上。
    const CHROME_SUBCLASS_ID: usize = 0x4353_5157;
    /// 自定义穿透 Tip 窗口专用 Win32 子类 ID（"CSQT"）。
    const TIP_SUBCLASS_ID: usize = 0x4353_5154;
    const TIP_EX_STYLES: u32 =
        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED;
    const DWMWA_COLOR_NONE: u32 = 0xffff_fffe;
    const STRIP_STYLES: u32 =
        WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU;
    static ACRYLIC: AtomicBool = AtomicBool::new(false);
    static SURFACE_MODE: Mutex<SurfaceMode> = Mutex::new(SurfaceMode::Card);

    pub fn glass() -> &'static str {
        if ACRYLIC.load(Ordering::Acquire) {
            "acrylic"
        } else {
            "frosted"
        }
    }

    /// 悬浮窗专用 Win32 子类：
    /// - `WM_STYLECHANGING`：拦截 `tao::WindowFlags::apply_diff` 写回的 `WS_CAPTION | WS_SYSMENU`
    ///   并保持 `WS_POPUP`，从根源杜绝右上角关闭按钮 `×` 与非客户区框架回写。
    /// - `WM_NCPAINT`：屏蔽经典非客户区重绘，防止残留白色标题条或标题文字落到 GDI 表面。
    /// - `WM_NCACTIVATE`：按微软文档传入 `lParam = -1` 调用 `DefWindowProcW`，只更新窗口激活状态
    ///   （保证 Windows 11 DWM Acrylic 实时模糊在聚焦/失焦后都保持通透），不绘制顶部 ~22px 白色标题带。
    /// - `WM_ENTERSIZEMOVE` / `WM_EXITSIZEMOVE`：精准感知用户拖拽起止，零延迟完成边缘吸附与拖出还原。
    /// - `WM_NCDESTROY`：窗口销毁前摘除子类并继续交给 tao 清理。
    unsafe extern "system" fn widget_chrome_subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uid_subclass: usize,
        _ref_data: usize,
    ) -> LRESULT {
        match msg {
            WM_STYLECHANGING if lparam != 0 => {
                let ss = &mut *(lparam as *mut STYLESTRUCT);
                if wparam as i32 == GWL_STYLE {
                    ss.styleNew = (ss.styleNew & !STRIP_STYLES) | WS_POPUP;
                } else if wparam as i32 == GWL_EXSTYLE {
                    ss.styleNew &= !WS_EX_WINDOWEDGE;
                }
            }
            WM_NCPAINT => return 0,
            WM_NCACTIVATE => return DefWindowProcW(hwnd, msg, wparam, -1),
            WM_ENTERSIZEMOVE => {
                if let Some(app) = super::SUBCLASS_APP.lock_recover().clone() {
                    super::begin_user_drag(&app);
                }
            }
            WM_EXITSIZEMOVE => {
                let res = DefSubclassProc(hwnd, msg, wparam, lparam);
                if let Some(app) = super::SUBCLASS_APP.lock_recover().clone() {
                    let handle = app.clone();
                    let _ = app.run_on_main_thread(move || {
                        super::finish_user_drag(&handle);
                    });
                }
                return res;
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(widget_chrome_subclass), CHROME_SUBCLASS_ID);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    /// 幂等挂载子类（仅应在窗口所属主线程调用）。
    unsafe fn ensure_chrome_subclass(hwnd: HWND) {
        SetWindowSubclass(hwnd, Some(widget_chrome_subclass), CHROME_SUBCLASS_ID, 0);
    }

    /// 按当前卡片/胶囊形态应用 DWM 材质与圆角：
    /// - 卡片态使用原生 Acrylic（`DWMSBT_TRANSIENTWINDOW`）+ 8px 圆角（`DWMWCP_ROUND`）；
    /// - 胶囊态关闭矩形 DWM 面板（`DWMSBT_NONE` + `DWMWCP_DONOTROUND`），交由 WebView2
    ///   DirectComposition 逐像素透明绘制抗锯齿椭圆与高光边，杜绝四角矩形毛玻璃伪影。
    unsafe fn apply_dwm_surface(hwnd: isize, surface: SurfaceMode) {
        if !ACRYLIC.load(Ordering::Acquire) {
            return;
        }
        let none = DWMWA_COLOR_NONE;
        let (backdrop, corners) = match surface {
            SurfaceMode::Card => (DWMSBT_TRANSIENTWINDOW as u32, DWMWCP_ROUND),
            SurfaceMode::Capsule(_) => (DWMSBT_NONE as u32, DWMWCP_DONOTROUND),
        };
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            &backdrop as *const _ as _,
            std::mem::size_of_val(&backdrop) as u32,
        );
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_BORDER_COLOR as u32,
            &none as *const _ as _,
            std::mem::size_of_val(&none) as u32,
        );
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_CAPTION_COLOR as u32,
            &none as *const _ as _,
            std::mem::size_of_val(&none) as u32,
        );
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_TEXT_COLOR as u32,
            &none as *const _ as _,
            std::mem::size_of_val(&none) as u32,
        );
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &corners as *const _ as _,
            std::mem::size_of_val(&corners) as u32,
        );
    }

    /// 剥离 tao 写回的非客户区标题栏与系统菜单样式并切为 `WS_POPUP`，彻底避免 DWM 在顶部
    /// 绘出白色标题带、标题文字或右上角关闭按钮 `×`。
    /// `force_dwm` 为 `false` 时，若窗口样式已经干净则直接跳过，适合高频焦点事件的轻量守卫。
    /// SAFETY: 调用方必须确保 `hwnd` 属于存活的顶层窗口并在主线程调用。
    unsafe fn strip_non_client_chrome(hwnd: isize, force_dwm: bool) {
        let style = GetWindowLongW(hwnd as _, GWL_STYLE) as u32;
        let stripped = (style & !STRIP_STYLES) | WS_POPUP;
        let ex_style = GetWindowLongW(hwnd as _, GWL_EXSTYLE) as u32;
        let stripped_ex = ex_style & !WS_EX_WINDOWEDGE;
        let dirty = stripped != style || stripped_ex != ex_style;
        if dirty {
            if stripped != style {
                SetWindowLongW(hwnd as _, GWL_STYLE, stripped as i32);
            }
            if stripped_ex != ex_style {
                SetWindowLongW(hwnd as _, GWL_EXSTYLE, stripped_ex as i32);
            }
            SetWindowPos(
                hwnd as _,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        if dirty || force_dwm {
            let surface = *SURFACE_MODE.lock_recover();
            apply_dwm_surface(hwnd, surface);
        }
    }

    pub fn init(window: &WebviewWindow) {
        ACRYLIC.store(false, Ordering::Release);
        *SURFACE_MODE.lock_recover() = SurfaceMode::Card;
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        // SAFETY: HWND 来自存活的 Tauri 窗口；所有 Win32 属性值和结构大小均与系统定义匹配。
        unsafe {
            strip_non_client_chrome(hwnd.0 as isize, false);

            // Windows 11 22H2+：启用真正的桌面级 DWM Acrylic 模糊（CSS backdrop-filter
            // 无法穿透 WebView 模糊桌面背景）。失败（如 Win10）时不扩展 frame，回退圆角裁剪。
            let backdrop = DWMSBT_TRANSIENTWINDOW as u32;
            let backdrop_result = DwmSetWindowAttribute(
                hwnd.0 as _,
                DWMWA_SYSTEMBACKDROP_TYPE as u32,
                &backdrop as *const _ as _,
                std::mem::size_of_val(&backdrop) as u32,
            );
            let acrylic = if backdrop_result >= 0 {
                DwmExtendFrameIntoClientArea(hwnd.0 as _, &margins) >= 0
            } else {
                log::debug!(
                    "[QuotaWidget] 原生 Acrylic 不可用，回退圆角磨砂模式 ({backdrop_result:#x})"
                );
                false
            };
            ACRYLIC.store(acrylic, Ordering::Release);
            strip_non_client_chrome(hwnd.0 as isize, true);
        }
        // 在窗口所属主线程挂载 Win32 子类，确保首次 `show()` 前就能拦截 `WM_STYLECHANGING`
        // 与 `WM_NCACTIVATE` / `WM_NCPAINT` / `WM_ENTERSIZEMOVE` / `WM_EXITSIZEMOVE`。
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Ok(hwnd) = target.hwnd() else {
                return;
            };
            // SAFETY: 主线程上的存活窗口。
            unsafe {
                ensure_chrome_subclass(hwnd.0 as _);
                strip_non_client_chrome(hwnd.0 as isize, true);
            }
        });
    }

    /// `tao::set_visible(true)` 会经 `WindowFlags::apply_diff` 尝试写回 `WS_CAPTION | WS_SYSMENU`，
    /// 在主线程再次确认子类挂载并清理非客户区样式与 DWM 属性。
    pub fn after_show(window: &WebviewWindow) {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Ok(hwnd) = target.hwnd() else {
                return;
            };
            // SAFETY: 主线程上的存活窗口。
            unsafe {
                ensure_chrome_subclass(hwnd.0 as _);
                strip_non_client_chrome(hwnd.0 as isize, true);
            }
        });
    }

    /// 聚焦/失焦时的轻量非客户区样式守卫：样式已干净时不发 DWM/SetWindowPos 调用。
    pub fn on_focus(window: &WebviewWindow) {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Ok(hwnd) = target.hwnd() else {
                return;
            };
            // SAFETY: 主线程上的存活窗口。
            unsafe {
                strip_non_client_chrome(hwnd.0 as isize, false);
            }
        });
    }

    pub fn appearance(window: &WebviewWindow, dark: bool) {
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        let value = i32::from(dark);
        // SAFETY: HWND 在调用期间存活；属性接收一个 BOOL（32 位整数）。
        unsafe {
            DwmSetWindowAttribute(
                hwnd.0 as _,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                &value as *const _ as _,
                std::mem::size_of_val(&value) as u32,
            );
        }
    }

    /// 每次尺寸或卡片/胶囊形态更新时同步非客户区样式、DWM 材质或非 Acrylic 裁剪区域。
    pub fn apply(window: &WebviewWindow, width: f64, height: f64, surface: SurfaceMode) {
        *SURFACE_MODE.lock_recover() = surface;
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Ok(hwnd) = target.hwnd() else {
                return;
            };
            // SAFETY: 主线程上的存活窗口；region 交给系统管理，失败时自行释放。
            unsafe {
                ensure_chrome_subclass(hwnd.0 as _);
                strip_non_client_chrome(hwnd.0 as isize, true);
                if ACRYLIC.load(Ordering::Acquire) {
                    return;
                }
                let mut outer = RECT::default();
                let mut origin = POINT::default();
                if GetWindowRect(hwnd.0 as _, &mut outer) == 0
                    || ClientToScreen(hwnd.0 as _, &mut origin) == 0
                {
                    return;
                }
                let dpi = GetDpiForWindow(hwnd.0 as _);
                let scale = if dpi > 0 { dpi as f64 / 96.0 } else { 1.0 };
                let x = origin.x - outer.left;
                let y = origin.y - outer.top;
                let w = (width * scale).round() as i32;
                let h = (height * scale).round() as i32;
                let region = match surface {
                    SurfaceMode::Card => {
                        let diameter = (RADIUS * 2.0 * scale).round() as i32;
                        CreateRoundRectRgn(x, y, x + w + 1, y + h + 1, diameter, diameter)
                    }
                    SurfaceMode::Capsule(edge) => {
                        // 靠屏边一侧向外延伸圆角半径让系统裁平，桌面侧保留完整半圆弧。
                        let radius = ((width.min(height) / 2.0) * scale).round().max(1.0) as i32;
                        let diameter = radius * 2;
                        match edge {
                            DockEdge::Right => CreateRoundRectRgn(
                                x,
                                y,
                                x + w + radius + 1,
                                y + h + 1,
                                diameter,
                                diameter,
                            ),
                            DockEdge::Left => CreateRoundRectRgn(
                                x - radius,
                                y,
                                x + w + 1,
                                y + h + 1,
                                diameter,
                                diameter,
                            ),
                            DockEdge::Top => CreateRoundRectRgn(
                                x,
                                y - radius,
                                x + w + 1,
                                y + h + 1,
                                diameter,
                                diameter,
                            ),
                        }
                    }
                };
                if !region.is_null() && SetWindowRgn(hwnd.0 as _, region, 1) == 0 {
                    DeleteObject(region);
                }
            }
        });
    }

    /// 穿透式无焦点 Tip 窗口专用子类：屏蔽非客户区、强制鼠标穿透与不抢焦点扩展样式。
    unsafe extern "system" fn tip_chrome_subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uid_subclass: usize,
        _ref_data: usize,
    ) -> LRESULT {
        match msg {
            WM_STYLECHANGING if lparam != 0 => {
                let ss = &mut *(lparam as *mut STYLESTRUCT);
                if wparam as i32 == GWL_STYLE {
                    ss.styleNew = (ss.styleNew & !STRIP_STYLES) | WS_POPUP;
                } else if wparam as i32 == GWL_EXSTYLE {
                    ss.styleNew = (ss.styleNew & !WS_EX_WINDOWEDGE) | TIP_EX_STYLES;
                }
            }
            WM_NCPAINT => return 0,
            WM_NCACTIVATE => return DefWindowProcW(hwnd, msg, wparam, -1),
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_NCHITTEST => return HTTRANSPARENT as LRESULT,
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(tip_chrome_subclass), TIP_SUBCLASS_ID);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    unsafe fn strip_tip_chrome(hwnd: isize) {
        let style = GetWindowLongW(hwnd as _, GWL_STYLE) as u32;
        let stripped = (style & !STRIP_STYLES) | WS_POPUP;
        let ex_style = GetWindowLongW(hwnd as _, GWL_EXSTYLE) as u32;
        let next_ex = (ex_style & !WS_EX_WINDOWEDGE) | TIP_EX_STYLES;
        let dirty = stripped != style || next_ex != ex_style;
        if dirty {
            if stripped != style {
                SetWindowLongW(hwnd as _, GWL_STYLE, stripped as i32);
            }
            if next_ex != ex_style {
                SetWindowLongW(hwnd as _, GWL_EXSTYLE, next_ex as i32);
            }
            SetWindowPos(
                hwnd as _,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        let none = DWMWA_COLOR_NONE;
        let backdrop = DWMSBT_NONE as u32;
        let corners = DWMWCP_DONOTROUND;
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            &backdrop as *const _ as _,
            std::mem::size_of_val(&backdrop) as u32,
        );
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &corners as *const _ as _,
            std::mem::size_of_val(&corners) as u32,
        );
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_BORDER_COLOR as u32,
            &none as *const _ as _,
            std::mem::size_of_val(&none) as u32,
        );
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_CAPTION_COLOR as u32,
            &none as *const _ as _,
            std::mem::size_of_val(&none) as u32,
        );
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_TEXT_COLOR as u32,
            &none as *const _ as _,
            std::mem::size_of_val(&none) as u32,
        );
    }

    pub fn init_tip(window: &WebviewWindow) {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Ok(hwnd) = target.hwnd() else {
                return;
            };
            // SAFETY: 主线程上的存活窗口；`.transparent(true)` 已由 tao 启用透明画布，
            // 这里仅剥离非客户区样式并挂穿透/不抢焦点子类，不再重复调用 DwmExtendFrameIntoClientArea。
            unsafe {
                SetWindowSubclass(hwnd.0 as _, Some(tip_chrome_subclass), TIP_SUBCLASS_ID, 0);
                strip_tip_chrome(hwnd.0 as isize);
            }
        });
    }

    pub fn show_tip(
        window: &WebviewWindow,
        seq: u64,
        x: i32,
        y: i32,
        width: f64,
        height: f64,
        scale: f64,
    ) {
        let phys_w = (width * scale).round().max(1.0) as i32;
        let phys_h = (height * scale).round().max(1.0) as i32;
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            {
                let state = super::TIP_STATE.lock_recover();
                if !state.visible || state.seq != seq {
                    return;
                }
            }
            let Ok(hwnd) = target.hwnd() else {
                return;
            };
            // SAFETY: 主线程上一次性按目标屏物理尺寸与坐标显现（HWND_TOPMOST + SWP_NOACTIVATE），
            // 跨 DPI 显示器移动触发 WM_DPICHANGED 时再按目标物理框校准一次。
            unsafe {
                SetWindowSubclass(hwnd.0 as _, Some(tip_chrome_subclass), TIP_SUBCLASS_ID, 0);
                strip_tip_chrome(hwnd.0 as isize);
                let dpi = GetDpiForWindow(hwnd.0 as _);
                SetWindowPos(
                    hwnd.0 as _,
                    HWND_TOPMOST,
                    x,
                    y,
                    phys_w,
                    phys_h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                if GetDpiForWindow(hwnd.0 as _) != dpi {
                    SetWindowPos(
                        hwnd.0 as _,
                        HWND_TOPMOST,
                        x,
                        y,
                        phys_w,
                        phys_h,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
            }
        });
    }

    /// Windows 上 `show_tip` 直接走 Win32 `SetWindowPos(..., SWP_SHOWWINDOW)`（未改 tao 内部
    /// `WindowFlags::VISIBLE`），因此隐藏也必须对称调用 `ShowWindow(SW_HIDE)`，否则
    /// `window.hide()` 会被 tao 误判为「本来就隐藏」而直接跳过。
    pub fn hide_tip(window: &WebviewWindow) {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            if super::TIP_STATE.lock_recover().visible {
                return;
            }
            let Ok(hwnd) = target.hwnd() else {
                return;
            };
            // SAFETY: 主线程上的存活窗口。
            unsafe {
                ShowWindow(hwnd.0 as _, SW_HIDE);
            }
        });
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use tauri::WebviewWindow;

    pub fn glass() -> &'static str {
        "frosted"
    }

    pub fn init(_window: &WebviewWindow) {}

    pub fn after_show(_window: &WebviewWindow) {}

    pub fn on_focus(_window: &WebviewWindow) {}

    pub fn appearance(_window: &WebviewWindow, _dark: bool) {}

    pub fn apply(_window: &WebviewWindow, _width: f64, _height: f64, _surface: super::SurfaceMode) {
    }

    pub fn init_tip(_window: &WebviewWindow) {}

    pub fn show_tip(
        window: &WebviewWindow,
        seq: u64,
        x: i32,
        y: i32,
        width: f64,
        height: f64,
        _scale: f64,
    ) {
        let state = super::TIP_STATE.lock_recover();
        if !state.visible || state.seq != seq {
            return;
        }
        drop(state);
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
        let _ = window.show();
    }

    pub fn hide_tip(window: &WebviewWindow) {
        let _ = window.hide();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        cached_agy_quota_if_fresh, clamp_to_monitor, default_position, detect_dock_edge,
        docked_frame, is_outer_edge, is_pulled_past_undock, local_today_range_secs,
        nearest_outer_edge, nudge_y_within_monitor, peeking_frame, pill_size, resolve_position,
        resolve_saved_dock, tip_frame, undock_frame, DockEdge, MonitorWorkArea, TipPlacement,
        WidgetDock, AGY_REFRESH_DEBOUNCE, UNDOCK_THRESHOLD_PX,
    };
    use crate::app_config::AppType;
    use crate::services::subscription::{CredentialStatus, SubscriptionQuota};
    use crate::services::usage_cache::UsageCache;

    const PRIMARY_1080P: MonitorWorkArea = MonitorWorkArea {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1032,
        scale: 1.0,
    };

    #[cfg(target_os = "windows")]
    #[tauri::command]
    fn quota_preview_report(body: String) {
        println!("[quota-preview-body] {body}");
    }

    /// Opt-in renderer/material smoke test. Uses a different app identifier and synthetic data,
    /// never calls the real application setup, account queries, or installed singleton.
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires the renderer on port 3001 and an interactive Windows desktop"]
    fn native_visual_smoke() {
        use crate::sync_utils::MutexExt;
        use tauri::Manager;
        let mut context = tauri::generate_context!();
        context.config_mut().identifier = "com.ccswitch.quota-visual-check".into();
        context.config_mut().app.windows.clear();
        context.config_mut().build.dev_url = Some("http://127.0.0.1:3001".parse().unwrap());
        tauri::Builder::default()
            .any_thread()
            .invoke_handler(tauri::generate_handler![
                super::quota_widget_bootstrap,
                super::quota_widget_ready,
                super::quota_widget_layout,
                super::quota_widget_appearance,
                super::quota_widget_set_always_on_top,
                super::quota_widget_set_locked,
                super::quota_widget_dock,
                super::quota_widget_undock,
                super::quota_widget_peek,
                super::quota_widget_collapse_peek,
                super::quota_widget_reset_position,
                quota_preview_report,
            ])
            .setup(|app| {
                let background = concat!(
                    "http://127.0.0.1:3001/@fs/",
                    env!("CARGO_MANIFEST_DIR"),
                    "/../tests/fixtures/quotaWidgetBackdrop.html"
                );
                tauri::WebviewWindowBuilder::new(
                    app,
                    "quota-visual-background",
                    tauri::WebviewUrl::External(background.parse()?),
                )
                .title("Quota visual backdrop")
                .position(190.0, 190.0)
                .inner_size(400.0, 260.0)
                .decorations(false)
                .build()?;
                let window = tauri::WebviewWindowBuilder::new(
                    app,
                    super::WIDGET_LABEL,
                    tauri::WebviewUrl::App("quota-widget.html".into()),
                )
                .title("CC Switch quota visual check")
                .inner_size(super::DEFAULT_WIDTH, 140.0)
                .position(220.0, 220.0)
                .transparent(true)
                .background_color(tauri::window::Color(0, 0, 0, 0))
                .decorations(false)
                .shadow(false)
                .resizable(false)
                .maximizable(false)
                .minimizable(false)
                .visible(false)
                .always_on_top(true)
                .initialization_script(include_str!("../../tests/fixtures/quotaWidgetPreview.js"))
                .build()?;
                super::PENDING_REVEAL.store(true, std::sync::atomic::Ordering::Release);
                *super::APPLIED_FRAME.lock_recover() = None;
                super::platform::init(&window);
                println!("[quota-preview-hwnd] {}", window.hwnd()?.0 as usize);
                println!("[quota-preview-ready]");
                window.eval("setTimeout(() => window.__TAURI_INTERNALS__.invoke('quota_preview_report', {body: document.body.innerText}), 5000)")?;
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(18)).await;
                    if let Some(window) = handle.get_webview_window(super::WIDGET_LABEL) {
                        println!(
                            "[quota-preview] glass={} size={:?}",
                            super::platform::glass(),
                            window.inner_size()
                        );
                    }
                    handle.exit(0);
                });
                Ok(())
            })
            .build(context)
            .unwrap()
            .run_return(|_, _| {});
    }

    #[test]
    fn default_position_places_widget_in_primary_top_right_work_area() {
        let pos = default_position(Some(PRIMARY_1080P), &[PRIMARY_1080P], 252.0, 120.0);
        // 1920 - 252 - 16 = 1652, y = 0 + 16 = 16
        assert_eq!(pos, Some((1652, 16)));
    }

    #[test]
    fn position_off_desktop_or_in_mismatched_monitor_dead_zone_falls_back_to_default() {
        let left_primary = MonitorWorkArea {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1400,
            scale: 1.0,
        };
        let right_lower = MonitorWorkArea {
            left: 2560,
            top: 360,
            right: 4480,
            bottom: 1400,
            scale: 1.0,
        };
        let monitors = [left_primary, right_lower];
        let fallback = default_position(Some(left_primary), &monitors, 252.0, 100.0);

        // 严重越界 & Windows 最小化哨兵坐标 (-32000, -32000) 都回到默认位置
        assert_eq!(
            resolve_position(
                Some((-32000, -32000)),
                252.0,
                100.0,
                &monitors,
                Some(left_primary)
            ),
            fallback
        );
        // 右屏上方的死区空洞 (3000, 40) 不属于任何一块显示器，不再误放行
        assert_eq!(
            resolve_position(
                Some((3000, 40)),
                252.0,
                100.0,
                &monitors,
                Some(left_primary)
            ),
            fallback
        );
        // 负坐标副屏上的合法位置保留
        let neg_left = MonitorWorkArea {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
            scale: 1.0,
        };
        assert_eq!(
            resolve_position(
                Some((-1900, 100)),
                252.0,
                100.0,
                &[neg_left, PRIMARY_1080P],
                Some(PRIMARY_1080P),
            ),
            Some((-1900, 100))
        );
    }

    #[test]
    fn barely_visible_position_respects_dpi_scale_and_window_width() {
        // 1x 屏：右边只露出 40px -> 拉回到至少露出 96px
        assert_eq!(
            clamp_to_monitor(1880, 200, 252.0, 100.0, PRIMARY_1080P),
            (1824, 200)
        );
        // 顶部越界 -> 拉回工作区顶边；底部至少露出 32px
        assert_eq!(
            clamp_to_monitor(100, -10, 252.0, 100.0, PRIMARY_1080P),
            (100, 0)
        );
        assert_eq!(
            clamp_to_monitor(100, 1020, 252.0, 100.0, PRIMARY_1080P),
            (100, 1000)
        );

        // 2x 高 DPI 屏：4K 物理工作区，至少露出 96*2 = 192px，窗口物理宽 504px
        let hidpi = MonitorWorkArea {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2080,
            scale: 2.0,
        };
        assert_eq!(
            clamp_to_monitor(3750, 200, 252.0, 100.0, hidpi),
            (3648, 200)
        );
        // 窄窗口 180px（物理 360px）左拖极限：- (360 - 192) = -168，不会整块消失在屏外
        assert_eq!(
            clamp_to_monitor(-300, 200, 180.0, 100.0, hidpi),
            (-168, 200)
        );
    }

    #[test]
    fn bottom_edge_nudge_pulls_window_up_when_height_overflows_work_area() {
        // 未越过工作区底部：保持不动
        assert_eq!(nudge_y_within_monitor(700, 240.0, PRIMARY_1080P), None);
        assert_eq!(nudge_y_within_monitor(792, 240.0, PRIMARY_1080P), None);

        // 展开详情或右键菜单后越过任务栏顶边（1032）：向上推到 1032 - 240 = 792
        assert_eq!(nudge_y_within_monitor(850, 240.0, PRIMARY_1080P), Some(792));

        // 2x HiDPI 屏：物理高度 200 * 2 = 400，1800 + 400 > 2080 -> 2080 - 400 = 1680
        let hidpi = MonitorWorkArea {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2080,
            scale: 2.0,
        };
        assert_eq!(nudge_y_within_monitor(1800, 200.0, hidpi), Some(1680));

        // 上方负坐标副屏：-200 + 200 = 0 > -48 -> -48 - 200 = -248
        let upper = MonitorWorkArea {
            left: 0,
            top: -1080,
            right: 1920,
            bottom: -48,
            scale: 1.0,
        };
        assert_eq!(nudge_y_within_monitor(-200, 200.0, upper), Some(-248));

        // 极矮工作区：窗口比工作区还高时最多顶到 work_area.top，不推到屏幕外
        let short = MonitorWorkArea {
            left: 0,
            top: 40,
            right: 1280,
            bottom: 300,
            scale: 1.0,
        };
        assert_eq!(nudge_y_within_monitor(80, 320.0, short), Some(40));
        assert_eq!(nudge_y_within_monitor(40, 320.0, short), None);
    }

    #[test]
    fn agy_quota_cache_debounce_respects_ttl_and_force() {
        let cache = UsageCache::new();
        let agy_quota = SubscriptionQuota {
            tool: "agy".to_string(),
            credential_status: CredentialStatus::Valid,
            credential_message: None,
            success: true,
            tiers: vec![],
            extra_usage: None,
            reset_credits: None,
            credits_balance: None,
            plan_name: Some("Pro".to_string()),
            error: None,
            queried_at: Some(1_700_000_000_000),
        };
        let t0 = Instant::now();

        // 缓存为空时即使在 10 秒防抖窗口内也返回 None（触发实查）
        assert!(
            cached_agy_quota_if_fresh(&cache, Some(t0), t0 + Duration::from_secs(2), false)
                .is_none()
        );

        cache.put_subscription(AppType::Agy, agy_quota);

        // 10 秒内非强制请求直接命中缓存
        let hit = cached_agy_quota_if_fresh(&cache, Some(t0), t0 + Duration::from_secs(5), false)
            .expect("within debounce window should return cached AGY quota");
        assert_eq!(hit.tool, "agy");
        assert_eq!(hit.plan_name.as_deref(), Some("Pro"));

        // 强制刷新绕过缓存
        assert!(
            cached_agy_quota_if_fresh(&cache, Some(t0), t0 + Duration::from_secs(1), true)
                .is_none()
        );

        // 满 10 秒后过期，绕过缓存
        assert!(
            cached_agy_quota_if_fresh(&cache, Some(t0), t0 + AGY_REFRESH_DEBOUNCE, false).is_none()
        );

        // 从未刷新过（last_refresh = None）不走防抖
        assert!(cached_agy_quota_if_fresh(&cache, None, t0, false).is_none());
    }

    #[test]
    fn outer_edge_detection_excludes_shared_multi_monitor_seam() {
        let left_screen = PRIMARY_1080P;
        let right_screen = MonitorWorkArea {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1032,
            scale: 1.0,
        };
        let monitors = [left_screen, right_screen];

        // 左屏右侧与右屏左侧拼接，都不是外边缘，跨屏拖动不会误吸附
        assert!(!is_outer_edge(
            DockEdge::Right,
            left_screen,
            100,
            220,
            &monitors
        ));
        assert!(!is_outer_edge(
            DockEdge::Left,
            right_screen,
            100,
            220,
            &monitors
        ));
        assert!(is_outer_edge(
            DockEdge::Left,
            left_screen,
            100,
            220,
            &monitors
        ));
        assert!(is_outer_edge(
            DockEdge::Right,
            right_screen,
            100,
            220,
            &monitors
        ));
        assert!(is_outer_edge(
            DockEdge::Top,
            left_screen,
            200,
            496,
            &monitors
        ));

        // 把卡片推到左屏右边界（接缝处）：不触发吸附
        assert_eq!(detect_dock_edge(1624, 200, 296.0, 120.0, &monitors), None);
        // 推到右屏外右边缘：触发 Right 吸附
        assert_eq!(
            detect_dock_edge(3542, 200, 296.0, 120.0, &monitors).map(|(e, _)| e),
            Some(DockEdge::Right)
        );
        // 正常角落留 16px 边距摆放：不触发吸附
        assert_eq!(detect_dock_edge(16, 16, 296.0, 120.0, &monitors), None);
        // 推入左屏外左边缘 <= 4px：触发 Left 吸附
        assert_eq!(
            detect_dock_edge(2, 200, 296.0, 120.0, &monitors).map(|(e, _)| e),
            Some(DockEdge::Left)
        );
        // 推入顶部外边缘：触发 Top 吸附
        assert_eq!(
            detect_dock_edge(600, 3, 296.0, 120.0, &monitors).map(|(e, _)| e),
            Some(DockEdge::Top)
        );
    }

    #[test]
    fn dock_peek_and_undock_frames_align_flush_and_stay_inside_work_area() {
        // 卡片中心在 y=260 处靠右吸附：胶囊 (20x108) 应严丝合缝贴右侧并垂直居中
        let (dock, pw, ph) = docked_frame(DockEdge::Right, 1772, 260, PRIMARY_1080P);
        assert_eq!((pw, ph), pill_size(DockEdge::Right));
        assert_eq!(
            dock,
            WidgetDock {
                edge: DockEdge::Right,
                x: 1920 - 20,
                y: 260 - 54,
            }
        );

        // 胶囊沿右侧微调 14px 不应触发脱离；拖离 44px (> 36px) 触发脱离
        assert!(!is_pulled_past_undock(
            1886,
            206,
            pw,
            ph,
            DockEdge::Right,
            PRIMARY_1080P,
            UNDOCK_THRESHOLD_PX,
        ));
        assert!(is_pulled_past_undock(
            1856,
            206,
            pw,
            ph,
            DockEdge::Right,
            PRIMARY_1080P,
            UNDOCK_THRESHOLD_PX,
        ));

        // 单击胶囊原地预览：紧贴右侧留 6px 间距并垂直居中于胶囊
        let peek_pos = peeking_frame(dock, 268.0, 140.0, PRIMARY_1080P);
        assert_eq!(peek_pos, (1920 - 268 - 6, 260 - 70));

        // 拖出还原为自由卡片：落点偏内时直接居中于胶囊落点（1700 + 10 - 134 = 1576）
        let card_pos = undock_frame(
            1700,
            206,
            DockEdge::Right,
            268.0,
            140.0,
            &[PRIMARY_1080P],
            Some(PRIMARY_1080P),
        );
        assert_eq!(card_pos, Some((1576, 190)));
        // 落点靠右边界时夹紧在工作区内并至少留 16px 边距，避免立刻再次贴边
        let clamped_pos = undock_frame(
            1830,
            206,
            DockEdge::Right,
            268.0,
            140.0,
            &[PRIMARY_1080P],
            Some(PRIMARY_1080P),
        );
        assert_eq!(clamped_pos, Some((1920 - 268 - 16, 190)));

        // 顶部灵动岛胶囊 (108x20) 停靠与预览
        let (top_dock, tw, th) = docked_frame(DockEdge::Top, 960, 40, PRIMARY_1080P);
        assert_eq!((tw, th), pill_size(DockEdge::Top));
        assert_eq!(
            top_dock,
            WidgetDock {
                edge: DockEdge::Top,
                x: 960 - 54,
                y: 0,
            }
        );
        assert_eq!(
            peeking_frame(top_dock, 268.0, 120.0, PRIMARY_1080P),
            (960 - 134, 6)
        );
    }

    #[test]
    fn saved_dock_falls_back_cleanly_when_monitor_layout_changes() {
        let left_screen = PRIMARY_1080P;
        let right_screen = MonitorWorkArea {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1032,
            scale: 1.0,
        };
        // 曾经在单屏右侧停靠，后来右边新接了副屏 -> 原右侧不再是外边缘，自动退回自由悬浮
        let saved = WidgetDock {
            edge: DockEdge::Right,
            x: 1900,
            y: 220,
        };
        assert!(
            resolve_saved_dock(saved, &[left_screen, right_screen], Some(left_screen)).is_none()
        );

        // 副屏被拔掉后，保存在副屏右侧的胶囊优雅退回主屏右侧同高度
        let on_unplugged = WidgetDock {
            edge: DockEdge::Right,
            x: 3820,
            y: 300,
        };
        let (resolved, mon) = resolve_saved_dock(on_unplugged, &[left_screen], Some(left_screen))
            .expect("should fall back to primary right outer edge");
        assert_eq!(mon, left_screen);
        assert_eq!(resolved.edge, DockEdge::Right);
        assert_eq!(resolved.x, 1920 - 20);

        // 三屏居中屏左右均为内接缝时，右键「贴边收起」自动选择顶部外边缘
        let far_left = MonitorWorkArea {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1032,
            scale: 1.0,
        };
        let nearest = nearest_outer_edge(
            800,
            200,
            268.0,
            120.0,
            &[far_left, left_screen, right_screen],
            Some(left_screen),
        );
        assert_eq!(nearest.map(|(e, _)| e), Some(DockEdge::Top));
    }

    #[test]
    fn tip_frame_positions_relative_to_docked_capsule_and_floating_card() {
        // 顶部胶囊：Tip 居中于胶囊下方，gap=2px
        let top_anchor = (906, 0, 1014, 20);
        assert_eq!(
            tip_frame(
                top_anchor,
                TipPlacement::Auto,
                Some(DockEdge::Top),
                228.0,
                120.0,
                PRIMARY_1080P,
            ),
            (960 - 114, 22)
        );
        // 顶部胶囊贴近右缘：Tip 夹紧在工作区右边距 4px 内
        let top_right_anchor = (1804, 0, 1912, 20);
        assert_eq!(
            tip_frame(
                top_right_anchor,
                TipPlacement::Auto,
                Some(DockEdge::Top),
                228.0,
                120.0,
                PRIMARY_1080P,
            ),
            (1920 - 228 - 4, 22)
        );
        // 右侧胶囊：Tip 落在左侧并垂直居中
        let right_anchor = (1900, 200, 1920, 308);
        assert_eq!(
            tip_frame(
                right_anchor,
                TipPlacement::Auto,
                Some(DockEdge::Right),
                228.0,
                120.0,
                PRIMARY_1080P,
            ),
            (1900 - 2 - 228, 254 - 60)
        );
        // 左侧胶囊：Tip 落在右侧并垂直居中
        let left_anchor = (0, 200, 20, 308);
        assert_eq!(
            tip_frame(
                left_anchor,
                TipPlacement::Auto,
                Some(DockEdge::Left),
                228.0,
                120.0,
                PRIMARY_1080P,
            ),
            (22, 254 - 60)
        );
        // 自由悬浮卡片在右半屏：自动向左弹出
        let float_right = (1600, 80, 1868, 120);
        assert_eq!(
            tip_frame(
                float_right,
                TipPlacement::Auto,
                None,
                228.0,
                100.0,
                PRIMARY_1080P,
            ),
            (1600 - 2 - 228, 100 - 50)
        );
        // 自由悬浮卡片在左半屏：自动向右弹出
        let float_left = (20, 80, 288, 120);
        assert_eq!(
            tip_frame(
                float_left,
                TipPlacement::Auto,
                None,
                228.0,
                100.0,
                PRIMARY_1080P,
            ),
            (290, 100 - 50)
        );
        // 贴近底部且指定 Below 时：自动翻到上方
        let bottom_anchor = (600, 960, 868, 1000);
        assert_eq!(
            tip_frame(
                bottom_anchor,
                TipPlacement::Below,
                None,
                228.0,
                100.0,
                PRIMARY_1080P,
            ),
            (734 - 114, 960 - 2 - 100)
        );
    }

    #[test]
    fn local_today_range_starts_at_or_before_now() {
        let (start, end) = local_today_range_secs();
        assert!(start <= end);
        assert!(end - start <= 90_000);
    }

    #[test]
    fn tip_state_rejects_out_of_order_client_seq() {
        let mut state = super::TipRuntimeState::initial();
        let anchor = (894, 0, 1026, 26);

        // 同步 tipHide(11) 先于异步 tipShow(10) 到达：乱序旧 tipShow 必须被丢弃
        assert!(state.apply_hide_request(Some(11)));
        assert!(!state.visible);
        assert!(state
            .apply_show_request(
                Some(10),
                serde_json::json!({ "kind": "capsule" }),
                anchor,
                TipPlacement::Auto,
                Some(DockEdge::Top),
            )
            .is_none());
        assert!(!state.visible);

        // 新的 tipShow(12) 正常生效；旧的 tipHide(9) 不得误关新 Tip
        let packet = state
            .apply_show_request(
                Some(12),
                serde_json::json!({ "kind": "capsule" }),
                anchor,
                TipPlacement::Auto,
                Some(DockEdge::Top),
            )
            .expect("newer client_seq must be accepted");
        assert!(state.visible);
        assert_eq!(state.seq, packet.seq);
        assert!(!state.apply_hide_request(Some(9)));
        assert!(state.visible);

        // 后端主动隐藏（无 client_seq，如点击展开 / 拖动 / 光标移出兜底）始终生效
        assert!(state.apply_hide_request(None));
        assert!(!state.visible);
        assert!(state.packet.is_none());
    }

    #[test]
    fn window_creating_commands_must_be_async() {
        // 编译期回归守卫：Windows 上在同步命令里调用 WebviewWindowBuilder::build() 会触发
        // WebView2 主线程死锁，此处强制验证所有会建窗的命令保持为 async fn。
        fn assert_returns_future<F, Fut>(_f: F)
        where
            Fut: std::future::Future,
        {
        }
        fn assert_tip_show_is_async<F, Fut>(f: F)
        where
            F: Fn(
                tauri::AppHandle,
                serde_json::Value,
                Option<super::TipAnchor>,
                Option<TipPlacement>,
                Option<u64>,
            ) -> Fut,
            Fut: std::future::Future<Output = ()>,
        {
            assert_returns_future::<F, Fut>(f);
        }
        fn assert_set_enabled_is_async<F, Fut>(f: F)
        where
            F: Fn(tauri::AppHandle, bool) -> Fut,
            Fut: std::future::Future<Output = Result<(), String>>,
        {
            assert_returns_future::<F, Fut>(f);
        }
        fn assert_hide_is_async<F, Fut>(f: F)
        where
            F: Fn(tauri::AppHandle) -> Fut,
            Fut: std::future::Future<Output = ()>,
        {
            assert_returns_future::<F, Fut>(f);
        }

        assert_tip_show_is_async(super::quota_widget_tip_show);
        assert_set_enabled_is_async(super::quota_widget_set_enabled);
        assert_hide_is_async(super::quota_widget_hide);
    }
}
