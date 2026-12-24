#![allow(clippy::too_many_arguments)]

mod editor;
mod html_view;
mod integration;
mod shell_io;
mod splitter;
mod ui;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use app::{
    AppCore, DocumentView, EditorInput, Effect, Event as CoreEvent, ModalView, ShellOp,
    ShellResult, ThemePreference, UserEvent, ViewModel,
};
use crux_core::{Core, RequestHandle};
use editor::{EditorEvent, EditorTheme, ImageState, editor_id};
use html_view::{HtmlViewerEvent, html_viewer_id};
use iced::advanced::widget::Id;
use iced::futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use iced::futures::{SinkExt, StreamExt};
use iced::keyboard::{self, key};
use iced::widget::operation;
use iced::window;
use iced::{Element, Event, Size, Subscription, Task};

use shell_io::{BridgeEvent, ImageOutcome, IpcServer};

pub(crate) const APP_ID: &str = "io.github.mdvault.MDVault";
pub(crate) const MODAL_INPUT_ID: &str = "mdvault.modal.input";
pub(crate) const LINK_INPUT_ID: &str = "mdvault.link.input";

pub(crate) fn modal_input_id() -> Id {
    Id::new(MODAL_INPUT_ID)
}

pub(crate) fn link_input_id() -> Id {
    Id::new(LINK_INPUT_ID)
}

static BRIDGE_RX: OnceLock<Mutex<Option<UnboundedReceiver<BridgeEvent>>>> = OnceLock::new();

struct Prepared {
    cli_path: Option<PathBuf>,
    ipc_server: Option<IpcServer>,
    bridge_tx: UnboundedSender<BridgeEvent>,
}

fn print_help() {
    println!(
        "MD Vault {}\nEdit Markdown notes and view local HTML pages read-only.\n\nUsage: md-vault [OPTIONS] [FILE]\n\nArguments:\n  FILE                            Markdown or HTML document to open read-only\n\nOptions:\n  -h, --help                      Show this help\n  -V, --version                   Show version\n      --integrate-desktop         Install a per-user launcher for this AppImage\n      --remove-desktop-integration\n                                  Remove the per-user AppImage launcher",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() -> iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let mut cli_path: Option<PathBuf> = None;
    let mut positional_only = false;
    for arg in std::env::args_os().skip(1) {
        if !positional_only {
            match arg.to_str() {
                Some("-h") | Some("--help") => {
                    print_help();
                    return Ok(());
                }
                Some("-V") | Some("--version") => {
                    println!("md-vault {}", env!("CARGO_PKG_VERSION"));
                    return Ok(());
                }
                Some("--integrate-desktop") => match integration::integrate_desktop() {
                    Ok(path) => {
                        println!("Installed desktop entry: {}", path.display());
                        return Ok(());
                    }
                    Err(message) => {
                        eprintln!("md-vault: {message}");
                        std::process::exit(1);
                    }
                },
                Some("--remove-desktop-integration") => {
                    match integration::remove_desktop_integration() {
                        Ok(removed) => {
                            if removed.is_empty() {
                                println!("No MD Vault desktop integration was installed.");
                            } else {
                                println!("Removed {} desktop integration files.", removed.len());
                            }
                            return Ok(());
                        }
                        Err(message) => {
                            eprintln!("md-vault: {message}");
                            std::process::exit(1);
                        }
                    }
                }
                Some("--") => {
                    positional_only = true;
                    continue;
                }
                Some(text) if text.starts_with('-') => continue,
                _ => {}
            }
        }
        if cli_path.is_none() {
            cli_path = Some(PathBuf::from(arg));
        }
    }
    let initial_file = cli_path.map(|path| {
        if path.is_absolute() {
            path
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(path)
        }
    });

    let (bridge_tx, bridge_rx) = iced::futures::channel::mpsc::unbounded();
    let ipc = shell_io::ipc_start(bridge_tx.clone(), initial_file.as_deref());
    let ipc_server = match ipc {
        shell_io::IpcStart::Forwarded => return Ok(()),
        shell_io::IpcStart::Server(server) => Some(server),
        shell_io::IpcStart::Disabled => None,
    };
    let _ = BRIDGE_RX.set(Mutex::new(Some(bridge_rx)));

    let prepared = Arc::new(Mutex::new(Some(Prepared {
        cli_path: initial_file,
        ipc_server,
        bridge_tx,
    })));

    let dev_screenshot = std::env::var("MDVAULT_SCREENSHOT").ok().map(PathBuf::from);
    let dev_exit = std::env::var("MDVAULT_DEV_EXIT").is_ok();

    iced::daemon(
        move || {
            let prepared = prepared
                .lock()
                .expect("prepared lock")
                .take()
                .expect("boot once");
            Shell::boot(prepared, dev_screenshot.clone(), dev_exit)
        },
        Shell::update,
        Shell::view,
    )
    .title(|shell: &Shell, _| shell.title())
    .theme(|shell: &Shell, _| shell.theme())
    .subscription(Shell::subscription)
    .run()
}

fn open_window(size: Size) -> Task<Message> {
    let (_, opened) = window::open(window::Settings {
        size,
        min_size: Some(Size::new(820.0, 560.0)),
        exit_on_close_request: false,
        icon: load_window_icon(),
        platform_specific: window::settings::PlatformSpecific {
            application_id: APP_ID.to_owned(),
            ..Default::default()
        },
        ..Default::default()
    });
    opened.discard()
}

fn load_window_icon() -> Option<window::Icon> {
    const ICON_PNG: &[u8] = include_bytes!(
        "../../../packaging/icons/hicolor/128x128/apps/io.github.mdvault.MDVault.png"
    );
    let image = image::load_from_memory(ICON_PNG).ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    window::icon::from_rgba(image.into_raw(), width, height).ok()
}

#[derive(Debug, Clone)]
pub(crate) enum RuntimeMsg {
    Resized(Size),
    Focused,
    Unfocused,
}

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Core(UserEvent),
    Editor {
        doc_key: u64,
        event: EditorEvent,
    },
    Html {
        doc_key: u64,
        event: HtmlViewerEvent,
    },
    EffectDone {
        id: u64,
        result: ShellResult,
    },
    Bridge(BridgeEvent),
    ImageLoaded {
        doc_key: u64,
        src: String,
        outcome: ImageOutcome,
    },
    OpenWindow(iced::theme::Mode),
    SystemTheme(iced::theme::Mode),
    Runtime(RuntimeMsg),
    Key(keyboard::Event),
    ToggleOptions,
    ToggleSidebar,
    TreeScrolled(iced::widget::scrollable::Viewport),
    SplitterPressed,
    SplitterMoved(f32),
    SplitterReleased,
    DevStart,
    DevWindow(Option<window::Id>),
    DevScreenshot(window::Screenshot),
}

