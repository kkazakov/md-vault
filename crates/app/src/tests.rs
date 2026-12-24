use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crux_core::{Core, Request};
use document::classify::DocumentKind;
use document::html::{HtmlBlock, HtmlBlockKind, HtmlDocument, HtmlInline, TextStyle};
use document::markdown::{EditTransaction, TextEdit};

use crate::model::Model;
use crate::types::*;
use crate::update::{AppCore, Effect};

struct H {
    core: Core<AppCore>,
}

impl H {
    fn new() -> Self {
        Self {
            core: Core::new_with(AppCore, Model::default()),
        }
    }

    fn view(&self) -> ViewModel {
        self.core.view()
    }

    fn reqs(&mut self, event: Event) -> Vec<Request<ShellOp>> {
        take(self.core.process_event(event))
    }

    fn user(&mut self, event: UserEvent) -> Vec<Request<ShellOp>> {
        self.reqs(Event::User(event))
    }

    fn resolve(&mut self, req: &mut Request<ShellOp>, result: ShellResult) -> Vec<Request<ShellOp>> {
        take(self.core.resolve(req, result).expect("resolve"))
    }

    fn pop_op(reqs: &mut Vec<Request<ShellOp>>, pred: impl Fn(&ShellOp) -> bool) -> Request<ShellOp> {
        let idx = reqs
            .iter()
            .position(|r| pred(&r.operation))
            .unwrap_or_else(|| panic!("expected op not found among {:?}", reqs.iter().map(|r| &r.operation).collect::<Vec<_>>()));
        reqs.remove(idx)
    }

    fn boot(&mut self, config: Option<ConfigFile>) {
        let mut reqs = self.user(UserEvent::Started { initial_file: None });
        assert_eq!(reqs.len(), 1);
        assert!(matches!(reqs[0].operation, ShellOp::LoadConfig));
        let mut load = reqs.remove(0);
        let mut follow = self.resolve(&mut load, ShellResult::ConfigLoaded { result: Ok(config) });
        // Initial file normally opens here; none in this helper.
        assert!(follow.is_empty(), "{:?}", follow.iter().map(|r| &r.operation).collect::<Vec<_>>());
    }

    fn open_vault(&mut self, root: &Path, entries: Vec<DirEntryInfo>) {
        let mut reqs = self.user(UserEvent::OpenFolder);
        assert_eq!(reqs.len(), 1);
        assert!(matches!(reqs[0].operation, ShellOp::PickFolder));
        let mut pick = reqs.remove(0);
        let mut follow = self.resolve(
            &mut pick,
            ShellResult::FolderPicked {
                path: Some(root.to_path_buf()),
            },
        );
        assert_eq!(follow.len(), 1);
        let mut inspect = follow.remove(0);
        let token = match inspect.operation {
            ShellOp::InspectVault { token, .. } => token,
            _ => panic!("expected InspectVault"),
        };
        let info = VaultInfo {
            root: root.to_path_buf(),
            name: root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "vault".to_owned()),
        };
        let follow = self.resolve(
            &mut inspect,
            ShellResult::VaultInspected {
                token,
                result: Ok(info),
            },
        );
        let mut queue: VecDeque<Request<ShellOp>> = follow.into();
        while let Some(mut req) = queue.pop_front() {
            match req.operation.clone() {
                ShellOp::SaveConfig { .. } => {
                    let more = self.resolve(&mut req, ShellResult::ConfigSaved { result: Ok(()) });
                    queue.extend(more);
                }
                ShellOp::WatchVault { .. } => {
                    let more = self.resolve(&mut req, ShellResult::Ack);
                    queue.extend(more);
                }
                ShellOp::ListDir {
                    vault_gen,
                    dir,
                    refresh,
                    ..
                } => {
                    assert_eq!(dir, root);
                    let more = self.resolve(
                        &mut req,
                        ShellResult::DirListed {
                            vault_gen,
                            dir,
                            refresh,
                            result: Ok(entries.clone()),
                        },
                    );
                    queue.extend(more);
                }
                other => panic!("unexpected vault-open op {other:?}"),
            }
        }
    }

    fn resolve_load(&mut self, req: &mut Request<ShellOp>, bytes: &[u8], version: u32) -> Vec<Request<ShellOp>> {
        let (token, vault_gen, path, kind) = match req.operation.clone() {
            ShellOp::LoadDocument {
                token,
                vault_gen,
                path,
                kind,
                ..
            } => (token, vault_gen, path, kind),
            other => panic!("expected LoadDocument, got {other:?}"),
        };
        let html = if kind == DocumentKind::Html {
            Some(document::html::parse_html(bytes).expect("html"))
        } else {
            None
        };
        self.resolve(
            req,
            ShellResult::DocumentLoaded {
                token,
                vault_gen,
                path,
                kind,
                result: Ok(LoadedFile {
                    bytes: bytes.to_vec(),
                    version: DiskVersion {
                        len: bytes.len() as u64,
                        modified_secs: 10,
                        modified_nanos: version,
                    },
                    html,
                }),
            },
        )
    }

    fn open_doc(&mut self, path: &Path, bytes: &[u8]) {
        let mut reqs = self.user(UserEvent::TreeRowClicked(path.to_path_buf()));
        let mut load = H::pop_op(&mut reqs, |op| matches!(op, ShellOp::LoadDocument { .. }));
        let follow = self.resolve_load(&mut load, bytes, 1);
        // Root-level docs produce no follow-up directory requests; nested docs may.
        for mut req in follow {
            match req.operation.clone() {
                ShellOp::ListDir {
                    vault_gen,
                    dir,
                    refresh,
                    ..
                } => {
                    let _ = self.resolve(
                        &mut req,
                        ShellResult::DirListed {
                            vault_gen,
                            dir,
                            refresh,
                            result: Ok(Vec::new()),
                        },
                    );
                }
                ShellOp::WatchVault { .. } => {
                    let _ = self.resolve(&mut req, ShellResult::Ack);
                }
                _ => {}
            }
        }
        for mut req in reqs {
            let _ = self.resolve(&mut req, ShellResult::Ack);
        }
    }

    fn markdown_doc_key(&self) -> u64 {
        match self.view().document.expect("document") {
            DocumentView::Markdown(m) => m.doc_key,
            _ => panic!("expected markdown"),
        }
    }

    fn doc_view(&self) -> DocumentView {
        self.view().document.expect("document")
    }

    fn md(&self) -> MarkdownView {
        match self.doc_view() {
            DocumentView::Markdown(m) => m,
            _ => panic!("expected markdown"),
        }
    }

    fn edit(&mut self, offset: usize, text: &str) -> Vec<Request<ShellOp>> {
        let doc_key = self.markdown_doc_key();
        let after = Some((offset + text.len(), offset + text.len()));
        self.user(UserEvent::EditorInput {
            doc_key,
            input: EditorInput::Edit(EditTransaction::single(
                offset..offset,
                text,
                after,
            )),
        })
    }

    fn accept_config(&mut self, reqs: Vec<Request<ShellOp>>) -> ConfigFile {
        let mut reqs = reqs;
        let mut config = None;
        while let Some(mut req) = reqs.pop() {
            match req.operation.clone() {
                ShellOp::SaveConfig { config: cfg } => {
                    config = Some(cfg);
                    let more = self.resolve(&mut req, ShellResult::ConfigSaved { result: Ok(()) });
                    reqs.extend(more);
                }
                ShellOp::WatchVault { .. } => {
                    let more = self.resolve(&mut req, ShellResult::Ack);
                    reqs.extend(more);
                }
                ShellOp::ListDir {
                    vault_gen,
                    dir,
                    refresh,
                    ..
                } => {
                    let more = self.resolve(
                        &mut req,
                        ShellResult::DirListed {
                            vault_gen,
                            dir,
                            refresh,
                            result: Ok(Vec::new()),
                        },
                    );
                    reqs.extend(more);
                }
                ShellOp::ScheduleSaveTimer {
                    doc_key,
                    revision,
                    token,
                    delay_ms,
                } => {
                    // Do not fire yet; record by resolving the request as a no-op
                    // timer still in flight is not possible, so return Ack? The
                    // command expects TimerFired eventually; for settings/config
                    // tests autosave scheduling is not under test here.
                    let _ = (doc_key, revision, token, delay_ms);
                    let more = self.resolve(&mut req, ShellResult::Ack);
                    reqs.extend(more);
                }
                _ => {
                    let more = self.resolve(&mut req, ShellResult::Ack);
                    reqs.extend(more);
                }
            }
        }
        config.expect("SaveConfig")
    }
}

