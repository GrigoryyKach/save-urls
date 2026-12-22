//! A short-lived window in the same executable. Hidden eframe roots run logic
//! only, so creating a child viewport there would not work in tray mode.
//! Only the parent owns the library. Pass display data over pipes, never argv.
use crate::{
    app,
    i18n::Lang,
    kit,
    store::{FolderId, Store},
    strings,
    theme::{self, Btn, Pal, ThemeMode},
    win,
};
use eframe::egui::{self, RichText, ViewportCommand};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

static GENERATION: AtomicU64 = AtomicU64::new(0);
pub fn cancel() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

pub fn settings(ui: &mut egui::Ui, p: &Pal, enabled: &mut bool) -> bool {
    let l = strings::lang();
    let changed = kit::switch_row(
        ui,
        p,
        l.pick(
            "Offer to save copied links",
            "Предлагать сохранение скопированных ссылок",
            "Пропонувати зберегти скопійовані посилання",
        ),
        l.pick(
            "Show a small window for 5 seconds, even in the background.",
            "Показывать окно на 5 секунд, даже когда приложение в фоне.",
            "Показувати вікно на 5 секунд, навіть коли застосунок у фоні.",
        ),
        enabled,
    );
    if changed {
        cancel();
    }
    changed
}

#[derive(Serialize, Deserialize)]
struct Offer {
    preview: String,
    lang: String,
    theme: ThemeMode,
    folders: Vec<(FolderId, String)>,
    selected: Option<FolderId>,
}

fn eligible(st: &Store, url: &str) -> bool {
    st.lib.settings.offer_save && !url.is_empty() && st.find_url(url).is_none()
}

fn draft(st: &Store, url: &str, folder: Option<FolderId>) -> Option<win::Event> {
    if !eligible(st, url) || folder.is_some_and(|id| st.folder(id).is_none()) {
        return None;
    }
    Some(win::Event::Draft(url.to_owned(), folder))
}

pub fn changed(h: &std::sync::Arc<win::Hub>) {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let Some(url) = h.clip_url.lock().unwrap().clone() else {
        return;
    };
    let (offer, mut revision) = {
        let st = h.store.lock().unwrap();
        if !eligible(&st, &url) {
            return;
        }
        (
            Offer {
                preview: win::ellipsize(&crate::urlx::pretty(&url), 100),
                lang: strings::lang().code().into(),
                theme: st.lib.settings.theme,
                folders: st.folder_list(),
                selected: st.lib.settings.default_folder,
            },
            st.rev,
        )
    };
    let h = h.clone();
    std::thread::spawn(move || {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let Ok(mut child) = Command::new(exe)
            .arg("--clipboard-offer")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
        else {
            return;
        };
        let sent = serde_json::to_writer(child.stdin.take().unwrap(), &offer).is_ok();
        loop {
            // A tray save, hotkey or editor may have added this link meanwhile.
            let obsolete = {
                let st = h.store.lock().unwrap();
                let changed = st.rev != revision;
                revision = st.rev;
                !st.lib.settings.offer_save || (changed && st.find_url(&url).is_some())
            };
            if !sent || GENERATION.load(Ordering::SeqCst) != generation || obsolete {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                _ => return,
            }
        }
        let mut reply = String::new();
        if child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut reply)
            .is_err()
        {
            return;
        }
        let Ok(folder) = serde_json::from_str::<Option<FolderId>>(&reply) else {
            return;
        };
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let event = draft(&h.store.lock().unwrap(), &url, folder);
        if let Some(event) = event {
            h.send(event);
        }
    });
}