pub(crate) struct Shell {
    pub(crate) core: Core<AppCore>,
    pub(crate) view: ViewModel,
    pub(crate) pending: HashMap<u64, RequestHandle<ShellResult>>,
    pub(crate) next_effect_id: u64,
    pub(crate) watcher_stop: Option<Arc<AtomicBool>>,
    pub(crate) ipc_server: Option<IpcServer>,
    bridge_tx: UnboundedSender<BridgeEvent>,
    pub(crate) editor_theme: EditorTheme,
    pub(crate) theme: iced::Theme,
    pub(crate) system_theme: iced::theme::Mode,
    options_open: bool,
    sidebar_hidden: bool,
    tree_viewport: Option<iced::widget::scrollable::Viewport>,
    pub(crate) splitter_preview: Option<f32>,
    pub(crate) window_size: Size,
    pub(crate) images: HashMap<(u64, String), ImageState>,
    pub(crate) active_images: HashMap<String, ImageState>,
    pub(crate) images_started: HashSet<(u64, String)>,
    pub(crate) images_rev: u64,
    pub(crate) current_doc_key: Option<u64>,
    focus_edit_seen: u64,
    last_doc_key: Option<u64>,
    last_editing: bool,
    last_modal: Option<ModalTag>,
    last_link_prompt: bool,
    dev_screenshot: Option<PathBuf>,
    dev_exit: bool,
    dev_window_id: Option<window::Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModalTag {
    NewNote,
    NewFolder,
    Unsaved,
    SaveError,
    Conflict,
    ReloadConfirm,
    SaveCopy,
    WikiMissing,
    WikiChoose,
}

impl ModalTag {
    fn from_view(modal: &ModalView) -> Self {
        match modal {
            ModalView::NewNote { .. } => Self::NewNote,
            ModalView::NewFolder { .. } => Self::NewFolder,
            ModalView::Unsaved { .. } => Self::Unsaved,
            ModalView::SaveError { .. } => Self::SaveError,
            ModalView::Conflict { .. } => Self::Conflict,
            ModalView::ReloadConfirm { .. } => Self::ReloadConfirm,
            ModalView::SaveCopy { .. } => Self::SaveCopy,
            ModalView::WikiMissing { .. } => Self::WikiMissing,
            ModalView::WikiChoose { .. } => Self::WikiChoose,
        }
    }