fn take(effects: Vec<Effect>) -> Vec<Request<ShellOp>> {
    effects
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Shell(req) => Some(req),
        })
        .collect()
}

fn entry(path: &str) -> DirEntryInfo {
    let path = PathBuf::from(path);
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let kind = if path.extension().and_then(|e| e.to_str()) == Some("md") {
        EntryKind::Markdown
    } else if matches!(path.extension().and_then(|e| e.to_str()), Some("html" | "htm")) {
        EntryKind::Html
    } else {
        EntryKind::Folder
    };
    DirEntryInfo { path, name, kind }
}

fn revision_of(m: &MarkdownView) -> u64 {
    m.snapshot.revision
}

#[test]
fn startup_loads_config_and_never_auto_opens_vault() {
    let mut h = H::new();
    let mut reqs = h.user(UserEvent::Started { initial_file: None });
    assert_eq!(reqs.len(), 1);
    assert!(matches!(reqs[0].operation, ShellOp::LoadConfig));
    let mut load = reqs.remove(0);
    let follow = h.resolve(&mut load, ShellResult::ConfigLoaded { result: Ok(None) });
    assert!(follow.is_empty());
    let view = h.view();
    assert!(view.config_loaded);
    assert!(view.vault.is_none());
    assert!(view.document.is_none());
    assert!(view.recents.is_empty());
    assert!(view.settings.autosave);
    assert_eq!(view.settings.note_width, NoteWidthMode::Wide);
    assert_eq!(view.settings.theme, ThemePreference::System);
    assert_eq!(view.settings.splitter_width, 280.0);
}

#[test]
fn config_round_trip_theme_width_splitter_and_bad_values() {
    let mut h = H::new();
    let recents = vec![
        StoredPath::from_path(Path::new("/a")),
        StoredPath::from_path(Path::new("/b")),
        StoredPath::from_path(Path::new("/a")),
    ];
    h.boot(Some(ConfigFile {
        autosave: false,
        note_width: NoteWidthMode::Narrow,
        theme: ThemePreference::Dark,
        splitter_width: 9999.0,
        recents,
    }));
    let view = h.view();
    assert!(!view.settings.autosave);
    assert_eq!(view.settings.note_width, NoteWidthMode::Narrow);
    assert_eq!(view.settings.theme, ThemePreference::Dark);
    assert_eq!(view.settings.splitter_width, 720.0);
    assert_eq!(view.recents.len(), 2);
    assert_eq!(view.recents[0].path, PathBuf::from("/a"));
    assert_eq!(view.recents[1].path, PathBuf::from("/b"));

    // Toggle theme/width/autosave and persist.
    let reqs = h.user(UserEvent::SetThemePreference(ThemePreference::Light));
    let cfg = h.accept_config(reqs);
    assert_eq!(cfg.theme, ThemePreference::Light);
    assert!(!cfg.autosave);
    let reqs = h.user(UserEvent::SetNoteWidth(NoteWidthMode::Wide));
    let cfg = h.accept_config(reqs);
    assert_eq!(cfg.note_width, NoteWidthMode::Wide);
    let reqs = h.user(UserEvent::SetAutosave(true));
    let cfg = h.accept_config(reqs);
    assert!(cfg.autosave);
    let reqs = h.user(UserEvent::SplitterChanged(280.0));
    let cfg = h.accept_config(reqs);
    assert_eq!(cfg.splitter_width, 280.0);
    let reqs = h.user(UserEvent::SplitterNudge(20.0));
    let cfg = h.accept_config(reqs);
    assert_eq!(cfg.splitter_width, 300.0);
}

