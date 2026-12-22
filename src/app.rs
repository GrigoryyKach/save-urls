use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, DragAndDrop, Frame, Id, Key, Layout, Margin, Modifiers, Order, Popup,
    Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, ViewportCommand, pos2,
    text::{LayoutJob, TextFormat, TextWrapping},
    vec2,
};
use raw_window_handle::HasWindowHandle;
#[cfg(windows)]
use raw_window_handle::RawWindowHandle;

use crate::i18n;
use crate::kit::{self, Answer, IconFn};
use crate::nimvoro::{self, UpdateState, Updater};
use crate::search::Query;
use crate::store::{self, Added, ClickAction, DropAt, FolderId, Link, LinkId, Shared, Sort, Store};
use crate::strings;
use crate::support;
use crate::update_ui;
use crate::theme::{self, Btn, Pal, Seg};
use crate::urlx;
use crate::win::{self, Event, Hub};

/// Save URLs' accent: the gold of the folder in its icon. Light is the darker shade, so it keeps 4.5:1 on the sidebar.
pub(crate) const ACCENT: theme::Accent = theme::Accent::new(0xe0a82e, 0x946500, 0x141415, 0xffffff);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    All,
    Unsorted,
    Folder(FolderId),
    Settings,
}

impl Page {
    fn folder_filter(self) -> Option<Option<FolderId>> {
        match self {
            Page::Unsorted => Some(None),
            Page::Folder(f) => Some(Some(f)),
            _ => None,
        }
    }
}

/// A link is being dragged with the mouse onto a folder in the sidebar.
#[derive(Clone, Copy)]
struct LinkDrag(LinkId);

struct Editor {
    id: Option<LinkId>,
    url: String,
    title: String,
    desc: String,
    folder: Option<FolderId>,
    orig_title: String,
    error: Option<String>,
    focus_pending: bool,
    fetch: Option<Arc<Mutex<Option<Option<String>>>>>,
}

/// What a pending "Delete?" dialog is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Confirm {
    Folder(FolderId),
    Link(LinkId),
}

/// What was deleted once the user confirmed.
enum Deleted {
    Folder(FolderId),
    Link(Link),
}

/// Nothing is deleted until the answer is `Confirm`; `Cancel` closes the dialog and changes nothing.
fn resolve_confirm(slot: &mut Option<Confirm>, st: &mut Store, answer: Answer) -> Option<Deleted> {
    let c = (*slot)?;
    match answer {
        Answer::Pending => None,
        Answer::Cancel => {
            *slot = None;
            None
        }
        Answer::Confirm => {
            *slot = None;
            match c {
                Confirm::Folder(f) => {
                    st.delete_folder(f);
                    Some(Deleted::Folder(f))
                }
                Confirm::Link(l) => st.delete_link(l).map(Deleted::Link),
            }
        }
    }
}

/// What the "Move to..." dialog moves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MoveSubject {
    Folder(FolderId),
    Link(LinkId),
}

struct MovePicker {
    subject: MoveSubject,
    query: String,
    /// First frame: focus the search field and scroll the current folder into view.
    fresh: bool,
}

impl MovePicker {
    fn new(subject: MoveSubject) -> Self {
        Self { subject, query: String::new(), fresh: true }
    }
}

/// The folder the subject is in now (`None` = top level / no folder), or `Err` if the subject is gone.
fn move_current(st: &Store, subject: MoveSubject) -> Result<Option<FolderId>, ()> {
    match subject {
        MoveSubject::Folder(f) => st.folder(f).map(|f| f.parent).ok_or(()),
        MoveSubject::Link(l) => st.link(l).map(|l| l.folder).ok_or(()),
    }
}

/// Folders the subject may go into, in tree order, with their nesting level (0 = top level).
/// A folder cannot go into itself, its own subfolders or deeper than the nesting limit.
fn move_targets(st: &Store, subject: MoveSubject) -> Vec<(FolderId, usize)> {
    st.tree(true)
        .into_iter()
        .filter(|(id, _)| match subject {
            MoveSubject::Folder(f) => st.can_move(f, Some(*id)),
            MoveSubject::Link(_) => true,
        })
        .map(|(id, level)| (id, level - 1))
        .collect()
}

fn apply_move(st: &mut Store, subject: MoveSubject, target: Option<FolderId>) {
    match subject {
        MoveSubject::Folder(f) => {
            st.move_folder_to(f, target, usize::MAX);
        }
        MoveSubject::Link(l) => st.move_link(l, target),
    }
}

struct Toast {
    text: String,
    undo: Option<Link>,
    edit: Option<LinkId>,
    at: f64,
}

struct Rename {
    id: FolderId,
    text: String,
    focus_pending: bool,
}

/// Actions that cannot run while the library is locked for the frame (file dialogs).
enum After {
    Export,
}

struct ListCache {
    rev: u64,
    query: String,
    page: Page,
    sort: Sort,
    ids: Vec<LinkId>,
}

pub struct App {
    store: Shared,
    hub: Arc<Hub>,
    hwnd: isize,
    page: Page,
    query: String,
    editor: Option<Editor>,
    drafts: std::collections::VecDeque<(String, Option<store::FolderId>)>,
    /// A deletion waits for the user's answer.
    confirm: Option<Confirm>,
    rename: Option<Rename>,
    /// A folder row is being dragged to a new place in the list.
    folder_drag: Option<FolderId>,
    /// While dragging: the collapsed folder under the pointer and since when (it opens after a short hover).
    drag_hover: Option<(FolderId, f64)>,
    /// The "Move to..." dialog.
    mover: Option<MovePicker>,
    toast: Option<Toast>,
    after: Option<After>,
    cache: Option<ListCache>,
    background_start: bool,
    frames: u64,
    autostart: bool,
    autostart_error: bool,
    updater: Updater,
}

/// "5 links" / "5 ссылок" for the current interface language.
fn pl(n: usize, forms: &[&str; 3]) -> String {
    i18n::plural(strings::lang(), n, forms)
}

fn fmt_date(ts: i64) -> String {
    let tr = strings::s();
    let t = win::local_time(ts);
    let now = win::local_time(crate::store::now_unix());
    let same = |a: &win::LocalTime, b: &win::LocalTime| a.year == b.year && a.month == b.month && a.day == b.day;
    if same(&t, &now) {
        return format!("{}, {:02}:{:02}", tr.today, t.hour, t.minute);
    }
    if same(&win::local_time(ts + 86_400), &now) {
        return format!("{}, {:02}:{:02}", tr.yesterday, t.hour, t.minute);
    }
    let m = tr.months[(t.month.clamp(1, 12) - 1) as usize];
    let day_month = if tr.day_first { format!("{} {m}", t.day) } else { format!("{m} {}", t.day) };
    if t.year == now.year { day_month } else if tr.day_first { format!("{day_month} {}", t.year) } else { format!("{day_month}, {}", t.year) }
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Bookmarks file in the browser (Netscape) format: it can be imported into Chrome, Firefox and Edge.
fn bookmarks_html(st: &Store) -> String {
    let mut out = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
         <TITLE>Bookmarks</TITLE>\n<H1>Save URLs</H1>\n<DL><p>\n",
    );
    bookmarks_level(&mut out, st, None, 1);
    for l in st.lib.links.iter().filter(|l| l.folder.is_none()) {
        bookmarks_link(&mut out, l, "    ");
    }
    out.push_str("</DL><p>\n");
    out
}

fn bookmarks_link(out: &mut String, l: &Link, indent: &str) {
    out.push_str(&format!("{indent}<DT><A HREF=\"{}\" ADD_DATE=\"{}\">{}</A>\n", esc_html(&l.url), l.added, esc_html(&l.title)));
    if !l.description.trim().is_empty() {
        out.push_str(&format!("{indent}<DD>{}\n", esc_html(l.description.trim())));
    }
}

