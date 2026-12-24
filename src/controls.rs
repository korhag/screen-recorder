use crate::{Event, Notify};
use eframe::egui;
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};

pub fn icon() -> egui::IconData {
    let mut rgba = Vec::new();
    for y in 0..64 {
        for x in 0..64 {
            let d = ((x as f32 - 31.5).powi(2) + (y as f32 - 31.5).powi(2)).sqrt();
            rgba.extend_from_slice(if d > 31. {
                &[0, 0, 0, 0]
            } else if !(17.0..=26.0).contains(&d) {
                &[238, 58, 77, 255]
            } else {
                &[255, 255, 255, 255]
            });
        }
    }
    egui::IconData {
        rgba,
        width: 64,
        height: 64,
    }
}
#[cfg_attr(test, derive(Default))]
pub struct Controls {
    _manager: Option<GlobalHotKeyManager>,
    pub select: bool,
    pub stop: bool,
    #[cfg(not(target_os = "linux"))]
    tray: Option<tray_icon::TrayIcon>,
}
impl Controls {
    pub fn new(notify: Notify) -> Self {
        let manager = GlobalHotKeyManager::new().ok();
        let mods = if cfg!(target_os = "macos") {
            Modifiers::META
        } else {
            Modifiers::CONTROL
        } | Modifiers::SHIFT;
        let pick = HotKey::new(Some(mods), Code::F9);
        let finish = HotKey::new(Some(mods), Code::F10);
        let mut select = false;
        let mut stop = false;
        if let Some(m) = manager.as_ref() {
            select = !cfg!(target_os = "linux") && m.register(pick).is_ok();
            stop = m.register(finish).is_ok();
        }
        let tx = notify.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state == HotKeyState::Pressed {
                if e.id == finish.id() {
                    tx.send(Event::Stop)
                }
                if e.id == pick.id() {
                    tx.send(Event::Active)
                }
            }
        }));
        #[cfg(not(target_os = "linux"))]
        tray_icon::menu::MenuEvent::set_event_handler(Some(
            move |_: tray_icon::menu::MenuEvent| {
                notify.send(Event::Stop);
            },
        ));
        Self {
            _manager: manager,
            select,
            stop,
            #[cfg(not(target_os = "linux"))]
            tray: None,
        }
    }
    pub fn status(&mut self, title: Option<&str>) {
        #[cfg(not(target_os = "linux"))]
        {
            use tray_icon::{
                menu::{Menu, MenuItem},
                Icon, TrayIconBuilder,
            };
            if let Some(t) = title {
                if self.tray.is_none() {
                    let menu = Menu::new();
                    let _ = menu.append(&MenuItem::new("Stop recording", true, None));
                    let logo = icon();
                    if let Ok(i) = Icon::from_rgba(logo.rgba, 64, 64) {
                        self.tray = TrayIconBuilder::new()
                            .with_tooltip(t)
                            .with_icon(i)
                            .with_menu(Box::new(menu))
                            .build()
                            .ok();
                    }
                } else if let Some(tray) = &self.tray {
                    let _ = tray.set_tooltip(Some(t));
                }
            } else {
                self.tray = None
            }
        }
        #[cfg(target_os = "linux")]
        let _ = title;
    }
}
pub fn shortcut(number: u8) -> String {
    format!(
        "{} + Shift + F{}",
        if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        },
        number
    )
}