#[test]
fn recents_keep_ten_distinct_canonical_paths_and_reorder() {
    let mut h = H::new();
    h.boot(None);
    for i in 0..11 {
        let root = PathBuf::from(format!("/vault-{i}"));
        h.open_vault(&root, Vec::new());
    }
    let view = h.view();
    assert_eq!(view.recents.len(), 10);
    let paths: Vec<PathBuf> = view.recents.iter().map(|r| r.path.clone()).collect();
    assert_eq!(paths[0], PathBuf::from("/vault-10"));
    assert_eq!(paths[9], PathBuf::from("/vault-1"));
    assert!(!paths.contains(&PathBuf::from("/vault-0")));

    // Reopen one: moves to the top without duplicating.
    let mut reqs = h.user(UserEvent::OpenRecent(PathBuf::from("/vault-4")));
    assert!(matches!(reqs[0].operation, ShellOp::InspectVault { .. }));
    let mut inspect = reqs.remove(0);
    let token = match inspect.operation {
        ShellOp::InspectVault { token, .. } => token,
        _ => unreachable!(),
    };
    let follow = h.resolve(
        &mut inspect,
        ShellResult::VaultInspected {
            token,
            result: Ok(VaultInfo {
                root: PathBuf::from("/vault-4"),
                name: "vault-4".into(),
            }),
        },
    );
    for mut req in follow {
        match req.operation.clone() {
            ShellOp::SaveConfig { .. } => {
                let _ = h.resolve(&mut req, ShellResult::ConfigSaved { result: Ok(()) });
            }
            ShellOp::ListDir {
                vault_gen,
                dir,
                refresh,
                ..
            } => {
                let _ = h.resolve(
                    &mut req,
                    ShellResult::DirListed {
                        vault_gen,
                        dir,
                        refresh,
                        result: Ok(Vec::new()),
                    },
                );
            }
            ShellOp::WatchVault { .. } => {
                let _ = h.resolve(&mut req, ShellResult::Ack);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    let view = h.view();
    let paths: Vec<PathBuf> = view.recents.iter().map(|r| r.path.clone()).collect();
    assert_eq!(paths[0], PathBuf::from("/vault-4"));
    assert_eq!(paths.iter().filter(|p| **p == PathBuf::from("/vault-4")).count(), 1);
    assert_eq!(paths.len(), 10);
    assert_eq!(view.vault.as_ref().unwrap().root, PathBuf::from("/vault-4"));

    // Missing recent stays in list with an error and does not disturb workspace.
    let mut reqs = h.user(UserEvent::OpenRecent(PathBuf::from("/vault-2")));
    let mut inspect = reqs.remove(0);
    let token = match inspect.operation {
        ShellOp::InspectVault { token, .. } => token,
        _ => unreachable!(),
    };
    let _ = h.resolve(
        &mut inspect,
        ShellResult::VaultInspected {
            token,
            result: Err("No such directory".into()),
        },
    );
    let view = h.view();
    assert!(view.recents.iter().any(|r| r.path == PathBuf::from("/vault-2") && r.error.is_some()));
    assert_eq!(view.vault.as_ref().unwrap().root, PathBuf::from("/vault-4"));
    assert_eq!(view.recents.len(), 10);

    let reqs = h.user(UserEvent::RemoveRecent(PathBuf::from("/vault-2")));
    let cfg = h.accept_config(reqs);
    assert!(cfg.recents.iter().all(|p| p.to_path() != Some(PathBuf::from("/vault-2"))));
    assert!(h.view().recents.iter().all(|r| r.path != PathBuf::from("/vault-2")));
}

#[test]
fn tree_sorts_filters_and_toggles_without_changing_document() {
    let mut h = H::new();
    h.boot(None);
    let root = PathBuf::from("/vault");
    let entries = vec![
        entry("/vault/Zeta.md"),
        entry("/vault/beta.html"),
        entry("/vault/Alpha.md"),
        entry("/vault/alpha.md"),
        entry("/vault/empty-dir"),
        entry("/vault/Beta"),
        DirEntryInfo { path: PathBuf::from("/vault/ignored.txt"), name: "ignored.txt".into(), kind: EntryKind::Markdown },
        DirEntryInfo { path: PathBuf::from("/vault/notes.markdown"), name: "notes.markdown".into(), kind: EntryKind::Markdown },
        entry("/vault/page.htm"),
    ];
    h.open_vault(&root, entries);
    let rows = h.view().vault.unwrap().tree;
    let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "Beta", "empty-dir", "Alpha.md", "alpha.md", "beta.html", "page.htm",
            "Zeta.md"
        ]
    );
    assert_eq!(rows[0].kind, TreeRowKind::Folder);
    assert_eq!(rows[4].kind, TreeRowKind::Html);

    // Clicking a folder toggles expansion without opening a document.
    let reqs = h.user(UserEvent::TreeRowClicked(PathBuf::from("/vault/empty-dir")));
    assert!(h.view().document.is_none());
    assert_eq!(reqs.len(), 1);
    let mut list = reqs.into_iter().next().unwrap();
    assert!(matches!(list.operation, ShellOp::ListDir { .. }));
    let (vault_gen, dir, refresh) = match list.operation.clone() {
        ShellOp::ListDir {
            vault_gen,
            dir,
            refresh,
            ..
        } => (vault_gen, dir, refresh),
        _ => unreachable!(),
    };
    assert_eq!(dir, PathBuf::from("/vault/empty-dir"));
    assert!(!refresh);
    // Add a nested file into the empty folder via the listing result.
    let _ = h.resolve(
        &mut list,
        ShellResult::DirListed {
            vault_gen,
            dir,
            refresh,
            result: Ok(vec![entry("/vault/empty-dir/nested.md")]),
        },
    );
    let view = h.view();
    let rows = view.vault.unwrap().tree;
    let dir_row = rows.iter().find(|r| r.name == "empty-dir").unwrap();
    assert!(dir_row.expanded);
    assert!(rows.iter().any(|r| r.name == "nested.md" && r.depth == 1));

    // Collapse again.
    let reqs = h.user(UserEvent::TreeRowClicked(PathBuf::from("/vault/empty-dir")));
    assert!(reqs.is_empty());
    assert!(!h.view().vault.unwrap().tree.iter().any(|r| r.name == "nested.md"));

    // Keyboard navigation moves selection and expands folders.
    let reqs = h.user(UserEvent::TreeKey(TreeKey::Home));
    assert!(reqs.is_empty());
    assert_eq!(h.view().vault.unwrap().tree[0].selected, true);
    let mut reqs = h.user(UserEvent::TreeKey(TreeKey::Right)); // expand Beta folder
    assert_eq!(reqs.len(), 1);
    let mut list = reqs.remove(0);
    let (vault_gen, dir, refresh) = match list.operation.clone() {
        ShellOp::ListDir { vault_gen, dir, refresh, .. } => (vault_gen, dir, refresh),
        other => panic!("{other:?}"),
    };
    let _ = h.resolve(
        &mut list,
        ShellResult::DirListed {
            vault_gen,
            dir,
            refresh,
            result: Ok(vec![entry("/vault/Beta/inner.md")]),
        },
    );
    let view = h.view();
    assert!(view.vault.as_ref().unwrap().tree.iter().any(|r| r.name == "Beta" && r.expanded));
    assert!(view.vault.as_ref().unwrap().tree.iter().any(|r| r.name == "inner.md"));
}

#[test]
fn read_only_enforces_edits_and_edit_toggle_schedules_autosave() {
    let mut h = H::new();
    h.boot(None);
    let root = PathBuf::from("/vault");
    h.open_vault(&root, vec![entry("/vault/note.md")]);
    let source = b"# Title\r\n\r\nRepeat me.\r\n";
    h.open_doc(Path::new("/vault/note.md"), source);
    let m = h.md();
    assert!(!m.editing);
    assert_eq!(m.status, SaveStatus::Saved);
    assert_eq!(m.view_mode, ViewMode::Rich);
    let doc_key = m.doc_key;
    let rev = revision_of(&m);

    // Read-only: edits, task toggles, undo, save, format are ignored.
    let reqs = h.user(UserEvent::EditorInput {
        doc_key,
        input: EditorInput::Edit(EditTransaction::single(0..0, "x", Some((1, 1)))),
    });
    assert!(reqs.is_empty());
    assert_eq!(revision_of(&h.md()), rev);
    // Toggle Edit enters edit without writing a file.
    let reqs = h.user(UserEvent::ToggleEdit);
    assert!(reqs.is_empty());
    let m = h.md();
    assert!(m.editing);
    assert_eq!(revision_of(&m), rev);
    assert_eq!(m.status, SaveStatus::Saved);

    // Edit content -> revision advances, timer scheduled.
    let mut reqs = h.edit(1, "!");
    assert_eq!(reqs.len(), 1);
    let timer = reqs.remove(0);
    let (doc_key, revision, token, delay_ms) = match timer.operation.clone() {
        ShellOp::ScheduleSaveTimer {
            doc_key,
            revision,
            token,
            delay_ms,
        } => (doc_key, revision, token, delay_ms),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(delay_ms, 1000);
    assert_eq!(doc_key, h.markdown_doc_key());
    assert_eq!(revision, 1);
    let m = h.md();
    assert_eq!(m.snapshot.source.as_ref(), "#! Title\r\n\r\nRepeat me.\r\n");
    assert_eq!(m.status, SaveStatus::Unsaved);
    assert!(m.can_undo);

    // Disable autosave: pending timer is cancelled (old TimerFired ignored).
    let cfg_reqs = h.user(UserEvent::SetAutosave(false));
    assert!(cfg_reqs.iter().any(|r| matches!(r.operation, ShellOp::SaveConfig { .. })));
    let mut timer_req = timer;
    let none = h.resolve(
        &mut timer_req,
        ShellResult::TimerFired {
            doc_key,
            revision,
            token,
        },
    );
    assert!(none.is_empty(), "stale timer must not save: {:?}", none.iter().map(|r| &r.operation).collect::<Vec<_>>());

    // Manual save works with autosave disabled.
    let mut reqs = h.user(UserEvent::ToolbarSave);
    assert_eq!(reqs.len(), 1);
    let mut save = reqs.remove(0);
    let (token, doc_key, revision, bytes) = match save.operation.clone() {
        ShellOp::AtomicSave {
            token,
            doc_key,
            revision,
            bytes,
            ..
        } => (token, doc_key, revision, bytes),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(bytes, b"#! Title\r\n\r\nRepeat me.\r\n");
    let follow = h.resolve(
        &mut save,
        ShellResult::SaveFinished {
            token,
            doc_key,
            revision,
            path: PathBuf::from("/vault/note.md"),
            outcome: SaveOutcome::Saved {
                version: DiskVersion {
                    len: bytes.len() as u64,
                    modified_secs: 20,
                    modified_nanos: 0,
                },
                fingerprint: FileFingerprint::of(&bytes),
            },
        },
    );
    assert!(follow.iter().all(|r| !matches!(r.operation, ShellOp::ScheduleSaveTimer { .. })));
    assert_eq!(h.md().status, SaveStatus::Saved);
    assert!(h.md().editing);

    // Re-enable autosave on a clean note does not schedule anything.
    let reqs = h.user(UserEvent::SetAutosave(true));
    for mut r in reqs {
        let _ = h.resolve(&mut r, ShellResult::ConfigSaved { result: Ok(()) });
    }
    assert!(h.md().status == SaveStatus::Saved);

    // Edit then toggle Edit off with autosave on: flushes before leaving edit.
    let reqs = h.edit(0, ">>> ");
    assert!(reqs.iter().any(|r| matches!(r.operation, ShellOp::ScheduleSaveTimer { .. })));
    let mut reqs = h.user(UserEvent::ToggleEdit);
    assert_eq!(reqs.len(), 1);
    let mut save = reqs.remove(0);
    let (token, doc_key, revision, bytes) = match save.operation.clone() {
        ShellOp::AtomicSave {
            token,
            doc_key,
            revision,
            bytes,
            ..
        } => (token, doc_key, revision, bytes),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(bytes, b">>> #! Title\r\n\r\nRepeat me.\r\n");
    let _ = h.resolve(
        &mut save,
        ShellResult::SaveFinished {
            token,
            doc_key,
            revision,
            path: PathBuf::from("/vault/note.md"),
            outcome: SaveOutcome::Saved {
                version: DiskVersion {
                    len: bytes.len() as u64,
                    modified_secs: 21,
                    modified_nanos: 0,
                },
                fingerprint: FileFingerprint::of(&bytes),
            },
        },
    );
    let m = h.md();
    assert!(!m.editing);
    assert_eq!(m.status, SaveStatus::Saved);
    assert_eq!(m.snapshot.source.as_ref(), ">>> #! Title\r\n\r\nRepeat me.\r\n");
}

#[test]
fn out_of_order_save_completion_keeps_newer_draft_and_waits_before_switch() {
    let mut h = H::new();
    h.boot(None);
    let root = PathBuf::from("/vault");
    h.open_vault(&root, vec![entry("/vault/a.md"), entry("/vault/b.md")]);
    h.open_doc(Path::new("/vault/a.md"), b"one");
    let doc_key = h.markdown_doc_key();
    h.user(UserEvent::ToggleEdit);
    let mut reqs = h.edit(3, " two");
    assert_eq!(reqs.len(), 1);
    let mut timer1 = reqs.remove(0);
    let (rev1, token1) = match timer1.operation.clone() {
        ShellOp::ScheduleSaveTimer { revision, token, .. } => (revision, token),
        _ => unreachable!(),
    };
    // Fire timer1 -> save starts for revision 1.
    let mut reqs = h.resolve(
        &mut timer1,
        ShellResult::TimerFired {
            doc_key,
            revision: rev1,
            token: token1,
        },
    );
    assert_eq!(reqs.len(), 1);
    let mut save1 = reqs.remove(0);
    let (save_token1, save_doc_key1, save_rev1, bytes1) = match save1.operation.clone() {
        ShellOp::AtomicSave {
            token,
            doc_key,
            revision,
            bytes,
            ..
        } => (token, doc_key, revision, bytes),
        _ => unreachable!(),
    };
    assert_eq!(save_rev1, 1);
    assert_eq!(bytes1, b"one two");

    // Newer edit while save 1 is in flight: no timer queued yet.
    let reqs = h.edit(7, " three");
    assert!(reqs.is_empty());
    assert_eq!(revision_of(&h.md()), 2);

    // Switch document while saving: watch for leave intent.
    let reqs = h.user(UserEvent::TreeRowClicked(PathBuf::from("/vault/b.md")));
    assert!(reqs.is_empty(), "must wait for save before loading target");

    // Save 1 completes; newer draft exists -> save 2 starts immediately.
    let mut reqs = h.resolve(
        &mut save1,
        ShellResult::SaveFinished {
            token: save_token1,
            doc_key: save_doc_key1,
            revision: save_rev1,
            path: PathBuf::from("/vault/a.md"),
            outcome: SaveOutcome::Saved {
                version: DiskVersion {
                    len: bytes1.len() as u64,
                    modified_secs: 30,
                    modified_nanos: 0,
                },
                fingerprint: FileFingerprint::of(&bytes1),
            },
        },
    );
    assert_eq!(reqs.len(), 1);
    let mut save2 = reqs.remove(0);
    let (save_token2, save_doc_key2, save_rev2, bytes2) = match save2.operation.clone() {
        ShellOp::AtomicSave {
            token,
            doc_key,
            revision,
            bytes,
            ..
        } => (token, doc_key, revision, bytes),
        _ => unreachable!(),
    };
    assert_eq!(save_rev2, 2);
    assert_eq!(bytes2, b"one two three");
    let m = h.md();
    assert!(m.editing);
    assert_eq!(m.status, SaveStatus::Saving);

    // Save 2 completes -> switch to b.md now.
    let reqs = h.resolve(
        &mut save2,
        ShellResult::SaveFinished {
            token: save_token2,
            doc_key: save_doc_key2,
            revision: save_rev2,
            path: PathBuf::from("/vault/a.md"),
            outcome: SaveOutcome::Saved {
                version: DiskVersion {
                    len: bytes2.len() as u64,
                    modified_secs: 31,
                    modified_nanos: 0,
                },
                fingerprint: FileFingerprint::of(&bytes2),
            },
        },
    );
    let mut load_b = H::pop_op(&mut { reqs }, |op| matches!(op, ShellOp::LoadDocument { .. }));
    let _ = h.resolve_load(&mut load_b, b"b content", 1);
    assert_eq!(h.md().path, PathBuf::from("/vault/b.md"));
    assert!(!h.md().editing);
    assert_eq!(h.md().snapshot.source.as_ref(), "b content");
}

#[test]
fn autosave_off_prompts_save_discard_cancel() {
    let mut h = H::new();
    h.boot(Some(ConfigFile {
        autosave: false,
        ..ConfigFile::default()
    }));
    let root = PathBuf::from("/vault");
    h.open_vault(&root, vec![entry("/vault/n.md")]);
    h.open_doc(Path::new("/vault/n.md"), b"start");
    h.user(UserEvent::ToggleEdit);
    let doc_key = h.markdown_doc_key();
    let reqs = h.edit(5, " draft");
    assert!(reqs.is_empty(), "autosave off must not schedule timer");

    // Toggle Edit off -> Unsaved prompt.
    let reqs = h.user(UserEvent::ToggleEdit);
    assert!(reqs.is_empty());
    assert!(matches!(h.view().modal, Some(ModalView::Unsaved { .. })));
    // Cancel keeps draft and edit mode.
    h.user(UserEvent::UnsavedChoice(UnsavedChoice::Cancel));
    assert!(h.view().modal.is_none());
    assert!(h.md().editing);
    assert_eq!(h.md().snapshot.source.as_ref(), "start draft");

    // Discard restores saved content and leaves edit mode.
    h.user(UserEvent::ToggleEdit);
    h.user(UserEvent::UnsavedChoice(UnsavedChoice::Discard));
    assert!(!h.md().editing);
    assert_eq!(h.md().snapshot.source.as_ref(), "start");
    assert_eq!(h.md().status, SaveStatus::Saved);

    // Save path prompts, writes, then exits edit.
    h.user(UserEvent::ToggleEdit);
    h.edit(5, " again");
    h.user(UserEvent::ToggleEdit);
    let mut reqs = h.user(UserEvent::UnsavedChoice(UnsavedChoice::Save));
    assert_eq!(reqs.len(), 1);
    let mut save = reqs.remove(0);
    let (token, dk, rev, bytes) = match save.operation.clone() {
        ShellOp::AtomicSave {
            token,
            doc_key,
            revision,
            bytes,
            ..
        } => (token, doc_key, revision, bytes),
        other => panic!("{other:?}"),
    };
    assert_eq!(bytes, b"start again");
    let _ = h.resolve(
        &mut save,
        ShellResult::SaveFinished {
            token,
            doc_key: dk,
            revision: rev,
            path: PathBuf::from("/vault/n.md"),
            outcome: SaveOutcome::Saved {
                version: DiskVersion {
                    len: bytes.len() as u64,
                    modified_secs: 40,
                    modified_nanos: 0,
                },
                fingerprint: FileFingerprint::of(&bytes),
            },
        },
    );
    assert!(!h.md().editing);
    assert_eq!(h.md().status, SaveStatus::Saved);
    assert_eq!(h.md().snapshot.source.as_ref(), "start again");
    let _ = doc_key;
}

#[test]
fn failed_save_conflict_reload_and_save_copy() {
    let mut h = H::new();
    h.boot(None);
    let root = PathBuf::from("/vault");
    h.open_vault(&root, vec![entry("/vault/n.md")]);
    h.open_doc(Path::new("/vault/n.md"), b"saved");
    h.user(UserEvent::ToggleEdit);
    h.edit(5, " one");
    // Manual save -> failed.
    let mut reqs = h.user(UserEvent::ToolbarSave);
    assert_eq!(reqs.len(), 1);
    let mut save = reqs.remove(0);
    let (token, dk, rev) = match save.operation.clone() {
        ShellOp::AtomicSave {
            token,
            doc_key,
            revision,
            ..
        } => (token, doc_key, revision),
        _ => unreachable!(),
    };
    let reqs = h.resolve(
        &mut save,
        ShellResult::SaveFinished {
            token,
            doc_key: dk,
            revision: rev,
            path: PathBuf::from("/vault/n.md"),
            outcome: SaveOutcome::Failed("disk full".into()),
        },
    );
    assert!(reqs.is_empty());
    assert!(h.md().editing);
    assert_eq!(h.md().snapshot.source.as_ref(), "saved one");
    assert_eq!(h.md().status, SaveStatus::Error);
    assert!(matches!(h.view().modal, Some(ModalView::SaveError { .. })));

    // Retry -> conflict (external write).
    let mut reqs = h.user(UserEvent::SaveErrorChoice(SaveErrorChoice::Retry));
    assert_eq!(reqs.len(), 1);
    let mut save = reqs.remove(0);
    let (token, dk, rev) = match save.operation.clone() {
        ShellOp::AtomicSave {
            token,
            doc_key,
            revision,
            ..
        } => (token, doc_key, revision),
        other => panic!("{other:?}"),
    };
    let external = b"external".to_vec();
    let follow = h.resolve(
        &mut save,
        ShellResult::SaveFinished {
            token,
            doc_key: dk,
            revision: rev,
            path: PathBuf::from("/vault/n.md"),
            outcome: SaveOutcome::Conflict {
                disk: ConflictDisk::Modified {
                    bytes: external.clone(),
                    version: DiskVersion {
                        len: external.len() as u64,
                        modified_secs: 50,
                        modified_nanos: 0,
                    },
                },
            },
        },
    );
    assert!(follow.is_empty());
    assert_eq!(h.md().status, SaveStatus::Conflict);
    assert_eq!(h.md().snapshot.source.as_ref(), "saved one");
    assert!(matches!(h.view().modal, Some(ModalView::Conflict { deleted: false, .. })));

    // Keep Editing keeps the conflict but clears the dialog and stops autosave.
    let reqs = h.user(UserEvent::ConflictChoice(ConflictChoice::KeepEditing));
    assert!(reqs.is_empty());
    assert!(h.view().modal.is_none());
    assert_eq!(h.md().status, SaveStatus::Conflict);
    let reqs = h.edit(9, " two");
    assert!(reqs.is_empty(), "autosave must stay stopped during conflict");

    // Leaving while conflict exists reopens the conflict dialog.
    let reqs = h.user(UserEvent::ToggleEdit);
    assert!(reqs.is_empty());
    assert!(matches!(h.view().modal, Some(ModalView::Conflict { .. })));

    // Reload disk asks for confirmation, then discards draft and loads disk.
    h.user(UserEvent::ConflictChoice(ConflictChoice::ReloadDisk));
    assert!(matches!(h.view().modal, Some(ModalView::ReloadConfirm { .. })));
    h.user(UserEvent::ReloadConfirm(false));
    assert!(matches!(h.view().modal, Some(ModalView::Conflict { .. })));
    h.user(UserEvent::ConflictChoice(ConflictChoice::ReloadDisk));
    h.user(UserEvent::ReloadConfirm(true));
    assert!(h.view().modal.is_none());
    assert!(!h.md().editing);
    assert_eq!(h.md().snapshot.source.as_ref(), "external");
    assert_eq!(h.md().status, SaveStatus::Saved);

    // Conflict -> deleted: Save a Copy preserves the draft in a new file.
    h.user(UserEvent::ToggleEdit);
    h.edit(0, "draft ");
    let mut reqs = h.user(UserEvent::ToolbarSave);
    assert_eq!(reqs.len(), 1);
    let mut save = reqs.remove(0);
    let (token, dk, rev) = match save.operation.clone() {
        ShellOp::AtomicSave {
            token,
            doc_key,
            revision,
            ..
        } => (token, doc_key, revision),
        _ => unreachable!(),
    };
    let _ = h.resolve(
        &mut save,
        ShellResult::SaveFinished {
            token,
            doc_key: dk,
            revision: rev,
            path: PathBuf::from("/vault/n.md"),
            outcome: SaveOutcome::Conflict {
                disk: ConflictDisk::Deleted,
            },
        },
    );
    h.user(UserEvent::ConflictChoice(ConflictChoice::SaveCopy));
    h.user(UserEvent::ModalInput("rescued".into()));
    let mut reqs = h.user(UserEvent::SaveCopySubmit);
    assert_eq!(reqs.len(), 1);
    let mut copy_req = reqs.remove(0);
    let (token, dir, name, bytes) = match copy_req.operation.clone() {
        ShellOp::SaveCopy {
            token,
            dir,
            name,
            bytes,
            ..
        } => (token, dir, name, bytes),
        other => panic!("{other:?}"),
    };
    assert_eq!(dir, root);
    assert_eq!(name, "rescued.md");
    assert_eq!(bytes, b"draft external");
    let follow = h.resolve(
        &mut copy_req,
        ShellResult::CopyFinished {
            token,
            dir,
            name,
            outcome: CopyOutcome::Saved(SavedCopyInfo {
                path: PathBuf::from("/vault/rescued.md"),
                version: DiskVersion {
                    len: bytes.len() as u64,
                    modified_secs: 60,
                    modified_nanos: 0,
                },
            }),
        },
    );
    // The copy opens read-only; parent refresh may be requested.
    for mut r in follow {
        if let ShellOp::ListDir {
            vault_gen,
            dir,
            refresh,
            ..
        } = r.operation.clone()
        {
            let _ = h.resolve(
                &mut r,
                ShellResult::DirListed {
                    vault_gen,
                    dir,
                    refresh,
                    result: Ok(vec![
                        entry("/vault/n.md"),
                        entry("/vault/rescued.md"),
                    ]),
                },
            );
        } else {
            let _ = h.resolve(&mut r, ShellResult::Ack);
        }
    }
    let m = h.md();
    assert_eq!(m.path, PathBuf::from("/vault/rescued.md"));
    assert_eq!(m.snapshot.source.as_ref(), "draft external");
    assert!(!m.editing);
    assert_eq!(m.status, SaveStatus::Saved);
    assert!(h.view().modal.is_none());
}

#[test]
fn external_clean_reload_dirty_conflict_deleted_and_html_refresh() {
    let mut h = H::new();
    h.boot(None);
    let root = PathBuf::from("/vault");
    h.open_vault(&root, vec![entry("/vault/a.md"), entry("/vault/page.html")]);
    h.open_doc(Path::new("/vault/a.md"), b"clean");
    let doc_key = h.markdown_doc_key();
    // Window focus triggers a disk check.
    let mut reqs = h.user(UserEvent::WindowFocused);
    assert_eq!(reqs.len(), 1);
    let mut check = reqs.remove(0);
    let mut follow = h.resolve(
        &mut check,
        ShellResult::DiskChecked {
            doc_key,
            vault_gen: 1,
            path: PathBuf::from("/vault/a.md"),
            result: Ok(DiskSnapshot {
                bytes: b"changed on disk".to_vec(),
                version: DiskVersion {
                    len: 15,
                    modified_secs: 70,
                    modified_nanos: 0,
                },
                html: None,
            }),
        },
    );
    assert!(follow.is_empty());
    assert_eq!(h.md().snapshot.source.as_ref(), "changed on disk");
    assert_eq!(h.md().status, SaveStatus::Saved);
    assert!(!h.md().editing);

    // Same bytes as baseline are ignored.
    let mut reqs = h.user(UserEvent::WindowFocused);
    let mut check = reqs.remove(0);
    let _ = h.resolve(
        &mut check,
        ShellResult::DiskChecked {
            doc_key,
            vault_gen: 1,
            path: PathBuf::from("/vault/a.md"),
            result: Ok(DiskSnapshot {
                bytes: b"changed on disk".to_vec(),
                version: DiskVersion {
                    len: 15,
                    modified_secs: 71,
                    modified_nanos: 0,
                },
                html: None,
            }),
        },
    );
    assert_eq!(h.md().snapshot.source.as_ref(), "changed on disk");

    // Clean edit mode reloads clean content in place and stays editing.
    h.user(UserEvent::ToggleEdit);
    let reqs = h.edit(0, "!");
    assert!(reqs.iter().any(|r| matches!(r.operation, ShellOp::ScheduleSaveTimer { .. })));
    // Save to make clean.
    let mut save_req = H::pop_op(&mut h.user(UserEvent::ToolbarSave), |op| matches!(op, ShellOp::AtomicSave { .. }));
    let (token, dk, rev, bytes) = match save_req.operation.clone() {
        ShellOp::AtomicSave { token, doc_key, revision, bytes, .. } => (token, doc_key, revision, bytes),
        _ => unreachable!(),
    };
    let _ = h.resolve(
        &mut save_req,
        ShellResult::SaveFinished {
            token,
            doc_key: dk,
            revision: rev,
            path: PathBuf::from("/vault/a.md"),
            outcome: SaveOutcome::Saved {
                version: DiskVersion { len: bytes.len() as u64, modified_secs: 72, modified_nanos: 0 },
                fingerprint: FileFingerprint::of(&bytes),
            },
        },
    );
    assert_eq!(h.md().status, SaveStatus::Saved);
    assert!(h.md().editing);
    let mut reqs = h.user(UserEvent::WindowFocused);
    let mut check = reqs.remove(0);
    let _ = h.resolve(
        &mut check,
        ShellResult::DiskChecked {
            doc_key,
            vault_gen: 1,
            path: PathBuf::from("/vault/a.md"),
            result: Ok(DiskSnapshot {
                bytes: b"!changed on disk v2".to_vec(),
                version: DiskVersion { len: 20, modified_secs: 73, modified_nanos: 0 },
                html: None,
            }),
        },
    );
    assert_eq!(h.md().snapshot.source.as_ref(), "!changed on disk v2");
    assert!(h.md().editing);
    assert_eq!(h.md().status, SaveStatus::Saved);

    // Clean file deleted -> unavailable, edits disabled, no recreate/write.
    let mut reqs = h.user(UserEvent::WindowFocused);
    let mut check = reqs.remove(0);
    let reqs = h.resolve(
        &mut check,
        ShellResult::DiskChecked {
            doc_key,
            vault_gen: 1,
            path: PathBuf::from("/vault/a.md"),
            result: Err(DiskCheckError::Missing),
        },
    );
    assert!(reqs.is_empty());
    assert!(h.md().unavailable.is_some());
    assert!(!h.md().editing);
    assert!(h.user(UserEvent::ToggleEdit).is_empty());
    assert_eq!(h.md().snapshot.source.as_ref(), "!changed on disk v2");

    // HTML doc read-only: Edit ignored; external change refreshes page;
    // deletion marks unavailable without recreating.
    h.open_doc(Path::new("/vault/page.html"), b"<h1>Old</h1>");
    let DocumentView::Html(html) = h.doc_view() else { panic!() };
    let html_key = html.doc_key;
    assert!(h.user(UserEvent::ToggleEdit).is_empty());
    assert!(h.user(UserEvent::ToolbarSave).is_empty());
    assert!(h
        .user(UserEvent::EditorInput {
            doc_key: html_key,
            input: EditorInput::Edit(EditTransaction::single(0..0, "x", None)),
        })
        .is_empty());
    let mut reqs = h.user(UserEvent::WindowFocused);
    assert_eq!(reqs.len(), 1);
    let mut check = reqs.remove(0);
    match &check.operation {
        ShellOp::CheckDisk { kind, path, .. } => {
            assert_eq!(*kind, DocumentKind::Html);
            assert_eq!(path, &PathBuf::from("/vault/page.html"));
        }
        other => panic!("{other:?}"),
    }
    let new_html = b"<h1>New</h1><p>Body</p>".to_vec();
    let parsed = Arc::new(document::html::parse_html(&new_html).unwrap());
    let _ = h.resolve(
        &mut check,
        ShellResult::DiskChecked {
            doc_key: html_key,
            vault_gen: 1,
            path: PathBuf::from("/vault/page.html"),
            result: Ok(DiskSnapshot {
                bytes: new_html.clone(),
                version: DiskVersion { len: new_html.len() as u64, modified_secs: 80, modified_nanos: 0 },
                html: Some(Ok(parsed)),
            }),
        },
    );
    let DocumentView::Html(html) = h.doc_view() else { panic!() };
    assert!(html.unavailable.is_none());
    assert!(matches!(
        &html.page.blocks[0].kind,
        HtmlBlockKind::Heading { .. }
    ));
    let mut reqs = h.user(UserEvent::WindowFocused);
    let mut check = reqs.remove(0);
    let _ = h.resolve(
        &mut check,
        ShellResult::DiskChecked {
            doc_key: html_key,
            vault_gen: 1,
            path: PathBuf::from("/vault/page.html"),
            result: Err(DiskCheckError::Missing),
        },
    );
    let DocumentView::Html(html) = h.doc_view() else { panic!() };
    assert!(html.unavailable.is_some());
}

#[test]
fn wiki_links_resolve_choose_create_and_local_links_flush() {
    let mut h = H::new();
    h.boot(None);
    let root = PathBuf::from("/vault");
    h.open_vault(
        &root,
        vec![entry("/vault/index.md"), entry("/vault/other.md")],
    );
    h.open_doc(Path::new("/vault/index.md"), b"See [[Note]] and [x](other.md).");
    let doc_key = h.markdown_doc_key();

    // External and unsafe links are inert.
    for dest in ["https://example.com", "file:///etc/passwd", "../escape.md", "bad.txt"] {
        let reqs = h.user(UserEvent::LinkClicked {
            doc_key,
            dest: dest.into(),
            wiki: false,
        });
        assert!(reqs.is_empty(), "{dest} must not cause work");
    }

    // Local relative link opens target read-only (begin from dirty edit).
    h.user(UserEvent::ToggleEdit);
    let reqs = h.edit(0, "X");
    assert!(reqs.iter().any(|r| matches!(r.operation, ShellOp::ScheduleSaveTimer { .. })));
    let mut reqs = h.user(UserEvent::LinkClicked {
        doc_key,
        dest: "other.md".into(),
        wiki: false,
    });
    let mut save = H::pop_op(&mut reqs, |op| matches!(op, ShellOp::AtomicSave { .. }));
    let (token, dk, rev, bytes) = match save.operation.clone() {
        ShellOp::AtomicSave { token, doc_key, revision, bytes, .. } => (token, doc_key, revision, bytes),
        _ => unreachable!(),
    };
    assert_eq!(bytes, b"XSee [[Note]] and [x](other.md).");
    let mut reqs = h.resolve(
        &mut save,
        ShellResult::SaveFinished {
            token,
            doc_key: dk,
            revision: rev,
            path: PathBuf::from("/vault/index.md"),
            outcome: SaveOutcome::Saved {
                version: DiskVersion { len: bytes.len() as u64, modified_secs: 90, modified_nanos: 0 },
                fingerprint: FileFingerprint::of(&bytes),
            },
        },
    );
    assert_eq!(reqs.len(), 1);
    let mut load = reqs.remove(0);
    let _ = h.resolve_load(&mut load, b"other", 1);
    assert_eq!(h.md().path, PathBuf::from("/vault/other.md"));
    assert!(!h.md().editing);
    let other_key = h.markdown_doc_key();

    // Wiki link resolution: found opens read-only.
    let mut reqs = h.user(UserEvent::LinkClicked {
        doc_key: other_key,
        dest: "[[index|Home]]".into(),
        wiki: true,
    });
    let mut wiki = H::pop_op(&mut reqs, |op| matches!(op, ShellOp::ResolveWiki { .. }));
    let (token, vault_gen, target) = match wiki.operation.clone() {
        ShellOp::ResolveWiki { token, vault_gen, target, .. } => (token, vault_gen, target),
        _ => unreachable!(),
    };
    assert_eq!(target, "index");
    let reqs = h.resolve(
        &mut wiki,
        ShellResult::WikiResolved {
            token,
            vault_gen,
            target,
            result: Ok(WikiResolution::Found(PathBuf::from("/vault/index.md"))),
        },
    );
    let mut load = H::pop_op(&mut { reqs }, |op| matches!(op, ShellOp::LoadDocument { .. }));
    let _ = h.resolve_load(&mut load, b"index v2", 1);

    // Ambiguous candidates -> chooser.
    let doc_key = h.markdown_doc_key();
    let mut reqs = h.user(UserEvent::LinkClicked {
        doc_key,
        dest: "[[Dup]]".into(),
        wiki: true,
    });
    let mut wiki = H::pop_op(&mut reqs, |op| matches!(op, ShellOp::ResolveWiki { .. }));
    let (token, vault_gen, target) = match wiki.operation.clone() {
        ShellOp::ResolveWiki { token, vault_gen, target, .. } => (token, vault_gen, target),
        _ => unreachable!(),
    };
    let _ = h.resolve(
        &mut wiki,
        ShellResult::WikiResolved {
            token,
            vault_gen,
            target,
            result: Ok(WikiResolution::Candidates(vec![
                PathBuf::from("/vault/a/Dup.md"),
                PathBuf::from("/vault/b/Dup.md"),
            ])),
        },
    );
    assert!(matches!(h.view().modal, Some(ModalView::WikiChoose { .. })));
    let mut reqs = h.user(UserEvent::WikiChoose(1));
    let mut load = H::pop_op(&mut reqs, |op| matches!(op, ShellOp::LoadDocument { .. }));
    let _ = h.resolve_load(&mut load, b"dup b", 1);
    assert!(h.view().modal.is_none());
    assert_eq!(h.md().path, PathBuf::from("/vault/b/Dup.md"));

    // Missing wiki -> prompt; Create note uses exclusive creation and opens read-only.
    let doc_key = h.markdown_doc_key();
    let mut reqs = h.user(UserEvent::LinkClicked {
        doc_key,
        dest: "[[NewNote]]".into(),
        wiki: true,
    });
    let mut wiki = H::pop_op(&mut reqs, |op| matches!(op, ShellOp::ResolveWiki { .. }));
    let (token, vault_gen, target) = match wiki.operation.clone() {
        ShellOp::ResolveWiki { token, vault_gen, target, .. } => (token, vault_gen, target),
        _ => unreachable!(),
    };
    let _ = h.resolve(
        &mut wiki,
        ShellResult::WikiResolved {
            token,
            vault_gen,
            target,
            result: Ok(WikiResolution::Missing {
                proposed: PathBuf::from("/vault/NewNote.md"),
            }),
        },
    );
    assert!(matches!(h.view().modal, Some(ModalView::WikiMissing { .. })));
    let before_focus = h.view().focus_edit_seq;
    let mut reqs = h.user(UserEvent::WikiCreateConfirm);
    let mut create = H::pop_op(&mut reqs, |op| matches!(op, ShellOp::CreateNote { .. }));
    let (token, vault_gen, dir, name) = match create.operation.clone() {
        ShellOp::CreateNote { token, vault_gen, dir, name, .. } => (token, vault_gen, dir, name),
        _ => unreachable!(),
    };
    assert_eq!(dir, root);
    assert_eq!(name, "NewNote.md");
    // First attempt collides -> prompt reopens with error.
    let _ = h.resolve(
        &mut create,
        ShellResult::NoteCreated {
            token,
            vault_gen,
            dir: dir.clone(),
            name: name.clone(),
            result: Err(CreateError::Exists),
        },
    );
    assert!(matches!(h.view().modal, Some(ModalView::WikiMissing { error: Some(_), .. })));
    let mut reqs = h.user(UserEvent::WikiCreateConfirm);
    let mut create = H::pop_op(&mut reqs, |op| matches!(op, ShellOp::CreateNote { .. }));
    let (token, vault_gen, dir2, name2) = match create.operation.clone() {
        ShellOp::CreateNote { token, vault_gen, dir, name, .. } => (token, vault_gen, dir, name),
        _ => unreachable!(),
    };
    let mut reqs = h.resolve(
        &mut create,
        ShellResult::NoteCreated {
            token,
            vault_gen,
            dir: dir2,
            name: name2,
            result: Ok(PathBuf::from("/vault/NewNote.md")),
        },
    );
    let mut load = H::pop_op(&mut reqs, |op| matches!(op, ShellOp::LoadDocument { .. }));
    let _ = h.resolve_load(&mut load, b"", 1);
    let m = h.md();
    assert_eq!(m.path, PathBuf::from("/vault/NewNote.md"));
    assert!(!m.editing);
    assert_eq!(h.view().focus_edit_seq, before_focus + 1);
}