/// The folders under `parent` as nested `<DL>` lists, each with its own links.
fn bookmarks_level(out: &mut String, st: &Store, parent: Option<FolderId>, level: usize) {
    let pad = "    ".repeat(level);
    for id in st.children(parent) {
        let Some(f) = st.folder(id) else { continue };
        out.push_str(&format!("{pad}<DT><H3>{}</H3>\n{pad}<DL><p>\n", esc_html(&f.name)));
        bookmarks_level(out, st, Some(id), level + 1);
        for l in st.lib.links.iter().filter(|l| l.folder == Some(id)) {
            bookmarks_link(out, l, &"    ".repeat(level + 1));
        }
        out.push_str(&format!("{pad}</DL><p>\n"));
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, store: Shared, background: bool) -> Self {
        let mode = store.lock().map(|s| s.lib.settings.theme).unwrap_or_default();
        theme::set_accent(ACCENT);
        theme::install(&cc.egui_ctx, mode);
        let hwnd = match cc.window_handle().map(|h| h.as_raw()) {
            #[cfg(windows)]
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => 0,
        };
        let hub = Arc::new(Hub { store: store.clone(), ctx: cc.egui_ctx.clone(), events: Mutex::new(Vec::new()), clip_url: Mutex::new(None) });
        win::spawn_tray(hub.clone());
        let updater = Updater::new("save-urls", "GrigoryyKach/save-urls", env!("CARGO_PKG_VERSION"));
        if store.lock().map(|s| s.lib.settings.check_updates).unwrap_or(true) {
            let ctx = cc.egui_ctx.clone();
            updater.check(move || ctx.request_repaint());
        }
        #[allow(unused_mut)]
        let mut app = Self {
            store,
            hub,
            hwnd,
            page: Page::All,
            query: String::new(),
            editor: None,
            drafts: Default::default(),
            confirm: None,
            rename: None,
            folder_drag: None,
            drag_hover: None,
            mover: None,
            toast: None,
            after: None,
            cache: None,
            background_start: background,
            frames: 0,
            autostart: win::autostart_enabled(),
            autostart_error: false,
            updater,
        };
        // For manual checks of debug builds only: SAVE_URLS_DEBUG="q:text;page:settings;edit:10;folder:1;new;lang:ru".
        #[cfg(debug_assertions)]
        if let Ok(dbg) = std::env::var("SAVE_URLS_DEBUG") {
            let st = app.store.clone();
            let st = st.lock().unwrap();
            for part in dbg.split(';') {
                let (k, v) = part.split_once(':').unwrap_or((part, ""));
                match k {
                    "q" => app.query = v.to_string(),
                    "page" if v == "settings" => app.page = Page::Settings,
                    "page" if v == "unsorted" => app.page = Page::Unsorted,
                    "folder" => app.page = Page::Folder(v.parse().unwrap_or(0)),
                    "edit" => app.open_editor(&st, v.parse().ok(), None),
                    "new" => app.open_editor(&st, None, Some(v.to_string()).filter(|s| !s.is_empty())),
                    "delete-folder" => app.confirm = v.parse().ok().map(Confirm::Folder),
                    "delete-link" => app.confirm = v.parse().ok().map(Confirm::Link),
                    "move-folder" => app.mover = v.parse().ok().map(|id| MovePicker::new(MoveSubject::Folder(id))),
                    "move-link" => app.mover = v.parse().ok().map(|id| MovePicker::new(MoveSubject::Link(id))),
                    "theme" if v == "light" => cc.egui_ctx.set_theme(egui::ThemePreference::Light),
                    "lang" => {
                        if let Some(l) = i18n::Lang::from_code(v) {
                            strings::set_lang(l);
                        }
                    }
                    "toast" => app.toast = Some(Toast { text: strings::s().deleted.replace("{t}", "Excalidraw"), undo: Some(Link::default()), edit: None, at: 0.0 }),
                    _ => {}
                }
            }
        }
        app
    }

    fn now(ui: &Ui) -> f64 {
        ui.input(|i| i.time)
    }

    fn show_window(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        win::bring_to_front(self.hwnd);
    }

    fn open_editor(&mut self, st: &Store, id: Option<LinkId>, url: Option<String>) {
        let ed = match id.and_then(|id| st.link(id)) {
            Some(l) => Editor {
                id: Some(l.id),
                url: l.url.clone(),
                title: l.title.clone(),
                desc: l.description.clone(),
                folder: l.folder,
                orig_title: l.title.clone(),
                error: None,
                focus_pending: true,
                fetch: None,
            },
            None => Editor {
                id: None,
                url: url.unwrap_or_default(),
                title: String::new(),
                desc: String::new(),
                folder: match self.page {
                    Page::Folder(f) => Some(f),
                    Page::Unsorted => None,
                    _ => st.lib.settings.default_folder,
                },
                orig_title: String::new(),
                error: None,
                focus_pending: true,
                fetch: None,
            },
        };
        self.editor = Some(ed);
    }

    /// Quick save (from the clipboard banner or Ctrl+V): no dialog, with a notice at the bottom.
    fn quick_save(&mut self, st: &mut Store, url: &str, now: f64) {
        let folder = self.page.folder_filter();
        match st.add_url(url, folder) {
            Added::New(id) => {
                st.save_now();
                if st.lib.settings.fetch_titles {
                    win::fetch_title_async(self.store.clone(), self.hub.ctx.clone(), id, url.to_string(), None);
                }
                let place = st.folder_name(st.link(id).and_then(|l| l.folder));
                self.toast = Some(Toast { text: strings::s().saved_in.replace("{place}", &place), undo: None, edit: Some(id), at: now });
            }
            Added::Exists(id) => {
                self.toast = Some(Toast { text: strings::s().already_in.into(), undo: None, edit: Some(id), at: now });
            }
        }
    }

    fn visible_ids(&mut self, st: &Store) -> Vec<LinkId> {
        let sort = st.lib.settings.sort;
        if let Some(c) = &self.cache
            && c.rev == st.rev
            && c.query == self.query
            && c.page == self.page
            && c.sort == sort
        {
            return c.ids.clone();
        }
        let filter = self.page.folder_filter();
        let scope: Option<Vec<FolderId>> = match self.page {
            Page::Folder(f) => Some(st.subtree(f)),
            _ => None,
        };
        let q = Query::new(&self.query);
        let mut items: Vec<(&Link, i32)> = st
            .lib
            .links
            .iter()
            .filter(|l| match (&scope, filter) {
                // A folder shows its own links and those of the folders inside it.
                (Some(ids), _) => l.folder.is_some_and(|f| ids.contains(&f)),
                (None, Some(f)) => l.folder == f,
                (None, None) => true,
            })
            .filter_map(|l| {
                if q.is_empty() { Some((l, 0)) } else { q.score(&l.title, &l.description, &urlx::pretty(&l.url)).map(|s| (l, s)) }
            })
            .collect();
        let key = |l: &Link| l.title.to_lowercase();
        items.sort_by(|(a, sa), (b, sb)| {
            sb.cmp(sa).then_with(|| match sort {
                Sort::Newest => (b.added, b.id).cmp(&(a.added, a.id)),
                Sort::Oldest => (a.added, a.id).cmp(&(b.added, b.id)),
                Sort::NameAsc => key(a).cmp(&key(b)),
                Sort::NameDesc => key(b).cmp(&key(a)),
                Sort::Domain => urlx::domain(&a.url).cmp(&urlx::domain(&b.url)).then_with(|| key(a).cmp(&key(b))),
            })
        });
        let ids: Vec<LinkId> = items.into_iter().map(|(l, _)| l.id).collect();
        self.cache = Some(ListCache { rev: st.rev, query: self.query.clone(), page: self.page, sort, ids: ids.clone() });
        ids
    }

    // ───────────────────────── sidebar ─────────────────────────

    /// Which drop a pointer at height `y` means, from the visible rows (`tree`: folder and level, `rows`: their rectangles).
    fn drop_at(tree: &[(FolderId, usize)], rows: &[Rect], y: f32) -> Option<DropAt> {
        let first = rows.first()?;
        if y < first.top() {
            return Some(DropAt::Before(tree[0].0));
        }
        for (i, r) in rows.iter().enumerate() {
            if y <= r.bottom() + 1.0 {
                let next = tree.get(i + 1).map(|t| t.0);
                return Some(store::drop_zone(tree[i].0, next, r.top(), r.bottom(), y));
            }
        }
        Some(DropAt::End)
    }

    /// Drag of the folder rows: an insertion line at the level the folder will land on, or a highlighted row to drop into it;
    /// a collapsed folder opens after a short hover; edge auto-scroll; drop on release, cancel on Escape / outside the list.
    fn folder_drag_step(&mut self, ui: &mut Ui, st: &mut Store, tree: &[(FolderId, usize)], rows: &[Rect], p: &Pal) {
        let Some(src) = self.folder_drag else { return };
        if st.folder(src).is_none() {
            self.folder_drag = None;
            self.drag_hover = None;
            return;
        }
        let view = ui.clip_rect();
        let (esc, released) = ui.input(|i| (i.key_pressed(Key::Escape), i.pointer.any_released()));
        let Some(q) = ui.ctx().pointer_latest_pos().filter(|_| !esc) else {
            self.folder_drag = None;
            self.drag_hover = None;
            return;
        };
        let inside = view.contains(q);
        let at = Self::drop_at(tree, rows, q.y);
        // Only drops that are allowed and change something get an indicator and work on release.
        let ok = at.filter(|a| st.drop_plan(src, *a).is_some());
        if released {
            if inside && let Some(a) = ok {
                st.drop_folder(src, a);
            }
            self.folder_drag = None;
            self.drag_hover = None;
            return;
        }
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        ui.ctx().request_repaint();
        if !inside {
            self.drag_hover = None;
            return;
        }
        // Auto-scroll near the top / bottom edge of the visible list.
        const EDGE: f32 = 32.0;
        let dy = if q.y < view.top() + EDGE {
            (view.top() + EDGE - q.y) / EDGE
        } else if q.y > view.bottom() - EDGE {
            -(q.y - (view.bottom() - EDGE)) / EDGE
        } else {
            0.0
        };
        if dy != 0.0 {
            ui.scroll_with_delta(vec2(0.0, dy.clamp(-1.0, 1.0) * 12.0));
        }
        // Hovering a collapsed folder opens it, so its subfolders can be reached.
        let now = ui.input(|i| i.time);
        match at {
            Some(DropAt::Inside(t)) if t != src && st.has_children(t) && !st.folder(t).is_some_and(|f| f.expanded) => match self.drag_hover {
                Some((h, since)) if h == t => {
                    if now - since >= 0.6 {
                        st.set_expanded(t, true);
                        self.drag_hover = None;
                    }
                }
                _ => self.drag_hover = Some((t, now)),
            },
            _ => self.drag_hover = None,
        }
        let Some(a) = ok else { return };
        let painter = ui.painter();
        let find = |id: FolderId| tree.iter().position(|t| t.0 == id);
        match a {
            DropAt::Inside(t) => {
                if let Some(i) = find(t) {
                    painter.rect(rows[i], 8.0, theme::alpha(p.accent, 40), Stroke::new(2.0, p.accent), StrokeKind::Inside);
                }
            }
            DropAt::Before(t) => {
                if let Some(i) = find(t) {
                    let y = if i == 0 { rows[0].top() - 1.0 } else { (rows[i - 1].bottom() + rows[i].top()) / 2.0 };
                    Self::insertion_line(painter, rows[i], tree[i].1, y, p);
                }
            }
            DropAt::End => {
                if let Some(last) = rows.last() {
                    Self::insertion_line(painter, *last, 1, last.bottom() + 1.0, p);
                }
            }
        }
    }

    /// The accent line of a folder drop: starts at the indent of the level the folder lands on.
    fn insertion_line(painter: &egui::Painter, row: Rect, level: usize, y: f32, p: &Pal) {
        let x0 = row.left() + 6.0 + (level - 1) as f32 * kit::TREE_STEP;
        let x1 = row.right() - 4.0;
        painter.rect_filled(Rect::from_min_max(pos2(x0, y - 1.5), pos2(x1, y + 1.5)), 1.5, p.accent);
        painter.circle_filled(pos2(x0, y), 4.0, p.accent);
    }

    fn sidebar(&mut self, ui: &mut Ui, st: &mut Store, p: &Pal) {
        let t = strings::s();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            theme::mark(ui, 28.0, kit::icon_folder, p);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(RichText::new("Save URLs").font(theme::medium(16.0)).color(p.text));
                ui.label(RichText::new(t.tagline).font(theme::reg(12.0)).color(p.muted));
            });
        });
        ui.add_space(24.0);

        let dragging = DragAndDrop::has_payload_of_type::<LinkDrag>(ui.ctx());
        ui.spacing_mut().item_spacing.y = 2.0;
        theme::section(ui, t.library, p);
        ui.add_space(6.0);
        let total = st.lib.links.len();
        if kit::nav_row(ui, Id::unique("nav-all"), kit::NavRow { icon: kit::icon_link, label: t.all_links, count: Some(total), active: self.page == Page::All, drop_hover: false, dim: false }, p).clicked() {
            self.page = Page::All;
        }
        let unsorted = st.count_in(None);
        let resp = ui.push_id("nav-unsorted-row", |ui| {
            let hover = dragging && ui.rect_contains_pointer(Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), kit::NAV_H)));
            kit::nav_row(
                ui,
                Id::unique("nav-unsorted"),
                kit::NavRow { icon: kit::icon_inbox, label: t.no_folder, count: Some(unsorted), active: self.page == Page::Unsorted, drop_hover: hover, dim: false },
                p,
            )
        });
        let resp = resp.inner;
        if resp.clicked() {
            self.page = Page::Unsorted;
        }
        if let Some(d) = resp.dnd_release_payload::<LinkDrag>() {
            st.move_link(d.0, None);
        }

        ui.add_space(22.0);
        ui.horizontal(|ui| {
            theme::section(ui, t.folders, p);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                if kit::icon_button(ui, r, Id::unique("add-folder"), kit::icon_plus, t.new_folder, false, p).clicked() {
                    let id = st.add_folder(t.new_folder);
                    self.rename = Some(Rename { id, text: st.folder_name(Some(id)), focus_pending: true });
                    self.page = Page::Folder(id);
                }
            });
        });
        ui.add_space(2.0);

        // Folders scroll, "Settings" stays at the bottom.
        let bottom_h = 48.0;
        let avail = ui.available_height() - bottom_h;
        ScrollArea::vertical().id_salt("folders").max_height(avail.max(60.0)).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if st.lib.folders.is_empty() {
                ui.add_space(2.0);
                theme::hint(ui, t.folders_empty_hint, p);
            }
            let tree = st.tree(false);
            let mut rows: Vec<Rect> = Vec::with_capacity(tree.len());
            for (fid, level) in tree.iter().copied() {
                let indent = (level - 1) as f32 * kit::TREE_STEP;
                let name = st.folder(fid).map(|f| f.name.clone()).unwrap_or_default();
                if let Some(rn) = self.rename.as_mut().filter(|r| r.id == fid) {
                    let id = Id::unique(("rename", fid));
                    let resp = ui
                        .horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(indent);
                            kit::text_field(ui, &mut rn.text, t.folder_name_ph, Some(kit::icon_folder), id, p)
                        })
                        .inner;
                    if rn.focus_pending {
                        resp.request_focus();
                        // Select everything so a new name can be typed at once.
                        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                            let range = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(rn.text.chars().count()));
                            state.cursor.set_char_range(Some(range));
                            state.store(ui.ctx(), id);
                        }
                        rn.focus_pending = false;
                    }
                    rows.push(resp.rect);
                    let cancel = ui.input(|i| i.key_pressed(Key::Escape));
                    if cancel {
                        self.rename = None;
                    } else if resp.lost_focus() {
                        let text = rn.text.clone();
                        st.rename_folder(fid, &text);
                        self.rename = None;
                    }
                    continue;
                }
                // A parent shows how many links are in it, including its subfolders.
                let count = st.count_deep(fid);
                let has_kids = st.has_children(fid);
                let expanded = st.folder(fid).is_some_and(|f| f.expanded);
                let top = ui.cursor().min;
                let hover = dragging && ui.rect_contains_pointer(Rect::from_min_size(top, vec2(ui.available_width(), kit::NAV_H)));
                let (resp, chevron) = kit::nav_row_tree(
                    ui,
                    Id::unique(("nav-folder", fid)),
                    kit::NavRow { icon: kit::icon_folder, label: &name, count: Some(count), active: self.page == Page::Folder(fid), drop_hover: hover, dim: self.folder_drag == Some(fid) },
                    level - 1,
                    has_kids.then_some(expanded),
                    p,
                );
                rows.push(resp.rect);
                if chevron {
                    st.set_expanded(fid, !expanded);
                } else if resp.drag_started() && self.folder_drag.is_none() && !dragging {
                    self.folder_drag = Some(fid);
                }
                if resp.clicked() && !chevron {
                    self.page = Page::Folder(fid);
                }
                if resp.double_clicked() && !chevron {
                    self.rename = Some(Rename { id: fid, text: name.clone(), focus_pending: true });
                }
                if let Some(d) = resp.dnd_release_payload::<LinkDrag>() {
                    st.move_link(d.0, Some(fid));
                }
                let is_default = st.lib.settings.default_folder == Some(fid);
                let parent = st.folder(fid).and_then(|f| f.parent);
                let sibs = st.children(parent);
                let pos = sibs.iter().position(|c| *c == fid).unwrap_or(0);
                let can_sub = st.can_add_child(fid);
                resp.context_menu(|ui| {
                    let move_label = format!("{}\u{2026}", t.move_to);
                    kit::fit_menu(ui, &[t.rename, t.new_subfolder, t.save_here, t.move_up, t.move_down, &move_label, t.delete_folder], 180.0, 280.0);
                    if kit::menu_item(ui, t.rename, Some(kit::icon_edit), false, false, p).clicked() {
                        self.rename = Some(Rename { id: fid, text: name.clone(), focus_pending: true });
                        ui.close();
                    }
                    if can_sub {
                        if kit::menu_item(ui, t.new_subfolder, Some(kit::icon_plus), false, false, p).clicked() {
                            if let Some(id) = st.add_folder_in(t.new_folder, Some(fid)) {
                                self.rename = Some(Rename { id, text: st.folder_name(Some(id)), focus_pending: true });
                                self.page = Page::Folder(id);
                            }
                            ui.close();
                        }
                    } else {
                        kit::menu_item_disabled(ui, t.new_subfolder, Some(kit::icon_plus), t.max_depth_tip, p);
                    }
                    if kit::menu_item(ui, t.save_here, Some(kit::icon_inbox), is_default, false, p).clicked() {
                        st.lib.settings.default_folder = if is_default { None } else { Some(fid) };
                        st.touch();
                        ui.close();
                    }
                    if pos > 0 && kit::menu_item(ui, t.move_up, Some(kit::icon_arrow_up), false, false, p).clicked() {
                        st.move_sibling(fid, -1);
                        ui.close();
                    }
                    if pos + 1 < sibs.len() && kit::menu_item(ui, t.move_down, Some(kit::icon_arrow_down), false, false, p).clicked() {
                        st.move_sibling(fid, 1);
                        ui.close();
                    }
                    if kit::menu_item(ui, &move_label, Some(kit::icon_move_to), false, false, p).clicked() {
                        self.mover = Some(MovePicker::new(MoveSubject::Folder(fid)));
                        ui.close();
                    }
                    kit::menu_separator(ui, p);
                    if kit::menu_item(ui, t.delete_folder, Some(kit::icon_trash), false, true, p).clicked() {
                        self.confirm = Some(Confirm::Folder(fid));
                        ui.close();
                    }
                });
            }
            self.folder_drag_step(ui, st, &tree, &rows, p);
        });

        // Bottom of the panel.
        let rest = ui.available_rect_before_wrap();
        let r = Rect::from_min_max(pos2(rest.left(), rest.bottom() - kit::NAV_H), pos2(rest.right(), rest.bottom()));
        if let UpdateState::Available { version, .. } = self.updater.state() {
            let r2 = Rect::from_min_max(pos2(rest.left(), r.top() - 40.0), pos2(rest.right(), r.top() - 8.0));
            let mut up = ui.new_child(egui::UiBuilder::new().max_rect(r2));
            if theme::button(&mut up, &t.update_available.replace("{v}", &version), Btn::Secondary, p).clicked() {
                self.page = Page::Settings;
            }
        }
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
        if kit::nav_row(&mut child, Id::unique("nav-settings"), kit::NavRow { icon: kit::icon_gear, label: t.settings, count: None, active: self.page == Page::Settings, drop_hover: false, dim: false }, p).clicked() {
            self.page = Page::Settings;
        }
    }

    // ───────────────────────── library ─────────────────────────

    fn library(&mut self, ui: &mut Ui, st: &mut Store, p: &Pal) {
        let t = strings::s();
        let now = Self::now(ui);
        let ids = self.visible_ids(st);
        let (title, total) = match self.page {
            Page::All => (t.all_links.to_string(), st.lib.links.len()),
            Page::Unsorted => (t.no_folder.to_string(), st.count_in(None)),
            Page::Folder(f) => (st.folder_name(Some(f)), st.count_deep(f)),
            Page::Settings => unreachable!(),
        };

        // Heading and the "Add" button.
        let head = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::hover()).0;
        ui.painter().text(head.left_top(), Align2::LEFT_TOP, &title, theme::medium(24.0), p.text);
        let sub = if self.query.trim().is_empty() {
            let base = if total == 0 { t.empty_now.to_string() } else { pl(total, &t.links) };
            match self.page {
                // Breadcrumb for a nested folder: Parent > Child.
                Page::Folder(f) if st.depth(f) > 1 => format!("{} \u{b7} {base}", st.folder_path(f)),
                _ => base,
            }
        } else {
            t.found.replace("{n}", &ids.len().to_string()).replace("{total}", &total.to_string())
        };
        ui.painter().text(head.left_top() + vec2(0.0, 32.0), Align2::LEFT_TOP, sub, theme::mono(12.0), p.muted);
        let brect = Rect::from_min_size(pos2(head.right() - 176.0, head.top()), vec2(176.0, 44.0));
        if theme::primary_button(ui, brect, Id::unique("add-link"), t.add_link, Some(kit::icon_plus), true, p).clicked() {
            let clip = self.hub.clip_url.lock().unwrap().clone().filter(|u| st.find_url(u).is_none());
            self.open_editor(st, None, clip);
        }
        ui.add_space(16.0);

        // A link in the clipboard that is not in the library yet.
        let clip = self.hub.clip_url.lock().unwrap().clone().filter(|u| st.find_url(u).is_none());
        if let Some(url) = clip {
            let r = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::hover()).0;
            let painter = ui.painter();
            painter.rect(r, 12.0, p.card, Stroke::new(1.0, p.line_hi), StrokeKind::Inside);
            kit::icon_clipboard(painter, pos2(r.left() + 24.0, r.center().y), p.text2);
            let bw = 96.0;
            let clip_r = Rect::from_min_max(pos2(r.left() + 44.0, r.top()), pos2(r.right() - bw - 152.0, r.bottom()));
            let mut job = LayoutJob::default();
            job.append(t.in_clipboard, 0.0, TextFormat { font_id: theme::reg(13.0), color: p.text2, ..Default::default() });
            job.append(&urlx::pretty(&url), 0.0, TextFormat { font_id: theme::mono(12.0), color: p.text, ..Default::default() });
            job.wrap = TextWrapping { max_width: clip_r.width(), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
            let g = painter.layout_job(job);
            painter.galley(pos2(clip_r.left(), r.center().y - g.size().y / 2.0), g, p.text);
            let save_r = Rect::from_min_size(pos2(r.right() - bw - 8.0, r.top() + 8.0), vec2(bw, 32.0));
            if theme::button_at(ui, save_r, Id::unique("clip-save"), t.save, Btn::Secondary, p).clicked() {
                self.quick_save(st, &url, now);
            }
            let edit_r = Rect::from_min_size(pos2(save_r.left() - 144.0, r.top() + 8.0), vec2(136.0, 32.0));
            if theme::button_at(ui, edit_r, Id::unique("clip-edit"), t.with_description, Btn::Link, p).clicked() {
                self.open_editor(st, None, Some(url.clone()));
            }
            ui.add_space(12.0);
        }

        // Search and sorting.
        ui.horizontal(|ui| {
            let sort_w = 210.0;
            ui.allocate_ui(vec2(ui.available_width() - sort_w - 8.0, 36.0), |ui| {
                let resp = kit::text_field(ui, &mut self.query, t.search_ph, Some(kit::icon_search), Id::unique("search"), p);
                if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                    self.query.clear();
                }
                if !self.query.is_empty() {
                    let r = Rect::from_center_size(pos2(resp.rect.right() - 10.0, resp.rect.center().y), vec2(28.0, 28.0));
                    if kit::icon_button(ui, r, Id::unique("search-clear"), kit::icon_close, t.clear_esc, false, p).clicked() {
                        self.query.clear();
                    }
                }
            });
            let sort = st.lib.settings.sort;
            let resp = kit::dropdown_button(ui, sort.label(), Some(kit::icon_sort), sort_w, Id::unique("sort"), p);
            Popup::menu(&resp).frame(kit::menu_frame(p)).width(sort_w).show(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for s in Sort::ALL {
                    if kit::menu_item(ui, s.label(), None, s == sort, false, p).clicked() {
                        st.lib.settings.sort = s;
                        st.touch();
                        ui.close();
                    }
                }
            });
        });
        ui.add_space(12.0);

        if ids.is_empty() {
            self.empty_state(ui, st, p, total);
            return;
        }

        let q = Query::new(&self.query);
        let mut action: Option<(LinkId, &'static str)> = None;
        ScrollArea::vertical().id_salt(("links", self.page_key())).auto_shrink([false; 2]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.set_width(ui.available_width() - 8.0);
            for id in &ids {
                let Some(link) = st.link(*id) else { continue };
                // The folder tag: in "All links", and in a folder for the links that live in one of its subfolders.
                let show_folder = match self.page {
                    Page::All => true,
                    Page::Folder(f) => link.folder != Some(f),
                    _ => false,
                };
                if let Some(a) = link_card(ui, link, &q, show_folder, st.folder_name(link.folder), p) {
                    action = Some((*id, a));
                }
            }
            ui.add_space(8.0);
        });
        if let Some((id, act)) = action {
            match act {
                "open" => {
                    if let Some(l) = st.link(id) {
                        win::open_url(&l.url);
                    }
                }
                "copy" => {
                    if let Some(l) = st.link(id) {
                        ui.ctx().copy_text(l.url.clone());
                        self.toast = Some(Toast { text: t.copied.into(), undo: None, edit: None, at: now });
                    }
                }
                "edit" => self.open_editor(st, Some(id), None),
                "delete" => self.confirm = Some(Confirm::Link(id)),
                "move-to" => self.mover = Some(MovePicker::new(MoveSubject::Link(id))),
                _ => {}
            }
        }
    }

    fn page_key(&self) -> String {
        format!("{:?}", self.page)
    }

    fn empty_state(&mut self, ui: &mut Ui, st: &mut Store, p: &Pal, total: usize) {
        let r = ui.allocate_exact_size(vec2(ui.available_width() - 8.0, 168.0), Sense::hover()).0;
        ui.painter().rect(r, 12.0, p.card, Stroke::new(1.0, p.line), StrokeKind::Inside);
        let t = strings::s();
        let (head, body) = if !self.query.trim().is_empty() {
            (t.nothing_found.to_string(), t.nothing_found_hint.to_string())
        } else if total == 0 && st.lib.links.is_empty() {
            (t.empty_lib.to_string(), t.empty_lib_hint.to_string())
        } else {
            (t.empty_folder.to_string(), t.empty_folder_hint.to_string())
        };
        ui.painter().text(r.center() - vec2(0.0, 14.0), Align2::CENTER_CENTER, head, theme::medium(16.0), p.text);
        let g = ui.painter().layout(body, theme::reg(13.0), p.text2, (r.width() - 64.0).min(520.0));
        ui.painter().galley(pos2(r.center().x - g.size().x / 2.0, r.center().y + 6.0), g, p.muted);
    }

    // ───────────────────────── settings ─────────────────────────

    fn settings(&mut self, ui: &mut Ui, st: &mut Store, p: &Pal) {
        let t = strings::s();
        let nt = nimvoro::strings(strings::lang());
        ScrollArea::vertical().id_salt("settings").auto_shrink([false; 2]).show(ui, |ui| {
            let w = ui.available_width().min(680.0);
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(RichText::new(t.settings).font(theme::medium(24.0)).color(p.text));
            theme::hint(ui, t.settings_sub, p);
            ui.add_space(16.0);

            let mut changed = false;
            let mut hotkey_changed = false;

            theme::section(ui, t.sec_appearance, p);
            theme::card(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut lang = strings::lang();
                if i18n::language_row(ui, &mut lang, p) {
                    strings::set_lang(lang);
                    st.lib.settings.language = Some(lang.code().to_string());
                    changed = true;
                    // The tray thread refreshes its tooltip.
                    hotkey_changed = true;
                }
                theme::divider(ui, p);
                let mut mode = st.lib.settings.theme;
                if i18n::theme_row(ui, &mut mode, strings::lang(), p) {
                    st.lib.settings.theme = mode;
                    theme::apply(ui.ctx(), mode);
                    changed = true;
                }
            });
            ui.add_space(16.0);
            theme::section(ui, t.sec_tray, p);
            theme::card(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let segs = [Seg { label: t.click_save, icon: None }, Seg { label: t.click_open, icon: None }];
                let seg_w = theme::segmented_width(ui, &segs, p);
                kit::setting_row(ui, p, t.click_title, t.click_hint, seg_w, |ui| {
                    let sel = if st.lib.settings.click == ClickAction::Save { 0 } else { 1 };
                    if let Some(i) = theme::segmented(ui, &segs, sel, p) {
                        st.lib.settings.click = if i == 0 { ClickAction::Save } else { ClickAction::Open };
                        changed = true;
                        hotkey_changed = true;
                    }
                });
                theme::divider(ui, p);
                let mut hk = st.lib.settings.hotkey;
                if kit::switch_row(ui, p, t.hotkey_title, t.hotkey_hint, &mut hk) {
                    st.lib.settings.hotkey = hk;
                    changed = true;
                    hotkey_changed = true;
                }
                if hk && !win::HOTKEY_OK.load(std::sync::atomic::Ordering::SeqCst) {
                    ui.label(RichText::new(t.hotkey_busy).font(theme::reg(12.0)).color(kit::danger(p)));
                }
                theme::divider(ui, p);
                changed |= notice_rows(ui, p, &mut st.lib.settings);
            });
            ui.add_space(16.0);
            theme::section(ui, t.sec_new, p);
            theme::card(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut f = st.lib.settings.fetch_titles;
                if kit::switch_row(
                    ui,
                    p,
                    t.fetch_title,
                    t.fetch_hint,
                    &mut f,
                ) {
                    st.lib.settings.fetch_titles = f;
                    changed = true;
                }
                theme::divider(ui, p);
                kit::setting_row(ui, p, t.default_folder, t.default_folder_hint, 240.0, |ui| {
                    let cur = st.lib.settings.default_folder;
                    let label = st.folder_name(cur);
                    let resp = kit::dropdown_button(ui, &label, Some(kit::icon_folder), 240.0, Id::unique("default-folder"), p);
                    let folders = st.folder_list();
                    Popup::menu(&resp).frame(kit::menu_frame(p)).width(240.0).show(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ScrollArea::vertical().id_salt("default-folder-list").max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                            if kit::menu_item(ui, t.no_folder, Some(kit::icon_inbox), cur.is_none(), false, p).clicked() {
                                st.lib.settings.default_folder = None;
                                changed = true;
                                ui.close();
                            }
                            for (id, name) in &folders {
                                if kit::menu_item(ui, name, Some(kit::icon_folder), cur == Some(*id), false, p).clicked() {
                                    st.lib.settings.default_folder = Some(*id);
                                    changed = true;
                                    ui.close();
                                }
                            }
                        });
                    });
                });
            });
            ui.add_space(16.0);
            theme::section(ui, t.sec_system, p);
            theme::card(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut a = self.autostart;
                if kit::switch_row(ui, p, t.autostart_title, t.autostart_hint, &mut a) {
                    if win::set_autostart(a) {
                        self.autostart = a;
                        self.autostart_error = false;
                    } else {
                        self.autostart_error = true;
                    }
                }
                if self.autostart_error {
                    ui.label(RichText::new(t.autostart_error).font(theme::reg(12.0)).color(kit::danger(p)));
                }
                theme::divider(ui, p);
                ui.label(RichText::new(t.lib_file).font(theme::reg(14.0)).color(p.text));
                let path = st.path().cloned();
                let path_text = path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| t.unknown.into());
                ui.add(egui::Label::new(RichText::new(path_text).font(theme::mono(12.0)).color(p.muted)).wrap());
                theme::hint(ui, &format!("{}, {}", pl(st.lib.links.len(), &t.links), pl(st.lib.folders.len(), &t.folders_pl)), p);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if theme::button(ui, t.open_folder, Btn::Secondary, p).clicked()
                        && let Some(dir) = path.as_ref().and_then(|p| p.parent())
                    {
                        let _ = std::fs::create_dir_all(dir);
                        win::open_folder(dir);
                    }
                    if theme::button(ui, t.export, Btn::Secondary, p)
                        .on_hover_text(t.export_tip)
                        .clicked()
                    {
                        self.after = Some(After::Export);
                    }
                });
                theme::divider(ui, p);
                let mut cu = st.lib.settings.check_updates;
                if kit::switch_row(ui, p, nt.check_on_start, nt.check_on_start_hint, &mut cu) {
                    st.lib.settings.check_updates = cu;
                    changed = true;
                }
                if !update_ui::progress(ui, &self.updater, strings::lang(), p) {
                    ui.horizontal(|ui| {
                        theme::hint(ui, &self.updater.status_text(strings::lang()), p);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if let UpdateState::Available { .. } = self.updater.state() {
                                if theme::button(ui, nt.update_btn, Btn::Secondary, p).clicked() {
                                    let saved = st.save_now();
                                    if self.updater.apply_if(saved) {
                                        win::post_tray(win::WM_APP_QUIT);
                                    }
                                }
                            } else if !self.updater.is_checking() && theme::button(ui, nt.check_now, Btn::Link, p).clicked() {
                                let c = ui.ctx().clone();
                                self.updater.check(move || c.request_repaint());
                            }
                        });
                    });
                }
                theme::divider(ui, p);
                theme::section(ui, support::title(strings::lang()), p);
                support::support_body(ui, strings::lang());
                theme::divider(ui, p);
                kit::setting_row(ui, p, t.quit_title, t.quit_hint, 80.0, |ui| {
                    if theme::button(ui, t.quit, Btn::Secondary, p).clicked() {
                        st.save_now();
                        win::post_tray(win::WM_APP_QUIT);
                    }
                });
            });
            ui.add_space(16.0);
            theme::hint(ui, t.keys_hint, p);
            ui.add_space(16.0);

            if changed {
                st.touch();
            }
            if hotkey_changed {
                win::post_tray(win::WM_APP_HOTKEY);
            }
        });
    }

    // ───────────────────────── overlays ─────────────────────────

    fn editor_modal(&mut self, ctx: &egui::Context, st: &mut Store, p: &Pal) {
        let t = strings::s();
        let Some(ed) = self.editor.as_mut() else { return };
        // Result of "Get from site".
        if let Some(slot) = &ed.fetch {
            let res = slot.lock().unwrap().take();
            match res {
                Some(Some(t)) => {
                    ed.title = t;
                    ed.fetch = None;
                }
                Some(None) => {
                    ed.error = Some(t.err_fetch.into());
                    ed.fetch = None;
                }
                None => ctx.request_repaint_after(Duration::from_millis(100)),
            }
        }

        let mut save = false;
        let mut delete = false;
        let mut close = false;
        let folders = st.folder_list();
        let folder_label = st.folder_name(ed.folder);
        let fetch_on = st.lib.settings.fetch_titles;

        let modal = egui::Modal::new(Id::unique("editor"))
            .backdrop_color(Color32::from_black_alpha(130))
            .frame(
                Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0, p.line_hi))
                    .corner_radius(theme::R_WINDOW)
                    .inner_margin(Margin::same(24))
                    .shadow(theme::shadow_for(p)),
            )
            .show(ctx, |ui| {
                ui.set_width(480.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(if ed.id.is_some() { t.link } else { t.new_link }).font(theme::medium(20.0)).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                        if kit::icon_button(ui, r, Id::unique("ed-close"), kit::icon_close, t.close_esc, false, p).clicked() {
                            close = true;
                        }
                        if let Some(id) = ed.id {
                            let (r, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                            if kit::icon_button(ui, r, Id::unique("ed-open"), kit::icon_external, t.open_browser, false, p).clicked() {
                                win::open_url(&ed.url);
                            }
                            let _ = id;
                        }
                    });
                });
                ui.add_space(8.0);

                theme::section(ui, t.address, p);
                let url_resp = kit::text_field(ui, &mut ed.url, "https://", Some(kit::icon_link), Id::unique("ed-url"), p);
                if ed.focus_pending {
                    if ed.url.trim().is_empty() {
                        url_resp.request_focus();
                    } else {
                        ui.memory_mut(|m| m.request_focus(Id::unique("ed-title")));
                    }
                    ed.focus_pending = false;
                }
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    theme::section(ui, t.title, p);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ed.fetch.is_some() {
                            ui.label(RichText::new(t.loading).font(theme::reg(12.0)).color(p.muted));
                        } else if theme::button(ui, t.take_from_site, Btn::Link, p).clicked() {
                            match urlx::extract_url(&ed.url) {
                                Some(u) => {
                                    let slot = Arc::new(Mutex::new(None));
                                    let s2 = slot.clone();
                                    let c2 = ctx.clone();
                                    std::thread::spawn(move || {
                                        *s2.lock().unwrap() = Some(win::fetch_title(&u));
                                        c2.request_repaint();
                                    });
                                    ed.fetch = Some(slot);
                                    ed.error = None;
                                }
                                None => ed.error = Some(t.err_enter_url.into()),
                            }
                        }
                    });
                });
                let hint = if ed.id.is_none() && fetch_on { t.title_auto } else { t.title_ph };
                let title_resp = kit::text_field(ui, &mut ed.title, hint, None, Id::unique("ed-title"), p);
                ui.add_space(8.0);

                theme::section(ui, t.description, p);
                kit::multiline_field(ui, &mut ed.desc, t.description_ph, 3, Id::unique("ed-desc"), p);
                ui.add_space(8.0);

                theme::section(ui, t.folder, p);
                let resp = kit::dropdown_button(ui, &folder_label, Some(if ed.folder.is_some() { kit::icon_folder } else { kit::icon_inbox }), ui.available_width(), Id::unique("ed-folder"), p);
                Popup::menu(&resp).frame(kit::menu_frame(p)).width(resp.rect.width()).show(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ScrollArea::vertical().id_salt("ed-folder-list").max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
                        if kit::menu_item(ui, t.no_folder, Some(kit::icon_inbox), ed.folder.is_none(), false, p).clicked() {
                            ed.folder = None;
                            ui.close();
                        }
                        for (id, name) in &folders {
                            if kit::menu_item(ui, name, Some(kit::icon_folder), ed.folder == Some(*id), false, p).clicked() {
                                ed.folder = Some(*id);
                                ui.close();
                            }
                        }
                    });
                });

                if let Some(err) = &ed.error {
                    ui.label(RichText::new(err).font(theme::reg(13.0)).color(kit::danger(p)));
                }
                ui.add_space(16.0);

                let enter = (url_resp.lost_focus() || title_resp.lost_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
                let ctrl_enter = ui.input(|i| i.modifiers.command && i.key_pressed(Key::Enter));
                if enter || ctrl_enter {
                    save = true;
                }

                let h = Btn::Primary.height();
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
                let save_r = Rect::from_min_max(pos2(row.right() - 112.0, row.top()), row.max);
                let cancel_r = Rect::from_min_size(pos2(save_r.left() - 104.0, row.top()), vec2(96.0, h));
                if theme::button_at(ui, save_r, Id::unique("ed-save"), if ed.id.is_some() { t.save } else { t.add }, Btn::Primary, p).clicked() {
                    save = true;
                }
                if theme::button_at(ui, cancel_r, Id::unique("ed-cancel"), t.cancel, Btn::Secondary, p).clicked() {
                    close = true;
                }
                if ed.id.is_some() {
                    let del_r = Rect::from_min_size(row.min, vec2(96.0, h));
                    let resp = ui.interact(del_r, Id::unique("ed-del"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                    let col = theme::mix(kit::danger(p).gamma_multiply(0.85), kit::danger(p), theme::fade(ui, Id::unique("ed-del-fade"), resp.hovered()));
                    kit::icon_trash(ui.painter(), pos2(del_r.left() + 8.0, del_r.center().y), col);
                    ui.painter().text(pos2(del_r.left() + 24.0, del_r.center().y), Align2::LEFT_CENTER, t.delete, theme::medium(14.0), col);
                    if resp.clicked() {
                        delete = true;
                    }
                }
            });
        if modal.should_close() {
            close = true;
        }
        // While the "Delete?" dialog is on top, the editor ignores keys and clicks; nothing is lost if it is cancelled.
        if self.confirm.is_some() {
            return;
        }

        if delete {
            if let Some(id) = ed.id {
                self.confirm = Some(Confirm::Link(id));
            }
            return;
        }
        if save {
            let Some(url) = urlx::extract_url(&ed.url) else {
                ed.error = Some(t.err_not_url.into());
                return;
            };
            if let Some(other) = st.find_url(&url).filter(|o| Some(*o) != ed.id) {
                let title = st.link(other).map(|l| l.title.clone()).unwrap_or_default();
                ed.error = Some(t.err_duplicate.replace("{t}", &win::ellipsize(&title, 50)));
                return;
            }
            let title = ed.title.trim().to_string();
            let desc = ed.desc.trim().to_string();
            match ed.id {
                Some(id) => {
                    let url_changed = st.link(id).is_some_and(|l| l.url != url);
                    let title_changed = title != ed.orig_title;
                    if let Some(l) = st.link_mut(id) {
                        l.url = url.clone();
                        if title.is_empty() {
                            l.title = urlx::fallback_title(&url);
                            l.auto_title = true;
                        } else if title_changed {
                            l.title = title;
                            l.auto_title = false;
                        }
                        l.description = desc;
                        l.folder = ed.folder;
                    }
                    st.touch();
                    if url_changed && fetch_on && st.link(id).is_some_and(|l| l.auto_title) {
                        win::fetch_title_async(self.store.clone(), ctx.clone(), id, url, None);
                    }
                }
                None => {
                    if let Added::New(id) = st.add_url(&url, Some(ed.folder)) {
                        if let Some(l) = st.link_mut(id) {
                            if !title.is_empty() {
                                l.title = title;
                                l.auto_title = false;
                            }
                            l.description = desc;
                        }
                        st.save_now();
                        if fetch_on && st.link(id).is_some_and(|l| l.auto_title) {
                            win::fetch_title_async(self.store.clone(), ctx.clone(), id, url, None);
                        }
                    }
                }
            }
            self.editor = None;
            return;
        }
        if close {
            self.editor = None;
        }
    }

    /// "Delete?" for a folder or a link: the same dialog, different wording.
    fn confirm_modal(&mut self, ctx: &egui::Context, st: &mut Store, p: &Pal, now: f64) {
        let t = strings::s();
        let Some(c) = self.confirm else { return };
        let answer = match c {
            Confirm::Folder(fid) => {
                let Some(name) = st.folder(fid).map(|f| f.name.clone()) else {
                    self.confirm = None;
                    return;
                };
                let n = st.count_deep(fid);
                let subs = st.subtree(fid).len() - 1;
                kit::confirm_dialog(ctx, p, &t.delete_folder_q.replace("{name}", &name), t.delete, |ui| {
                    if subs > 0 {
                        theme::hint(ui, &t.subfolders_deleted.replace("{subs}", &pl(subs, &t.folders_pl)), p);
                    }
                    if n > 0 {
                        theme::hint(ui, &t.links_move_out.replace("{links}", &pl(n, &t.links)), p);
                    } else if subs == 0 {
                        theme::hint(ui, t.folder_is_empty, p);
                    }
                })
            }
            Confirm::Link(id) => {
                let Some((title, url)) = st.link(id).map(|l| (l.title.clone(), urlx::pretty(&l.url))) else {
                    self.confirm = None;
                    return;
                };
                kit::confirm_dialog(ctx, p, t.delete_link_q, t.delete, |ui| {
                    ui.add(egui::Label::new(RichText::new(title).font(theme::medium(14.0)).color(p.text)).truncate());
                    ui.add(egui::Label::new(RichText::new(url).font(theme::mono(12.0)).color(p.muted)).truncate());
                })
            }
        };
        match resolve_confirm(&mut self.confirm, st, answer) {
            Some(Deleted::Folder(fid)) => {
                if self.page == Page::Folder(fid) {
                    self.page = Page::All;
                }
            }
            Some(Deleted::Link(l)) => {
                // Deleted from the editor: it closes with the link.
                if self.editor.as_ref().is_some_and(|e| e.id == Some(l.id)) {
                    self.editor = None;
                }
                self.toast = Some(Toast { text: t.deleted.replace("{t}", &win::ellipsize(&l.title, 40)), undo: Some(l), edit: None, at: now });
            }
            None => {}
        }
    }

    /// "Move to...": pick a new parent for a folder, or a folder for a link.
    fn move_modal(&mut self, ctx: &egui::Context, st: &mut Store, p: &Pal) {
        let t = strings::s();
        let Some(mv) = self.mover.as_mut() else { return };
        let subject = mv.subject;
        let Ok(cur) = move_current(st, subject) else {
            self.mover = None;
            return;
        };
        let name = match subject {
            MoveSubject::Folder(f) => st.folder_name(Some(f)),
            MoveSubject::Link(l) => st.link(l).map(|l| l.title.clone()).unwrap_or_default(),
        };
        let top_label = match subject {
            MoveSubject::Folder(_) => t.top_level,
            MoveSubject::Link(_) => t.no_folder,
        };
        let targets = move_targets(st, subject);
        let searchable = targets.len() > 8;
        let q = mv.query.trim().to_lowercase();
        let searching = searchable && !q.is_empty();
        // Room: the window minus margins, title, search field and the button row, so the whole dialog fits.
        let list_h = (ctx.content_rect().height() - 40.0 - 48.0 - 36.0 - 16.0 - 44.0 - if searchable { 44.0 } else { 0.0 } - 16.0).clamp(120.0, 320.0);
        let mut pick: Option<Option<FolderId>> = None;
        let mut close = false;
        let fresh = mv.fresh;
        let search_id = Id::unique("mv-search");
        if fresh && searchable {
            ctx.memory_mut(|m| m.request_focus(search_id));
        }
        let modal = egui::Modal::new(Id::unique("move-folder"))
            .backdrop_color(Color32::from_black_alpha(130))
            .frame(kit::modal_frame(p))
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.add(egui::Label::new(RichText::new(t.move_folder_to.replace("{name}", &win::ellipsize(&name, 28))).font(theme::medium(20.0)).color(p.text)).truncate());
                if searchable {
                    kit::text_field(ui, &mut mv.query, t.find_folder_ph, Some(kit::icon_search), search_id, p);
                }
                ui.add_space(4.0);
                ScrollArea::vertical().id_salt("move-targets").max_height(list_h).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    if !searching || top_label.to_lowercase().contains(&q) {
                        let r = kit::menu_item_indented(ui, top_label, Some(kit::icon_inbox), cur.is_none(), false, 0.0, p);
                        if r.clicked() {
                            pick = Some(None);
                        }
                        if fresh && cur.is_none() {
                            r.scroll_to_me(Some(egui::Align::Center));
                        }
                    }
                    for (id, level) in &targets {
                        let (label, indent) = if searching { (st.folder_path(*id), 0.0) } else { (st.folder_name(Some(*id)), *level as f32 * kit::TREE_STEP) };
                        if searching && !label.to_lowercase().contains(&q) {
                            continue;
                        }
                        let r = kit::menu_item_indented(ui, &label, Some(kit::icon_folder), cur == Some(*id), false, indent, p);
                        if r.clicked() {
                            pick = Some(Some(*id));
                        }
                        if fresh && cur == Some(*id) {
                            r.scroll_to_me(Some(egui::Align::Center));
                        }
                    }
                });
                ui.add_space(8.0);
                let h = Btn::Primary.height();
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
                let cancel_r = Rect::from_min_size(pos2(row.right() - 96.0, row.top()), vec2(96.0, h));
                if theme::button_at(ui, cancel_r, Id::unique("mv-cancel"), t.cancel, Btn::Secondary, p).clicked() {
                    close = true;
                }
            });
        mv.fresh = false;
        if modal.should_close() {
            close = true;
        }
        if let Some(target) = pick {
            apply_move(st, subject, target);
            close = true;
        }
        if close {
            self.mover = None;
        }
    }

    fn toast(&mut self, ctx: &egui::Context, st: &mut Store, p: &Pal, now: f64) {
        let tr = strings::s();
        let Some(t) = &self.toast else { return };
        let age = now - t.at;
        let life = 5.0;
        if age > life {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(50));
        let a = (age / 0.2).min(1.0).min((life - age) / 0.3) as f32;
        let screen = ctx.content_rect();
        let mut undo = false;
        let mut edit = None;
        egui::Area::new(Id::unique("toast"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -24.0 + (1.0 - a) * 8.0))
            .show(ctx, |ui| {
                ui.multiply_opacity(a);
                Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0, p.line_hi))
                    .corner_radius(theme::R_CARD)
                    .inner_margin(Margin { left: 16, right: 8, top: 8, bottom: 8 })
                    .shadow(theme::shadow_for(p))
                    .show(ui, |ui| {
                        ui.set_max_width(screen.width() - 80.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&t.text).font(theme::reg(14.0)).color(p.text));
                            ui.add_space(8.0);
                            let label = if t.undo.is_some() { Some(tr.undo) } else if t.edit.is_some() { Some(tr.edit) } else { None };
                            if let Some(label) = label {
                                if theme::button(ui, label, Btn::Small, p).clicked() {
                                    if t.undo.is_some() {
                                        undo = true;
                                    } else {
                                        edit = t.edit;
                                    }
                                }
                            } else {
                                ui.add_space(8.0);
                            }
                        });
                    });
            });
        if undo {
            if let Some(l) = self.toast.take().and_then(|t| t.undo) {
                st.restore_link(l);
            }
        }
        if let Some(id) = edit {
            self.toast = None;
            self.open_editor(st, Some(id), None);
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context, st: &mut Store, now: f64) {
        if self.editor.is_some() || self.confirm.is_some() || self.mover.is_some() {
            return;
        }
        let typing = ctx.memory(|m| m.focused().is_some());
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            if self.page == Page::Settings {
                self.page = Page::All;
            }
            ctx.memory_mut(|m| m.request_focus(Id::unique("search")));
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::N)) {
            let clip = self.hub.clip_url.lock().unwrap().clone().filter(|u| st.find_url(u).is_none());
            self.open_editor(st, None, clip);
        }
        if !typing {
            let pasted = ctx.input(|i| i.events.iter().find_map(|e| if let egui::Event::Paste(s) = e { Some(s.clone()) } else { None }));
            if let Some(text) = pasted {
                match urlx::extract_url(&text) {
                    Some(url) => self.quick_save(st, &url, now),
                    None => self.toast = Some(Toast { text: strings::s().no_link_in_clipboard.into(), undo: None, edit: None, at: now }),
                }
            }
        }
    }

    fn draw(&mut self, ui: &mut Ui, st: &mut Store, p: &Pal) {
        let ctx = ui.ctx().clone();
        let now = Self::now(ui);
        if let Page::Folder(f) = self.page
            && st.folder(f).is_none()
        {
            self.page = Page::All;
        }
        self.handle_keys(&ctx, st, now);

        let side = egui::Panel::left("sidebar")
            .exact_size(264.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.sidebar).stroke(Stroke::NONE).inner_margin(Margin { left: 16, right: 16, top: 20, bottom: 16 }))
            .show(ui, |ui| self.sidebar(ui, st, p));
        // Hairline between the sidebar and the page.
        let edge = side.response.rect;
        ui.painter().vline(edge.right() - 0.5, edge.y_range(), Stroke::new(1.0, p.line));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin { left: 32, right: 24, top: 24, bottom: 0 }))
            .show(ui, |ui| {
                if let Some(err) = st.load_error.clone().map(|e| strings::s().library_broken.replace("{e}", &e.detail).replace("{name}", &e.backup)) {
                    let r = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover()).0;
                    ui.painter().rect(r, theme::R_CONTROL as f32, theme::alpha(kit::danger(p), 28), Stroke::new(1.0, theme::alpha(kit::danger(p), 120)), StrokeKind::Inside);
                    ui.painter().text(pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, win::ellipsize(&err, 120), theme::reg(13.0), p.text);
                    if ui.interact(r, Id::unique("load-err"), Sense::click()).clicked() {
                        st.load_error = None;
                    }
                    ui.add_space(12.0);
                }
                if self.page == Page::Settings {
                    self.settings(ui, st, p);
                } else {
                    self.library(ui, st, p);
                }
            });

        // Ghost of the dragged link next to the cursor.
        if let Some(d) = DragAndDrop::payload::<LinkDrag>(&ctx)
            && let Some(pos) = ctx.pointer_interact_pos()
            && let Some(l) = st.link(d.0)
        {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
            let painter = ctx.layer_painter(egui::LayerId::new(Order::Tooltip, Id::unique("drag-ghost")));
            let g = painter.layout_no_wrap(win::ellipsize(&l.title, 40), theme::medium(13.0), p.text);
            let r = Rect::from_min_size(pos + vec2(12.0, 8.0), g.size() + vec2(24.0, 16.0));
            painter.add(theme::shadow_for(p).as_shape(r, 8.0));
            painter.rect(r, theme::R_CONTROL as f32, p.raised_hi, Stroke::new(1.0, p.line_hi), StrokeKind::Inside);
            painter.galley(r.min + vec2(12.0, 8.0), g, p.text);
        }

        // Ghost of the dragged folder.
        if let Some(fid) = self.folder_drag
            && let Some(pos) = ctx.pointer_latest_pos()
            && let Some(f) = st.folder(fid)
        {
            let painter = ctx.layer_painter(egui::LayerId::new(Order::Tooltip, Id::unique("folder-ghost")));
            let g = painter.layout_no_wrap(win::ellipsize(&f.name, 28), theme::medium(13.0), p.text);
            let r = Rect::from_min_size(pos + vec2(12.0, 8.0), g.size() + vec2(24.0, 16.0));
            painter.add(theme::shadow_for(p).as_shape(r, 8.0));
            painter.rect(r, theme::R_CONTROL as f32, p.raised_hi, Stroke::new(1.0, p.accent), StrokeKind::Inside);
            painter.galley(r.min + vec2(12.0, 8.0), g, p.text);
        }

        self.editor_modal(&ctx, st, p);
        self.confirm_modal(&ctx, st, p, now);
        self.move_modal(&ctx, st, p);
        self.toast(&ctx, st, p, now);
    }
}