    fn has_text_input(self) -> bool {
        matches!(self, Self::NewNote | Self::NewFolder | Self::SaveCopy)
    }
}

impl Shell {
    fn boot(
        prepared: Prepared,
        dev_screenshot: Option<PathBuf>,
        dev_exit: bool,
    ) -> (Self, Task<Message>) {
        let width = std::env::var("MDVAULT_WIDTH")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1280.0);
        let height = std::env::var("MDVAULT_HEIGHT")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(840.0);
        let theme = iced::Theme::Light;
        let mut shell = Self {
            core: Core::new_with(AppCore, app::Model::default()),
            view: ViewModel {
                config_loaded: false,
                recents: Vec::new(),
                vault: None,
                document: None,
                modal: None,
                settings: Default::default(),
                notice: None,
                focus_edit_seq: 0,
            },
            pending: HashMap::new(),
            next_effect_id: 1,
            watcher_stop: None,
            ipc_server: prepared.ipc_server,
            bridge_tx: prepared.bridge_tx,
            editor_theme: EditorTheme::light(),
            theme,
            system_theme: iced::theme::Mode::Light,
            options_open: false,
            sidebar_hidden: false,
            tree_viewport: None,
            splitter_preview: None,
            window_size: Size::new(width, height),
            images: HashMap::new(),
            active_images: HashMap::new(),
            images_started: HashSet::new(),
            images_rev: 0,
            current_doc_key: None,
            focus_edit_seen: 0,
            last_doc_key: None,
            last_editing: false,
            last_modal: None,
            last_link_prompt: false,
            dev_screenshot,
            dev_exit,
            dev_window_id: None,
        };

        let startup = shell.handle_core_event(CoreEvent::User(UserEvent::Started {
            initial_file: prepared.cli_path,
        }));
        (shell, startup)
    }

    fn open_window(&mut self, mode: iced::theme::Mode) -> Task<Message> {
        self.system_theme = mode;
        self.apply_theme();
        let open = open_window(self.window_size);
        if self.dev_screenshot.is_some() {
            let delay = std::env::var("MDVAULT_SCREENSHOT_DELAY")
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(700);
            return open.chain(Task::perform(
                async move {
                    std::thread::sleep(Duration::from_millis(delay));
                },
                |_| Message::DevStart,
            ));
        }
        open
    }

    pub(crate) fn title(&self) -> String {
        match &self.view.document {
            Some(DocumentView::Markdown(m)) => format!("{} — MD Vault", m.name),
            Some(DocumentView::Html(h)) => format!("{} — MD Vault", h.name),
            None => "MD Vault".to_owned(),
        }
    }

    pub(crate) fn theme(&self) -> iced::Theme {
        self.theme.clone()
    }