const WIDTH: f32 = 384.;
const HEIGHT: f32 = 128.;
struct Window {
    offer: Offer,
    last: Instant,
    positioned: bool,
    done: bool,
}
pub fn run() -> eframe::Result<()> {
    let Ok(offer) = serde_json::from_reader::<_, Offer>(std::io::stdin().lock()) else {
        return Ok(());
    };
    strings::set_lang(Lang::from_code(&offer.lang).unwrap_or(Lang::En));
    let viewport = egui::ViewportBuilder::default()
        .with_title("Save URLs")
        .with_inner_size([WIDTH, HEIGHT])
        .with_active(false)
        .with_always_on_top()
        .with_decorations(false)
        .with_taskbar(false)
        .with_resizable(false);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    let options = {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        let mut options = options;
        options.event_loop_builder = Some(Box::new(|b| {
            b.with_activation_policy(ActivationPolicy::Accessory)
                .with_activate_ignoring_other_apps(false);
        }));
        options
    };
    eframe::run_native(
        "Save URLs",
        options,
        Box::new(move |cc| {
            theme::set_accent(app::ACCENT);
            theme::install(&cc.egui_ctx, offer.theme);
            Ok(Box::new(Window {
                offer,
                last: Instant::now(),
                positioned: false,
                done: false,
            }))
        }),
    )
}
impl eframe::App for Window {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if !self.positioned {
            if let Some(size) = ctx.input(|i| i.viewport().monitor_size) {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(
                    (size.x - WIDTH - 22.).max(0.),
                    (size.y - HEIGHT - 90.).max(0.),
                )));
                self.positioned = true;
            }
        }
        if ctx.input(|i| i.pointer.hover_pos().is_some()) {
            self.last = Instant::now();
        }
        if self.last.elapsed() >= Duration::from_secs(5)
            || ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let p = Pal::of(ui.visuals().dark_mode);
        let t = strings::s();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.card).inner_margin(14))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(20., 20.), egui::Sense::hover());
                    kit::icon_clipboard(ui.painter(), r.center(), p.accent);
                    ui.label(
                        RichText::new(strings::lang().pick(
                            "Save this link?",
                            "Сохранить ссылку?",
                            "Зберегти посилання?",
                        ))
                        .font(theme::medium(16.))
                        .color(p.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").on_hover_text(t.close_esc).clicked() {
                            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                        }
                    });
                });
                ui.add(
                    egui::Label::new(
                        RichText::new(&self.offer.preview)
                            .font(theme::reg(13.))
                            .color(p.text2),
                    )
                    .truncate(),
                );
                ui.add_space(6.);
                ui.horizontal(|ui| {
                    let label = self
                        .offer
                        .folders
                        .iter()
                        .find(|(id, _)| Some(*id) == self.offer.selected)
                        .map(|(_, n)| n.as_str())
                        .unwrap_or(t.no_folder);
                    let r = kit::dropdown_button(
                        ui,
                        &win::ellipsize(label, 25),
                        Some(kit::icon_folder),
                        210.,
                        egui::Id::unique("dest"),
                        &p,
                    );
                    egui::Popup::menu(&r)
                        .frame(kit::menu_frame(&p))
                        .width(210.)
                        .show(|ui| {
                            self.last = Instant::now();
                            egui::ScrollArea::vertical().max_height(68.).show(ui, |ui| {
                                if ui
                                    .selectable_value(&mut self.offer.selected, None, t.no_folder)
                                    .clicked()
                                {
                                    ui.close();
                                }
                                for (id, name) in &self.offer.folders {
                                    if ui
                                        .selectable_value(&mut self.offer.selected, Some(*id), name)
                                        .clicked()
                                    {
                                        ui.close();
                                    }
                                }
                            });
                        });
                    if theme::button(ui, t.save, Btn::Primary, &p).clicked() && !self.done {
                        self.done = true;
                        println!("{}", serde_json::to_string(&self.offer.selected).unwrap());
                        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                    }
                });
            });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_in_another_folder_stays_silent_after_restart() {
        let path = std::env::temp_dir().join(format!(
            "save-urls-offer-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut st = Store::load_from(Some(path.clone()));
        let folder = st.add_folder("Archive");
        let url = "https://www.example.org/Read/";
        let crate::store::Added::New(id) = st.add_url(url, Some(Some(folder))) else {
            panic!()
        };
        assert!(st.save_now());
        let mut restored = Store::load_from(Some(path.clone()));
        for copy in [url, "http://example.org/Read", "https://EXAMPLE.ORG/Read/"] {
            assert!(!eligible(&restored, copy));
            assert!(draft(&restored, copy, None).is_none());
        }
        assert_eq!(restored.lib.links.len(), 1);
        assert!(eligible(&restored, "https://example.org/Other"));
        restored.delete_link(id);
        assert!(eligible(&restored, url));
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn old_settings_default_on_and_disabled_roundtrips() {
        let mut s: crate::store::Settings = serde_json::from_str("{}").unwrap();
        assert!(s.offer_save);
        s.offer_save = false;
        let s: crate::store::Settings =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(!s.offer_save);
    }
    #[test]
    fn disabled_duplicate_and_deleted_folder_are_ignored() {
        let mut st = Store::load_from(None);
        let url = "https://example.org/a";
        st.lib.settings.offer_save = false;
        assert!(draft(&st, url, None).is_none());
        st.lib.settings.offer_save = true;
        assert!(draft(&st, url, Some(987)).is_none());
        let folder = st.add_folder("Read");
        let Some(win::Event::Draft(address, dest)) = draft(&st, url, Some(folder)) else {
            panic!()
        };
        assert_eq!(address, url);
        assert_eq!(dest, Some(folder));
        assert!(st.lib.links.is_empty(), "opening the editor must not save");
        assert!(matches!(
            draft(&st, url, None),
            Some(win::Event::Draft(_, None))
        ));
        st.add_url(url, None);
        assert!(draft(&st, url, None).is_none());
        assert_eq!(st.lib.links.len(), 1);
    }
}