/// Link card. Returns the action: open / copy / edit / delete / move-to.
fn link_card(
    ui: &mut Ui,
    l: &Link,
    q: &Query,
    show_folder: bool,
    folder_name: String,
    p: &Pal,
) -> Option<&'static str> {
    let t = strings::s();
    let w = ui.available_width();
    let pad = 16.0;
    let badge = 36.0;
    let x0 = pad + badge + 12.0;
    let right_w = 160.0;
    let text_w = (w - x0 - right_w - pad).max(120.0);

    let desc = l.description.trim();
    let desc_galley = (!desc.is_empty()).then(|| {
        let mut job = highlighted(desc, q, theme::reg(13.0), p.text2, p);
        job.wrap = TextWrapping { max_width: w - x0 - pad, max_rows: 2, break_anywhere: false, overflow_character: Some('…') };
        ui.painter().layout_job(job)
    });
    let h = 64.0 + desc_galley.as_ref().map_or(0.0, |g| g.size().y + 4.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let id = Id::unique(("card", l.id));
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    if resp.drag_started() {
        resp.dnd_set_drag_payload(LinkDrag(l.id));
    }
    // Not `resp.hovered()`: over the action buttons the buttons take the hover themselves,
    // the card stops counting as hovered and the buttons vanish before they can be clicked.
    let hovered = ui.rect_contains_pointer(rect) || resp.context_menu_opened();
    let hot = theme::fade(ui, id.with("hover"), hovered);
    let mut out = None;

    let painter = ui.painter();
    painter.rect(rect, theme::R_CARD as f32, theme::mix(p.card, p.raised, hot), Stroke::new(1.0, theme::mix(p.line, p.line_hi, hot)), StrokeKind::Inside);

    // Domain monogram: one quiet tint per folder.
    let domain = urlx::domain(&l.url);
    let br = Rect::from_min_size(rect.min + vec2(pad, 14.0), vec2(badge, badge));
    kit::monogram(painter, br, &kit::badge_letter(&domain), l.folder, p);

    // Title and address.
    let mut tj = highlighted(&l.title, q, theme::medium(14.0), p.text, p);
    tj.wrap = TextWrapping { max_width: text_w, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let tg = painter.layout_job(tj);
    painter.galley(rect.min + vec2(x0, 12.0), tg, p.text);
    let mut uj = highlighted(&urlx::pretty(&l.url), q, theme::mono(12.0), p.muted, p);
    uj.wrap = TextWrapping { max_width: text_w, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let ug = painter.layout_job(uj);
    painter.galley(rect.min + vec2(x0, 34.0), ug, p.muted);
    if let Some(g) = desc_galley {
        painter.galley(rect.min + vec2(x0, 58.0), g, p.text2);
    }

    // On the right: date and folder, buttons on hover.
    if hovered {
        let size = 28.0;
        let mut x = rect.right() - pad - size;
        let y = rect.top() + 12.0;
        let buttons: [(IconFn, &str, &'static str, bool); 4] = [
            (kit::icon_trash, t.delete, "delete", true),
            (kit::icon_edit, t.edit_tip, "edit", false),
            (kit::icon_copy, t.copy_link, "copy", false),
            (kit::icon_external, t.open_browser, "open", false),
        ];
        for (icon, tip, act, danger) in buttons {
            let r = Rect::from_min_size(pos2(x, y), vec2(size, size));
            if kit::icon_button(ui, r, id.with(act), icon, tip, danger, p).clicked() {
                out = Some(act);
            }
            x -= size + 4.0;
        }
    } else {
        painter.text(pos2(rect.right() - pad, rect.top() + 12.0), Align2::RIGHT_TOP, fmt_date(l.added), theme::mono(12.0), p.muted);
        if show_folder && l.folder.is_some() {
            let g = painter.layout_no_wrap(win::ellipsize(&folder_name, 18), theme::reg(12.0), p.muted);
            let right = rect.right() - pad;
            kit::icon_folder(&painter.with_clip_rect(rect), pos2(right - g.size().x - 16.0, rect.top() + 42.0), p.muted);
            painter.galley(pos2(right - g.size().x, rect.top() + 42.0 - g.size().y / 2.0), g, p.muted);
        }
    }

    if out.is_none() && resp.clicked() {
        out = Some("open");
    }
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    resp.context_menu(|ui| {
        let move_label = format!("{}\u{2026}", t.move_to);
        kit::fit_menu(ui, &[t.open_browser, t.copy_link, t.edit_menu, &move_label, t.delete], 180.0, 280.0);
        if kit::menu_item(ui, t.open_browser, Some(kit::icon_external), false, false, p).clicked() {
            out = Some("open");
            ui.close();
        }
        if kit::menu_item(ui, t.copy_link, Some(kit::icon_copy), false, false, p).clicked() {
            out = Some("copy");
            ui.close();
        }
        if kit::menu_item(ui, t.edit_menu, Some(kit::icon_edit), false, false, p).clicked() {
            out = Some("edit");
            ui.close();
        }
        if kit::menu_item(ui, &move_label, Some(kit::icon_move_to), false, false, p).clicked() {
            out = Some("move-to");
            ui.close();
        }
        kit::menu_separator(ui, p);
        if kit::menu_item(ui, t.delete, Some(kit::icon_trash), false, true, p).clicked() {
            out = Some("delete");
            ui.close();
        }
    });
    out
}

/// Text with the search matches highlighted.
fn highlighted(text: &str, q: &Query, font: egui::FontId, color: Color32, p: &Pal) -> LayoutJob {
    let mut job = LayoutJob::default();
    let normal = TextFormat { font_id: font.clone(), color, ..Default::default() };
    let hl_font = if font.family == egui::FontFamily::Proportional { theme::medium(font.size) } else { font.clone() };
    let hl = TextFormat { font_id: hl_font, color: p.accent, ..Default::default() };
    let mut pos = 0;
    for (s, e) in q.highlights(text) {
        if s > pos {
            job.append(&text[pos..s], 0.0, normal.clone());
        }
        job.append(&text[s..e], 0.0, hl.clone());
        pos = e;
    }
    if pos < text.len() {
        job.append(&text[pos..], 0.0, normal);
    }
    job
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.updater.is_busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        // A self-update has started the new version: save and quit by the tray's normal path.
        if self.updater.should_exit() {
            if let Ok(mut st) = self.store.lock() {
                st.save_now();
            }
            win::post_tray(win::WM_APP_QUIT);
        }
        self.frames += 1;
        if self.background_start && self.frames <= 2 {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }

        // Closing the window sends it to the tray.
        if ctx.input(|i| i.viewport().close_requested()) && win::has_tray() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            let mut st = self.store.lock().unwrap();
            if !st.lib.settings.tray_hint_shown {
                st.lib.settings.tray_hint_shown = true;
                st.touch();
                drop(st);
                win::notify(strings::s().tray_title, strings::s().tray_body);
            }
        }

        let events: Vec<Event> = std::mem::take(&mut *self.hub.events.lock().unwrap());
        for e in events {
            self.background_start = false;
            self.show_window(ctx);
            if let Event::Draft(url, folder) = e {
                self.drafts.push_back((url, folder));
            } else if let Event::Edit(id) = e {
                let st = self.store.clone();
                let st = st.lock().unwrap();
                self.toast = None;
                self.open_editor(&st, Some(id), None);
            }
        }

        // Never overwrite an unfinished edit when a second offer is accepted.
        if self.editor.is_none() && self.confirm.is_none() && !self.drafts.is_empty() {
            let store = self.store.clone();
            let st = store.lock().unwrap();
            while let Some((url, folder)) = self.drafts.pop_front() {
                if st.find_url(&url).is_some() { continue; }
                self.toast = None;
                self.open_editor(&st, None, Some(url));
                if let Some(editor) = &mut self.editor {
                    editor.folder = folder.filter(|id| st.folder(*id).is_some());
                }
                break;
            }
        }
        let mut st = self.store.lock().unwrap();
        st.flush_if_due();
        if st.is_dirty() {
            ctx.request_repaint_after(Duration::from_millis(450));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let p = Pal::of(ui.visuals().dark_mode);
        let store = self.store.clone();
        {
            let mut st = store.lock().unwrap();
            self.draw(ui, &mut st, &p);
        }
        if let Some(After::Export) = self.after.take() {
            let html = bookmarks_html(&store.lock().unwrap());
            if let Some(path) = rfd::FileDialog::new()
                .set_title(strings::s().export_dialog)
                .set_file_name("save-urls-bookmarks.html")
                .add_filter(strings::s().export_filter, &["html"])
                .save_file()
            {
                let ok = std::fs::write(&path, html).is_ok();
                let now = ui.input(|i| i.time);
                self.toast = Some(Toast {
                    text: if ok { strings::s().bookmarks_saved.into() } else { strings::s().write_failed.into() },
                    undo: None,
                    edit: None,
                    at: now,
                });
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if let Ok(mut st) = self.store.lock() {
            st.save_now();
        }
    }
}

/// The two switches about what pops up: the copied-link prompt and the notification.
fn notice_rows(ui: &mut egui::Ui, p: &Pal, settings: &mut store::Settings) -> bool {
    let t = strings::s();
    let offer = crate::offer::settings(ui, p, &mut settings.offer_save);
    theme::divider(ui, p);
    let notify = kit::switch_row(ui, p, t.notify_title, t.notify_hint, &mut settings.notify);
    offer || notify
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clicks down the column of switches: each click flips at most one setting, and both can be flipped.
    #[test]
    fn offer_and_notify_switches_are_separate() {
        let ctx = egui::Context::default();
        theme::install(&ctx, Default::default());
        let p = Pal::dark();
        let run = |click: Option<egui::Pos2>, settings: &mut store::Settings| {
            let mut input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0))), ..Default::default() };
            if let Some(pos) = click {
                input.events.push(egui::Event::PointerMoved(pos));
                for pressed in [true, false] {
                    input.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
                }
            }
            let (mut right, mut changed) = (0.0, false);
            let mut out = ctx.run_ui(input, |ui| {
                right = ui.max_rect().right();
                changed = notice_rows(ui, &p, settings);
            });
            out.textures_delta.clear();
            (right, changed)
        };
        let before = store::Settings::default();
        let (mut offer_hit, mut notify_hit) = (false, false);
        for y in (0..200).step_by(4) {
            let mut after = before.clone();
            let (right, _) = run(None, &mut after);
            let (_, changed) = run(Some(egui::pos2(right - 20.0, y as f32)), &mut after);
            let (offer, notify) = (after.offer_save != before.offer_save, after.notify != before.notify);
            assert!(!(offer && notify), "one click at y={y} flipped both");
            assert_eq!(changed, offer || notify, "y={y}");
            offer_hit |= offer;
            notify_hit |= notify;
        }
        assert!(offer_hit && notify_hit, "offer {offer_hit}, notify {notify_hit}");
        // The macOS strings use this sign: the bundled fonts must have it.
        assert!(ctx.fonts_mut(|f| f.has_glyph(&theme::reg(13.0), '⌘')));
    }

    #[test]
    fn accent_is_readable_in_both_themes() {
        theme::set_accent(ACCENT);
        let problems = theme::accent_problems();
        assert!(problems.is_empty(), "{problems:?}");
    }

    fn store_with_link() -> (Store, LinkId, FolderId) {
        let mut st = Store::load_from(None);
        let f = st.add_folder("Work");
        let Added::New(l) = st.add_url("https://example.com/a", None) else { panic!() };
        (st, l, f)
    }

    #[test]
    fn link_stays_until_delete_is_confirmed() {
        let (mut st, l, _) = store_with_link();
        let mut slot = Some(Confirm::Link(l));
        assert!(resolve_confirm(&mut slot, &mut st, Answer::Pending).is_none());
        assert!(st.link(l).is_some() && slot.is_some());
        assert!(resolve_confirm(&mut slot, &mut st, Answer::Cancel).is_none());
        assert!(st.link(l).is_some() && slot.is_none());
        let mut slot = Some(Confirm::Link(l));
        assert!(matches!(resolve_confirm(&mut slot, &mut st, Answer::Confirm), Some(Deleted::Link(_))));
        assert!(st.link(l).is_none() && slot.is_none());
    }

    #[test]
    fn folder_stays_until_delete_is_confirmed() {
        let (mut st, _, f) = store_with_link();
        let mut slot = Some(Confirm::Folder(f));
        resolve_confirm(&mut slot, &mut st, Answer::Cancel);
        assert!(st.folder(f).is_some());
        let mut slot = Some(Confirm::Folder(f));
        assert!(matches!(resolve_confirm(&mut slot, &mut st, Answer::Confirm), Some(Deleted::Folder(_))));
        assert!(st.folder(f).is_none());
    }

    #[test]
    fn link_moves_into_a_folder_and_out_again() {
        let (mut st, l, f) = store_with_link();
        let subject = MoveSubject::Link(l);
        assert_eq!(move_current(&st, subject), Ok(None));
        apply_move(&mut st, subject, Some(f));
        assert_eq!(move_current(&st, subject), Ok(Some(f)));
        apply_move(&mut st, subject, None);
        assert_eq!(move_current(&st, subject), Ok(None));
    }

    #[test]
    fn move_targets_for_links_list_every_folder_and_for_folders_only_valid_ones() {
        let (mut st, l, f) = store_with_link();
        let sub = st.add_folder_in("Sub", Some(f)).unwrap();
        let other = st.add_folder("Other");
        let all: Vec<_> = move_targets(&st, MoveSubject::Link(l)).into_iter().map(|(id, lv)| (id, lv)).collect();
        assert_eq!(all, vec![(f, 0), (sub, 1), (other, 0)]);
        let for_folder: Vec<_> = move_targets(&st, MoveSubject::Folder(f)).into_iter().map(|(id, _)| id).collect();
        assert_eq!(for_folder, vec![other]);
        // Cancel path: nothing applied, nothing changed.
        assert_eq!(move_current(&st, MoveSubject::Link(l)), Ok(None));
    }
}