    pub(crate) fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            Subscription::run(bridge_stream),
            iced::system::theme_changes().map(Message::SystemTheme),
            iced::event::listen_with(runtime_event),
        ])
    }

    fn handle_core_event(&mut self, event: CoreEvent) -> Task<Message> {
        let effects = self.core.process_event(event);
        let mut tasks = vec![self.after_core_change()];
        tasks.push(self.dispatch_effects(effects));
        Task::batch(tasks)
    }

    fn resolve_core_request(&mut self, id: u64, result: ShellResult) -> Task<Message> {
        let Some(mut handle) = self.pending.remove(&id) else {
            return Task::none();
        };
        let effects = match self.core.resolve(&mut handle, result) {
            Ok(effects) => effects,
            Err(_) => Vec::new(),
        };
        let mut tasks = vec![self.after_core_change()];
        tasks.push(self.dispatch_effects(effects));
        Task::batch(tasks)
    }

    fn apply_theme(&mut self) {
        let resolved = resolve_theme(self.view.settings.theme, self.system_theme);
        if resolved != self.theme {
            self.theme = resolved;
            self.editor_theme = EditorTheme::for_theme(&self.theme);
        }
    }

    fn doc_focus_state(&self) -> Option<(u64, bool, bool, bool)> {
        match self.view.document.as_ref()? {
            DocumentView::Markdown(m) => {
                Some((m.doc_key, true, m.editing, m.link_prompt.is_some()))
            }
            DocumentView::Html(h) => Some((h.doc_key, false, false, false)),
        }
    }

    fn after_core_change(&mut self) -> Task<Message> {
        let next = self.core.view();
        let mut tasks = Vec::new();
        if !self.sidebar_hidden
            && let Some(vault) = &next.vault
        {
            let previous = self.view.vault.as_ref();
            let switched = previous.is_none_or(|v| v.root != vault.root);
            if switched {
                self.tree_viewport = None;
            }
            if let Some(index) = vault.tree.iter().position(|row| row.selected) {
                let old_row = previous.and_then(|v| v.tree.get(index));
                if switched
                    || old_row.is_none_or(|r| !r.selected || r.path != vault.tree[index].path)
                {
                    tasks.push(self.reveal_row(index));
                }
            } else if switched {
                tasks.push(ui::scroll_tree(0.0));
            }
        }
        // The first visible frame needs both the saved preference and OS mode.
        if next.config_loaded && !self.view.config_loaded {
            tasks.push(iced::system::theme().map(Message::OpenWindow));
        }
        self.view = next;
        self.apply_theme();
        let modal_tag = self.view.modal.as_ref().map(ModalTag::from_view);
        let doc = self.doc_focus_state();
        let focus_edit_changed = self.view.focus_edit_seq != self.focus_edit_seen;
        let changed_doc = self.last_doc_key != doc.map(|d| d.0);
        if modal_tag.is_some() || changed_doc {
            self.options_open = false;
        }
        if focus_edit_changed {
            self.focus_edit_seen = self.view.focus_edit_seq;
            tasks.push(operation::focus(ui::EDIT_ID));
        } else if let Some(tag) = modal_tag {
            if Some(tag) != self.last_modal {
                tasks.push(operation::focus(if tag.has_text_input() {
                    MODAL_INPUT_ID
                } else {
                    ui::CANCEL_ID
                }));
            }
        } else if !self.options_open
            && (changed_doc
                || self.last_modal.is_some()
                || doc.is_some_and(|(_, _, editing, link)| {
                    self.last_editing != editing || self.last_link_prompt != link
                }))
        {
            tasks.push(self.focus_document());
        }

        self.last_modal = modal_tag;
        self.last_doc_key = doc.map(|d| d.0);
        self.last_editing = doc.map(|d| d.2).unwrap_or(false);
        self.last_link_prompt = doc.map(|d| d.3).unwrap_or(false);

        tasks.push(self.refresh_images());
        Task::batch(tasks)
    }

    fn refresh_images(&mut self) -> Task<Message> {
        let doc = match self.view.document.as_ref() {
            Some(DocumentView::Markdown(m)) => Some((
                m.doc_key,
                m.base_dir.clone(),
                if m.unavailable.is_some() {
                    Vec::new()
                } else {
                    m.image_sources.clone()
                },
            )),
            Some(DocumentView::Html(h)) => Some((
                h.doc_key,
                h.base_dir.clone(),
                if h.unavailable.is_some() {
                    Vec::new()
                } else {
                    h.image_sources.clone()
                },
            )),
            None => None,
        };
        let new_key = doc.as_ref().map(|d| d.0);
        if new_key != self.current_doc_key {
            self.current_doc_key = new_key;
            self.images.retain(|(key, _), _| Some(*key) == new_key);
            self.images_started.retain(|(key, _)| Some(*key) == new_key);
            self.images_rev += 1;
        }
        let Some((doc_key, base_dir, sources)) = doc else {
            self.active_images.clear();
            return Task::none();
        };
        let Some(root) = self.view.vault.as_ref().map(|v| v.root.clone()) else {
            return Task::none();
        };
        let mut tasks = Vec::new();
        for src in &sources {
            let key = (doc_key, src.clone());
            if self.images_started.insert(key.clone()) {
                self.images.insert(key.clone(), ImageState::Loading);
                self.images_rev += 1;
                let root = root.clone();
                let base_dir = base_dir.clone();
                let src_task = src.clone();
                let src_msg = src.clone();
                tasks.push(Task::perform(
                    async move { shell_io::load_image(&root, &base_dir, &src_task) },
                    move |result| Message::ImageLoaded {
                        doc_key,
                        src: src_msg.clone(),
                        outcome: match result {
                            Ok((handle, width, height)) => ImageOutcome::Ready {
                                handle,
                                width,
                                height,
                            },
                            Err(message) => ImageOutcome::Unavailable(message),
                        },
                    },
                ));
            }
        }
        self.active_images = sources
            .iter()
            .filter_map(|src| {
                self.images
                    .get(&(doc_key, src.clone()))
                    .map(|state| (src.clone(), state.clone()))
            })
            .collect();
        Task::batch(tasks)
    }

    fn dispatch_effects(&mut self, effects: Vec<Effect>) -> Task<Message> {
        let mut tasks = Vec::new();
        for effect in effects {
            let Effect::Shell(request) = effect;
            let (op, handle) = request.split();
            let id = self.next_effect_id;
            self.next_effect_id += 1;
            self.pending.insert(id, handle);
            tasks.push(self.spawn_effect(id, op));
        }
        Task::batch(tasks)
    }

    fn spawn_effect(&mut self, id: u64, op: ShellOp) -> Task<Message> {
        match op {
            ShellOp::LoadConfig => {
                Task::perform(async { shell_io::load_config() }, move |result| {
                    Message::EffectDone {
                        id,
                        result: ShellResult::ConfigLoaded { result },
                    }
                })
            }
            ShellOp::SaveConfig { config } => Task::perform(
                async move { shell_io::save_config(&config) },
                move |result| Message::EffectDone {
                    id,
                    result: ShellResult::ConfigSaved { result },
                },
            ),
            ShellOp::PickFolder => Task::perform(
                async {
                    rfd::FileDialog::new()
                        .set_title("Open Vault Folder")
                        .pick_folder()
                },
                move |path| Message::EffectDone {
                    id,
                    result: ShellResult::FolderPicked { path },
                },
            ),
            ShellOp::InspectVault { token, path } => Task::perform(
                async move { shell_io::inspect_vault(&path) },
                move |result| Message::EffectDone {
                    id,
                    result: ShellResult::VaultInspected { token, result },
                },
            ),
            ShellOp::InspectOpenFile { token, path } => {
                let original = path.clone();
                Task::perform(
                    async move { shell_io::inspect_open_file(&path) },
                    move |result| {
                        let path = result.clone().unwrap_or_else(|_| original.clone());
                        Message::EffectDone {
                            id,
                            result: ShellResult::OpenFileInspected {
                                token,
                                path,
                                result,
                            },
                        }
                    },
                )
            }
            ShellOp::ListDir {
                vault_gen,
                root,
                dir,
                refresh,
            } => {
                let dir_for_result = dir.clone();
                Task::perform(
                    async move { shell_io::list_dir(&root, &dir) },
                    move |result| Message::EffectDone {
                        id,
                        result: ShellResult::DirListed {
                            vault_gen,
                            dir: dir_for_result.clone(),
                            refresh,
                            result,
                        },
                    },
                )
            }
            ShellOp::WatchVault { vault_gen, root } => {
                if let Some(stop) = self.watcher_stop.take() {
                    stop.store(true, Ordering::Relaxed);
                }
                self.watcher_stop = Some(shell_io::spawn_watcher(
                    root,
                    vault_gen,
                    self.bridge_tx.clone(),
                ));
                Task::done(Message::EffectDone {
                    id,
                    result: ShellResult::Ack,
                })
            }
            ShellOp::LoadDocument {
                token,
                vault_gen,
                root,
                path,
                kind,
            } => {
                let path_result = path.clone();
                Task::perform(
                    async move { shell_io::load_document(&root, &path, kind) },
                    move |result| Message::EffectDone {
                        id,
                        result: ShellResult::DocumentLoaded {
                            token,
                            vault_gen,
                            path: path_result.clone(),
                            kind,
                            result,
                        },
                    },
                )
            }
            ShellOp::AtomicSave {
                token,
                doc_key,
                revision,
                root,
                path,
                bytes,
                expected,
                ..
            } => {
                let path_result = path.clone();
                Task::perform(
                    async move { shell_io::atomic_save(&root, &path, &bytes, expected) },
                    move |outcome| Message::EffectDone {
                        id,
                        result: ShellResult::SaveFinished {
                            token,
                            doc_key,
                            revision,
                            path: path_result.clone(),
                            outcome,
                        },
                    },
                )
            }
            ShellOp::SaveCopy {
                token,
                root,
                dir,
                name,
                bytes,
            } => {
                let dir_result = dir.clone();
                let name_result = name.clone();
                Task::perform(
                    async move { shell_io::save_copy(&root, &dir, &name, &bytes) },
                    move |outcome| Message::EffectDone {
                        id,
                        result: ShellResult::CopyFinished {
                            token,
                            dir: dir_result.clone(),
                            name: name_result.clone(),
                            outcome,
                        },
                    },
                )
            }
            ShellOp::CreateNote {
                token,
                vault_gen,
                root,
                dir,
                name,
            } => {
                let dir_result = dir.clone();
                let name_result = name.clone();
                Task::perform(
                    async move { shell_io::create_note(&root, &dir, &name) },
                    move |result| Message::EffectDone {
                        id,
                        result: ShellResult::NoteCreated {
                            token,
                            vault_gen,
                            dir: dir_result.clone(),
                            name: name_result.clone(),
                            result,
                        },
                    },
                )
            }
            ShellOp::CreateFolder {
                token,
                vault_gen,
                root,
                dir,
                name,
            } => {
                let dir_result = dir.clone();
                let name_result = name.clone();
                Task::perform(
                    async move { shell_io::create_folder(&root, &dir, &name) },
                    move |result| Message::EffectDone {
                        id,
                        result: ShellResult::FolderCreated {
                            token,
                            vault_gen,
                            dir: dir_result.clone(),
                            name: name_result.clone(),
                            result,
                        },
                    },
                )
            }
            ShellOp::CheckDisk {
                doc_key,
                vault_gen,
                root,
                path,
                kind,
            } => {
                let path_result = path.clone();
                Task::perform(
                    async move { shell_io::check_disk(&root, &path, kind) },
                    move |result| Message::EffectDone {
                        id,
                        result: ShellResult::DiskChecked {
                            doc_key,
                            vault_gen,
                            path: path_result.clone(),
                            result,
                        },
                    },
                )
            }
            ShellOp::ResolveWiki {
                token,
                vault_gen,
                root,
                base_dir,
                target,
            } => {
                let target_result = target.clone();
                Task::perform(
                    async move { shell_io::resolve_wiki(&root, &base_dir, &target) },
                    move |result| Message::EffectDone {
                        id,
                        result: ShellResult::WikiResolved {
                            token,
                            vault_gen,
                            target: target_result.clone(),
                            result,
                        },
                    },
                )
            }
            ShellOp::ScheduleSaveTimer {
                doc_key,
                revision,
                token,
                delay_ms,
            } => Task::perform(
                async move {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                },
                move |_| Message::EffectDone {
                    id,
                    result: ShellResult::TimerFired {
                        doc_key,
                        revision,
                        token,
                    },
                },
            ),
            ShellOp::Quit => {
                if let Some(stop) = self.watcher_stop.take() {
                    stop.store(true, Ordering::Relaxed);
                }
                self.ipc_server.take();
                Task::batch([
                    Task::done(Message::EffectDone {
                        id,
                        result: ShellResult::QuitAcknowledged,
                    }),
                    iced::exit(),
                ])
            }
        }
    }

    fn handle_editor_message(&mut self, doc_key: u64, event: EditorEvent) -> Task<Message> {
        let input = match event {
            EditorEvent::SelectionChanged { anchor, head } => {
                EditorInput::SelectionChanged { anchor, head }
            }
            EditorEvent::Edit(tx) => EditorInput::Edit(tx),
            EditorEvent::Undo => EditorInput::Undo,
            EditorEvent::Redo => EditorInput::Redo,
            EditorEvent::ToggleFormat(kind) => EditorInput::ToggleFormat(kind),
            EditorEvent::LinkRequested => EditorInput::LinkRequested,
            EditorEvent::ToggleTask { block } => EditorInput::ToggleTask { block },
            EditorEvent::OpenLink { dest, wiki } => EditorInput::OpenLink { dest, wiki },
            EditorEvent::Save => EditorInput::Save,
            EditorEvent::Blur => EditorInput::Blur,
        };
        self.handle_core_event(CoreEvent::User(UserEvent::EditorInput { doc_key, input }))
    }

    fn handle_global_key(&mut self, event: &keyboard::Event) -> Task<Message> {
        let keyboard::Event::KeyPressed { key, modifiers, .. } = event else {
            return Task::none();
        };
        let command = modifiers.command();
        let shift = modifiers.shift();
        let editing_markdown = matches!(
            self.view.document.as_ref(),
            Some(DocumentView::Markdown(m)) if m.editing && m.unavailable.is_none()
        );
        let modal_open = self.view.modal.is_some();
        if matches!(key.as_ref(), keyboard::Key::Named(key::Named::Tab)) {
            return if shift {
                operation::focus_previous()
            } else {
                operation::focus_next()
            };
        }
        if command && matches!(key.as_ref(), keyboard::Key::Character(",")) && !modal_open {
            return self.update(Message::ToggleOptions);
        }
        if self.options_open {
            return match key.as_ref() {
                keyboard::Key::Named(key::Named::Escape) => self.update(Message::ToggleOptions),
                keyboard::Key::Character("q") if command => {
                    self.forward_user(UserEvent::RequestQuit)
                }
                _ => Task::none(),
            };
        }
        if command {
            match key.as_ref() {
                keyboard::Key::Character(c) if c.eq_ignore_ascii_case("q") => {
                    return self.forward_user(UserEvent::RequestQuit);
                }
                keyboard::Key::Character(c) if c.eq_ignore_ascii_case("o") => {
                    if !modal_open {
                        return self.forward_user(UserEvent::OpenFolder);
                    }
                }
                keyboard::Key::Character("\\") if !modal_open && self.view.vault.is_some() => {
                    return self.update(Message::ToggleSidebar);
                }
                keyboard::Key::Named(key::Named::Enter)
                    if !modal_open
                        && matches!(&self.view.document, Some(DocumentView::Markdown(m))
                        if m.unavailable.is_none() && m.link_prompt.is_none()) =>
                {
                    return self.forward_user(UserEvent::ToggleEdit);
                }
                keyboard::Key::Character(c) if c.eq_ignore_ascii_case("s") => {
                    if !modal_open && editing_markdown {
                        return self.update(Message::Core(UserEvent::ToolbarSave));
                    }
                }
                keyboard::Key::Character(c) if c.eq_ignore_ascii_case("n") => {
                    if !modal_open && self.view.vault.is_some() {
                        let event = if shift {
                            UserEvent::NewFolderDialog
                        } else {
                            UserEvent::NewNoteDialog
                        };
                        return self.forward_user(event);
                    }
                }
                _ => {}
            }
            return Task::none();
        }

        if matches!(key.as_ref(), keyboard::Key::Named(key::Named::Escape)) {
            if modal_open {
                return self.forward_user(UserEvent::ModalCancel);
            }
            if self.last_link_prompt {
                return self.forward_user(UserEvent::LinkPromptCancel);
            }
        }
        Task::none()
    }

    fn forward_user(&mut self, event: UserEvent) -> Task<Message> {
        self.handle_core_event(CoreEvent::User(event))
    }

    fn focus_document(&self) -> Task<Message> {
        match &self.view.document {
            Some(DocumentView::Markdown(m)) if m.link_prompt.is_some() => {
                operation::focus(link_input_id())
            }
            Some(DocumentView::Markdown(_)) => operation::focus(editor_id()),
            Some(DocumentView::Html(_)) => operation::focus(html_viewer_id()),
            None => Task::none(),
        }
    }

    fn reveal_row(&self, index: usize) -> Task<Message> {
        let (offset, height) = self
            .tree_viewport
            .as_ref()
            .map(|v| (v.absolute_offset().y, v.bounds().height))
            .unwrap_or((0.0, self.window_size.height - ui::TREE_CHROME));
        let top = index as f32 * ui::TREE_ROW;
        let y = offset.clamp((top + ui::TREE_ROW - height).min(top), top);
        if self.tree_viewport.is_none() || y != offset {
            ui::scroll_tree(y)
        } else {
            Task::none()
        }
    }

    fn sidebar_limit(&self) -> f32 {
        (self.window_size.width - 455.0).clamp(160.0, 720.0)
    }

    fn effective_sidebar_width(&self) -> f32 {
        self.splitter_preview
            .unwrap_or(self.view.settings.splitter_width)
            .clamp(160.0, self.sidebar_limit())
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ToggleOptions => {
                self.options_open = !self.options_open;
                if self.options_open {
                    operation::focus(ui::THEME_ID)
                } else {
                    self.focus_document()
                }
            }
            Message::ToggleSidebar => {
                self.sidebar_hidden = !self.sidebar_hidden;
                self.tree_viewport = None;
                let focus = self.focus_document();
                if !self.sidebar_hidden
                    && let Some(vault) = &self.view.vault
                    && let Some(index) = vault.tree.iter().position(|row| row.selected)
                {
                    return Task::batch([focus, self.reveal_row(index)]);
                }
                focus
            }
            Message::TreeScrolled(viewport) => {
                self.tree_viewport = Some(viewport);
                Task::none()
            }
            Message::Core(user) => {
                let tree = matches!(user, UserEvent::TreeRowClicked(_));
                let toolbar = matches!(
                    user,
                    UserEvent::SetViewMode(_)
                        | UserEvent::ToolbarFormat(_)
                        | UserEvent::ToolbarUndo
                        | UserEvent::ToolbarRedo
                        | UserEvent::ToolbarSave
                );
                let submit = matches!(
                    user,
                    UserEvent::NewNoteSubmit
                        | UserEvent::NewFolderSubmit
                        | UserEvent::SaveCopySubmit
                );
                let user = match user {
                    UserEvent::SplitterChanged(width) => {
                        UserEvent::SplitterChanged(width.min(self.sidebar_limit()))
                    }
                    other => other,
                };
                let task = self.forward_user(user);
                let focus = if self.view.modal.is_some() {
                    if submit {
                        operation::focus(modal_input_id())
                    } else {
                        Task::none()
                    }
                } else if tree {
                    operation::focus(ui::TREE_ID)
                } else if toolbar {
                    self.focus_document()
                } else {
                    Task::none()
                };
                Task::batch([task, focus])
            }
            Message::Editor { doc_key, event } => self.handle_editor_message(doc_key, event),
            Message::Html { doc_key, event } => match event {
                HtmlViewerEvent::OpenLink(dest) => self.forward_user(UserEvent::LinkClicked {
                    doc_key,
                    dest,
                    wiki: false,
                }),
                HtmlViewerEvent::FocusRequested => operation::focus(html_viewer_id()),
            },
            Message::EffectDone { id, result } => self.resolve_core_request(id, result),
            Message::Bridge(event) => match event {
                BridgeEvent::IpcOpen(Some(path)) => {
                    self.forward_user(UserEvent::OsOpenFile { path })
                }
                BridgeEvent::IpcOpen(None) => Task::none(),
                BridgeEvent::WatcherHint { vault_gen, paths } => {
                    self.forward_user(UserEvent::WatcherHint { vault_gen, paths })
                }
            },
            Message::ImageLoaded {
                doc_key,
                src,
                outcome,
            } => {
                if Some(doc_key) != self.current_doc_key {
                    return Task::none();
                }
                let state = match outcome {
                    ImageOutcome::Ready {
                        handle,
                        width,
                        height,
                    } => ImageState::Ready {
                        handle,
                        width,
                        height,
                    },
                    ImageOutcome::Unavailable(message) => ImageState::Unavailable { message },
                };
                self.images.insert((doc_key, src.clone()), state.clone());
                self.active_images.insert(src, state);
                self.images_rev += 1;
                Task::none()
            }
            Message::OpenWindow(mode) => self.open_window(mode),
            Message::SystemTheme(mode) => {
                self.system_theme = mode;
                self.apply_theme();
                Task::none()
            }
            Message::Runtime(runtime) => match runtime {
                RuntimeMsg::Resized(size) => {
                    self.window_size = size;
                    Task::none()
                }
                RuntimeMsg::Focused => {
                    if self.view.config_loaded {
                        self.handle_core_event(CoreEvent::User(UserEvent::WindowFocused))
                    } else {
                        Task::none()
                    }
                }
                RuntimeMsg::Unfocused => Task::none(),
            },
            Message::Key(event) => self.handle_global_key(&event),
            Message::SplitterPressed => operation::focus(ui::DIVIDER_ID),
            Message::SplitterMoved(x) => {
                self.splitter_preview = Some(x.clamp(160.0, self.sidebar_limit()));
                Task::none()
            }
            Message::SplitterReleased => self
                .splitter_preview
                .take()
                .map(|width| self.forward_user(UserEvent::SplitterChanged(width)))
                .unwrap_or_else(Task::none),
            Message::DevStart => window::latest().map(Message::DevWindow),
            Message::DevWindow(id) => {
                self.dev_window_id = id;
                if let Some(id) = id {
                    window::screenshot(id).map(Message::DevScreenshot)
                } else {
                    Task::none()
                }
            }
            Message::DevScreenshot(shot) => {
                if let Some(path) = self.dev_screenshot.clone() {
                    let size = shot.size;
                    if let Some(buffer) =
                        image::RgbaImage::from_raw(size.width, size.height, shot.rgba.to_vec())
                    {
                        let _ = buffer.save(&path);
                    }
                }
                if self.dev_exit {
                    iced::exit()
                } else {
                    Task::none()
                }
            }
        }
    }

    fn view(&self, _window: window::Id) -> Element<'_, Message> {
        ui::view(self)
    }
}

