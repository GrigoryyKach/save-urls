// AppKit status items and Carbon hotkeys must stay on the main queue.
thread_local! {
    static TICK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

fn mac_start(mut refresh: impl FnMut() + 'static) {
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::{Code, HotKey, Modifiers}};
    use tray_icon::{TrayIconEvent, MouseButton, MouseButtonState};
    TRAY_OK.store(true, Ordering::SeqCst);
    TrayIconEvent::set_event_handler(Some(|event| {
        if matches!(event, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) {
            let click = hub().store.lock().unwrap().lib.settings.click;
            match click {
                store::ClickAction::Save => { std::thread::spawn(|| save_from_clipboard(true)); }
                store::ClickAction::Open => hub().send(Event::Show),
            }
        }
    }));
    let manager = GlobalHotKeyManager::new().ok();
    let key = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyS);
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        if e.id == key.id() && e.state == HotKeyState::Pressed {
            std::thread::spawn(|| save_from_clipboard(false));
        }
    }));
    let mut previous = None;
    TICK.with(|slot| *slot.borrow_mut() = Some(Box::new(move || {
        refresh();
        let want = hub().store.lock().unwrap().lib.settings.hotkey;
        if previous != Some(want) {
            let ok = if want { manager.as_ref().is_some_and(|m| m.register(key).is_ok()) }
                else { if let Some(m) = &manager { let _ = m.unregister(key); } true };
            HOTKEY_OK.store(ok, Ordering::SeqCst);
            previous = Some(want);
            hub().ctx.request_repaint();
        }
    })));
    std::thread::spawn(|| loop {
        dispatch2::DispatchQueue::main().exec_async(|| TICK.with(|slot| {
            if let Some(f) = slot.borrow_mut().as_mut() { f(); }
        }));
        std::thread::sleep(Duration::from_millis(700));
    });
}

fn autostart_file() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join("Library/LaunchAgents/local.save-urls.plist"))
}
pub fn autostart_enabled() -> bool { autostart_file().is_some_and(|p| p.is_file()) }
pub fn set_autostart(on: bool) -> bool {
    let Some(path) = autostart_file() else { return false };
    if !on { return !path.exists() || std::fs::remove_file(path).is_ok(); }
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = exe.to_string_lossy().replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;");
    let xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>Label</key><string>local.save-urls</string>
<key>ProgramArguments</key><array><string>{exe}</string><string>--background</string></array>
<key>RunAtLoad</key><true/></dict></plist>"#);
    std::fs::create_dir_all(path.parent().unwrap()).is_ok() && std::fs::write(path, xml).is_ok()
}
