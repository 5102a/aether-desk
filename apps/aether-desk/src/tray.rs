//! Native Windows system tray / macOS menu bar status item (`tray-icon`) keeping AetherDesk
//! alive silently in the background with quick Show / Toggle Host / Quit controls.

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use winit::event_loop::EventLoopProxy;

use crate::backend::AppEvent;

pub const MENU_SHOW: &str = "aether_tray_show";
pub const MENU_TOGGLE_HOST: &str = "aether_tray_toggle_host";
pub const MENU_QUIT: &str = "aether_tray_quit";

pub struct DesktopTray {
    _tray: TrayIcon,
}

/// Register global tray & menu callbacks that wake `winit`'s `EventLoop` immediately.
pub fn install_event_handlers(proxy: EventLoopProxy<AppEvent>) {
    let proxy_icon = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| match ev {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
        | TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } => {
            let _ = proxy_icon.send_event(AppEvent::TrayShowWindow);
        }
        _ => {}
    }));

    MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
        let _ = proxy.send_event(AppEvent::TrayMenuAction(ev.id.0));
    }));
}

impl DesktopTray {
    /// Must be called on the main UI thread AFTER `winit`'s event loop has entered `resumed`.
    pub fn create() -> anyhow::Result<Self> {
        let menu = Menu::new();
        let show_item =
            MenuItem::with_id(MenuId::new(MENU_SHOW), "显示 AetherDesk 主窗口", true, None);
        let toggle_host = MenuItem::with_id(
            MenuId::new(MENU_TOGGLE_HOST),
            "启动 / 停止被控服务",
            true,
            None,
        );
        let sep = PredefinedMenuItem::separator();
        let quit_item = MenuItem::with_id(MenuId::new(MENU_QUIT), "退出 AetherDesk", true, None);

        menu.append(&show_item)?;
        menu.append(&toggle_host)?;
        menu.append(&sep)?;
        menu.append(&quit_item)?;

        let icon = build_tray_badge_icon()?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("AetherDesk — 超低延迟远程桌面")
            .with_icon(icon)
            .build()?;

        Ok(Self { _tray: tray })
    }
}

/// Decode the official embedded AetherDesk Brand Logo PNG for the native system tray icon.
fn build_tray_badge_icon() -> anyhow::Result<Icon> {
    const LOGO_PNG: &[u8] = include_bytes!("../assets/aether-logo-256.png");
    let img = image::load_from_memory(LOGO_PNG)?
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (w, h) = img.dimensions();
    Ok(Icon::from_rgba(img.into_raw(), w, h)?)
}