fn resolve_theme(pref: ThemePreference, system: iced::theme::Mode) -> iced::Theme {
    match pref {
        ThemePreference::Light => iced::Theme::Light,
        ThemePreference::Dark => iced::Theme::Dark,
        ThemePreference::System => match system {
            iced::theme::Mode::Dark => iced::Theme::Dark,
            _ => iced::Theme::Light,
        },
    }
}

fn runtime_event(
    event: Event,
    status: iced::event::Status,
    _window: window::Id,
) -> Option<Message> {
    match event {
        Event::Window(window::Event::Resized(size)) => {
            Some(Message::Runtime(RuntimeMsg::Resized(size)))
        }
        Event::Window(window::Event::Focused) => Some(Message::Runtime(RuntimeMsg::Focused)),
        Event::Window(window::Event::Unfocused) => Some(Message::Runtime(RuntimeMsg::Unfocused)),
        Event::Window(window::Event::CloseRequested) => Some(Message::Core(UserEvent::RequestQuit)),
        Event::Keyboard(event) => keyboard_message(event, status),
        _ => None,
    }
}

fn keyboard_message(event: keyboard::Event, status: iced::event::Status) -> Option<Message> {
    let keyboard::Event::KeyPressed { key, modifiers, .. } = &event else {
        return None;
    };
    let forced = matches!(key.as_ref(), keyboard::Key::Named(key::Named::Escape))
        || (modifiers.command()
            && match key.as_ref() {
                keyboard::Key::Character(c) => {
                    c.eq_ignore_ascii_case("q")
                        || c.eq_ignore_ascii_case("o")
                        || c.eq_ignore_ascii_case("n")
                        || matches!(c, "," | "\\")
                }
                _ => false,
            });
    if status == iced::event::Status::Ignored || forced {
        Some(Message::Key(event))
    } else {
        None
    }
}

fn bridge_stream() -> impl iced::futures::Stream<Item = Message> + Send + 'static {
    iced::stream::channel(
        64,
        |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
            let rx = BRIDGE_RX
                .get()
                .and_then(|lock| lock.lock().ok())
                .and_then(|mut guard| guard.take());
            let Some(mut rx) = rx else {
                return;
            };
            while let Some(event) = rx.next().await {
                if output.send(Message::Bridge(event)).await.is_err() {
                    break;
                }
            }
        },
    )
}
